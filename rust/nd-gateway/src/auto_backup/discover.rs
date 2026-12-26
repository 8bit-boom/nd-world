//! "Find on my network": the PCs and NASes a backup can go to (SMB, SFTP, WebDAV).
//!
//! In a container on a Docker bridge network multicast does not get out, so the finding is done by knocking: every address of one private /24 (or less) on
//! the few ports of the chosen kind, confirmed by the protocol's own greeting. Names come from NetBIOS, a unicast mDNS question and reverse DNS. The mDNS
//! multicast question is asked too, and is answered when the container is on the host's network. Nothing here sends a user name or a password; only private
//! and link-local IPv4 addresses are ever contacted; one search runs at a time, with bounded concurrency and time. Every name that comes from the network
//! is untrusted text.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;

use axum::http::HeaderMap;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

/// Where and how a search knocks. The defaults are what is used; tests point it at servers on 127.0.0.1.
#[derive(Clone)]
pub struct Net {
    pub allow_loopback: bool,
    pub smb: Vec<u16>,
    pub sftp: Vec<u16>,
    /// (port, TLS)
    pub web: Vec<(u16, bool)>,
    /// web ports where "asks for a password" or "certificate not trusted" is still worth showing: the usual WebDAV ports of a NAS
    pub web_possible: Vec<u16>,
    pub netbios_port: u16,
    pub mdns_port: u16,
    /// where the "who offers this service" question goes
    pub multicast: Option<SocketAddr>,
}

impl Default for Net {
    fn default() -> Net {
        Net {
            allow_loopback: false,
            smb: vec![445],
            sftp: vec![22],
            // Synology 5005/5006, TrueNAS 8080/8081, the plain web ports
            web: vec![(5005, false), (5006, true), (8080, false), (8081, true), (80, false), (443, true)],
            web_possible: vec![5005, 5006, 8080, 8081],
            netbios_port: 137,
            mdns_port: 5353,
            multicast: Some(SocketAddr::from(([224, 0, 0, 251], 5353))),
        }
    }
}

static OVERRIDE: Mutex<Option<Net>> = Mutex::new(None);

/// For tests only: nothing that serves requests calls this.
pub fn set_for_tests(net: Net) {
    *OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()) = Some(net);
}

pub fn net() -> Net {
    OVERRIDE.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// One search at a time.
pub static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const AT_ONCE: usize = 64;
const CONNECT: Duration = Duration::from_millis(700);
const ANSWER: Duration = Duration::from_millis(1500);
const WHOLE: Duration = Duration::from_secs(25);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Smb,
    Sftp,
    Webdav,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "smb" => Some(Kind::Smb),
            "sftp" => Some(Kind::Sftp),
            "webdav" => Some(Kind::Webdav),
            _ => None,
        }
    }
}

pub fn private(ip: Ipv4Addr, net: &Net) -> bool {
    ip.is_private() || ip.is_link_local() || (net.allow_loopback && ip.is_loopback())
}

/// `192.168.1.0/24`, a smaller block, or one address: the addresses to try. Refused unless all of it is private.
pub fn targets(text: &str, net: &Net) -> Result<Vec<Ipv4Addr>, String> {
    const HOW: &str = "Write the network as 192.168.1.0/24 (at most 254 addresses) or as one address";
    let (address, bits) = match text.trim().split_once('/') {
        Some((a, b)) => (a, b.parse::<u32>().map_err(|_| HOW)?),
        None => (text.trim(), 32),
    };
    let ip: Ipv4Addr = address.parse().map_err(|_| HOW)?;
    if !(24..=32).contains(&bits) {
        return Err(HOW.into());
    }
    let mask = u32::MAX << (32 - bits);
    let (first, last) = (u32::from(ip) & mask, u32::from(ip) | !mask);
    let all: Vec<Ipv4Addr> = (first..=last).filter(|n| bits >= 31 || (*n != first && *n != last)).map(Ipv4Addr::from).collect();
    if !private(Ipv4Addr::from(first), net) || !private(Ipv4Addr::from(last), net) {
        return Err("Only the addresses of a home or office network can be searched (10.x, 172.16-31.x, 192.168.x, 169.254.x)".into());
    }
    Ok(all)
}

/// Text that came from the network: one line, no control or direction marks, not long.
pub fn clean_name(raw: &str) -> String {
    let odd = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    raw.chars().filter(|c| !odd(*c)).collect::<String>().trim().trim_end_matches('.').chars().take(63).collect()
}

/* ── which machine is this ── */

/// The IPv4 addresses of this process's network interfaces (in a bridged container: the container's, not the host's).
pub fn own_addresses() -> Vec<Ipv4Addr> {
    let mut out = vec![];
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: the list is only read between getifaddrs and freeifaddrs, and ifa_addr is checked before it is read as the family it says it is
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut at = list;
        while !at.is_null() {
            let a = (*at).ifa_addr;
            if !a.is_null() && i32::from((*a).sa_family) == libc::AF_INET {
                let v4 = *(a as *const libc::sockaddr_in);
                let ip = Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr));
                if !ip.is_loopback() {
                    out.push(ip);
                }
            }
            at = (*at).ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out
}

/// The host part of a `Host` header or of a URL: no port, no user, no brackets.
pub fn host_of(text: &str) -> String {
    let rest = text.split_once("://").map_or(text, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// The names and addresses that mean "the machine nd-world runs on": its own interfaces, localhost, and what the GM's browser used to reach it. A hint only
/// (the last comes from a request header).
pub fn server_hosts(headers: &HeaderMap, trust_proxy: bool) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = own_addresses().iter().map(Ipv4Addr::to_string).collect();
    out.extend(["localhost".to_string(), "127.0.0.1".to_string(), "::1".to_string()]);
    let header = trust_proxy.then(|| headers.get("x-forwarded-host")).flatten().or_else(|| headers.get("host"));
    if let Some(host) = header.and_then(|v| v.to_str().ok()).map(|v| host_of(v.split(',').next().unwrap_or(""))) {
        if !host.is_empty() {
            out.insert(host);
        }
    }
    out
}

fn network(ip: Ipv4Addr) -> String {
    let [a, b, c, _] = ip.octets();
    format!("{a}.{b}.{c}.0/24")
}

fn docker_like(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 172 && (16..32).contains(&b)
}

/// Networks worth searching, best first, from hints: the address the browser used (the NAS's own), the browser's address (and a proxy's claim of it, which
/// is only a hint), and this process's interfaces when they are not a container's.
pub fn suggestions(headers: &HeaderMap, peer: Option<IpAddr>, own: &[Ipv4Addr]) -> Vec<String> {
    let net = Net::default();
    let mut found: Vec<Ipv4Addr> = vec![];
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("");
    for name in ["host", "x-forwarded-host"] {
        found.extend(host_of(text(name).split(',').next().unwrap_or("")).parse::<Ipv4Addr>());
    }
    // a bridged container sees Docker's own addresses as the browser's
    let inside = |ip: &Ipv4Addr| docker_like(*ip) && own.iter().any(|o| o.octets()[..2] == ip.octets()[..2]);
    found.extend(text("x-forwarded-for").split(',').filter_map(|s| s.trim().parse::<Ipv4Addr>().ok()).filter(|ip| !inside(ip)));
    if let Some(IpAddr::V4(ip)) = peer {
        found.extend(Some(ip).filter(|ip| !inside(ip)));
    }
    found.extend(own.iter().copied().filter(|ip| !docker_like(*ip)));
    let mut out: Vec<String> = vec![];
    for n in found.into_iter().filter(|ip| private(*ip, &net)).map(network) {
        if !out.contains(&n) && out.len() < 4 {
            out.push(n);
        }
    }
    out
}

/* ── knocking ── */

async fn open(at: SocketAddr) -> Option<TcpStream> {
    tokio::time::timeout(CONNECT, TcpStream::connect(at)).await.ok()?.ok()
}

async fn ssh_greets(mut stream: TcpStream) -> bool {
    let mut first = [0u8; 4];
    tokio::time::timeout(ANSWER, stream.read_exact(&mut first)).await.is_ok_and(|r| r.is_ok()) && &first == b"SSH-"
}

/// An SMB2 "which dialects do you speak": the first thing any client says, before any sign-in.
fn smb_negotiate() -> Vec<u8> {
    let mut m = vec![0u8, 0, 0, 104, 0xfe, b'S', b'M', b'B', 64, 0];
    m.resize(4 + 64, 0); // command 0 = NEGOTIATE, everything else zero
    m[4 + 14] = 1; // one credit asked for
    m.extend([36, 0, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0]); // size, two dialects, signing enabled, capabilities
    m.extend([0x6e; 16]); // client id
    m.extend([0; 8]);
    m.extend([0x02, 0x02, 0x10, 0x02]); // SMB 2.0.2 and 2.1
    m
}

async fn smb_greets(mut stream: TcpStream) -> bool {
    let mut head = [0u8; 8];
    tokio::time::timeout(ANSWER, async {
        stream.write_all(&smb_negotiate()).await.ok()?;
        stream.read_exact(&mut head).await.ok()
    })
    .await
    .is_ok_and(|r| r.is_some())
        && head[4..] == [0xfe, b'S', b'M', b'B']
}

/// What a web port is: (confirmed WebDAV, why it is only a maybe). None: not worth showing.
async fn webdav(at: SocketAddr, tls: bool, possible: bool) -> Option<(bool, &'static str)> {
    let url = format!("{}://{at}/", if tls { "https" } else { "http" });
    let request = hyper::Request::builder().method("OPTIONS").uri(url).body(http_body_util::Full::new(bytes::Bytes::new())).ok()?;
    match tokio::time::timeout(ANSWER, crate::net::client().request(request)).await {
        Ok(Ok(answer)) => {
            let has = |name: &str, what: &str| answer.headers().get_all(name).iter().any(|v| v.to_str().is_ok_and(|v| v.contains(what)));
            if answer.headers().contains_key("dav") || has("allow", "PROPFIND") {
                Some((true, ""))
            } else if possible && answer.status() == hyper::StatusCode::UNAUTHORIZED {
                Some((false, "password"))
            } else {
                None
            }
        }
        // the certificate is checked as always: one that is not trusted ends the conversation here
        Ok(Err(_)) if tls && possible => Some((false, "certificate")),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct Found {
    pub address: Ipv4Addr,
    pub port: u16,
    pub tls: bool,
    pub confirmed: bool,
    pub note: &'static str,
    pub name: String,
}

async fn knock(kind: Kind, net: &Net, address: Ipv4Addr, port: u16, tls: bool) -> Option<Found> {
    let at = SocketAddr::from((address, port));
    let stream = open(at).await?;
    let (confirmed, note) = match kind {
        Kind::Sftp => ssh_greets(stream).await.then_some((true, ""))?,
        Kind::Smb => smb_greets(stream).await.then_some((true, ""))?,
        Kind::Webdav => {
            drop(stream);
            webdav(at, tls, net.web_possible.contains(&port)).await?
        }
    };
    Some(Found { address, port, tls, confirmed, note, name: String::new() })
}

/// Every address on every port of the kind: what answered, and whether there was time to try them all.
pub async fn scan(kind: Kind, addresses: &[Ipv4Addr], net: &Net) -> (Vec<Found>, bool) {
    let ports: Vec<(u16, bool)> = match kind {
        Kind::Smb => net.smb.iter().map(|p| (*p, false)).collect(),
        Kind::Sftp => net.sftp.iter().map(|p| (*p, false)).collect(),
        Kind::Webdav => net.web.clone(),
    };
    let tries: Vec<(Ipv4Addr, u16, bool)> = addresses.iter().flat_map(|a| ports.iter().map(|(p, tls)| (*a, *p, *tls))).collect();
    let total = tries.len();
    let answers = futures_util::stream::iter(tries).map(|(a, p, tls)| knock(kind, net, a, p, tls)).buffer_unordered(AT_ONCE);
    let mut answers = std::pin::pin!(answers);
    let (mut found, mut done) = (vec![], 0);
    let deadline = tokio::time::sleep(WHOLE);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            next = answers.next() => match next {
                Some(f) => { done += 1; found.extend(f); }
                None => break,
            },
            _ = &mut deadline => break,
        }
    }
    (found, done == total)
}

/* ── names ── */

/// The DNS wire form of a name.
fn dns_name(name: &str, out: &mut Vec<u8>) {
    for label in name.split('.').filter(|l| !l.is_empty()) {
        out.push(label.len().min(63) as u8);
        out.extend(&label.as_bytes()[..label.len().min(63)]);
    }
    out.push(0);
}

/// PTR questions, each asking for the answer to come back to the sender.
pub fn dns_query(names: &[String]) -> Vec<u8> {
    let mut m = vec![0x4e, 0x44, 0, 0, 0, names.len() as u8, 0, 0, 0, 0, 0, 0];
    for n in names {
        dns_name(n, &mut m);
        m.extend([0, 12, 0x80, 1]);
    }
    m
}

/// Reads a (possibly compressed) name at `at`: the name and where what follows it starts. Never follows more than a few pointers.
fn read_name(m: &[u8], mut at: usize) -> Option<(String, usize)> {
    let (mut name, mut after, mut jumps) = (String::new(), None, 0);
    loop {
        let n = *m.get(at)? as usize;
        if n == 0 {
            return Some((name.trim_end_matches('.').to_string(), after.unwrap_or(at + 1)));
        }
        if n & 0xc0 == 0xc0 {
            after.get_or_insert(at + 2);
            jumps += 1;
            if jumps > 8 {
                return None;
            }
            at = ((n & 0x3f) << 8) | *m.get(at + 1)? as usize;
            continue;
        }
        name.push_str(&String::from_utf8_lossy(m.get(at + 1..at + 1 + n)?));
        name.push('.');
        if name.len() > 255 {
            return None;
        }
        at += 1 + n;
    }
}

#[derive(Debug, PartialEq)]
pub enum Record {
    Ptr(String, String),
    Srv(String, u16, String),
    A(String, Ipv4Addr),
}

/// The records of a DNS answer that matter here. A damaged packet gives what could be read before the damage.
pub fn dns_records(m: &[u8]) -> Vec<Record> {
    let mut out = vec![];
    let count = |i: usize| m.get(i..i + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize);
    let mut at = 12;
    for _ in 0..count(4) {
        let Some((_, next)) = read_name(m, at) else { return out };
        at = next + 4;
    }
    for _ in 0..(count(6) + count(8) + count(10)).min(200) {
        let Some((owner, next)) = read_name(m, at) else { break };
        let Some(head) = m.get(next..next + 10) else { break };
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let len = u16::from_be_bytes([head[8], head[9]]) as usize;
        let start = next + 10;
        let Some(data) = m.get(start..start + len) else { break };
        match kind {
            12 => out.extend(read_name(m, start).map(|(n, _)| Record::Ptr(owner, n))),
            33 if len > 6 => out.extend(read_name(m, start + 6).map(|(n, _)| Record::Srv(owner, u16::from_be_bytes([data[4], data[5]]), n))),
            1 if len == 4 => out.push(Record::A(owner, Ipv4Addr::new(data[0], data[1], data[2], data[3]))),
            _ => {}
        }
        at = start + len;
    }
    out
}

async fn ask(to: SocketAddr, question: &[u8]) -> Option<Vec<u8>> {
    let socket = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    socket.send_to(question, to).await.ok()?;
    let mut buf = vec![0u8; 4096];
    let (n, from) = tokio::time::timeout(Duration::from_millis(800), socket.recv_from(&mut buf)).await.ok()?.ok()?;
    buf.truncate(n);
    (from.ip() == to.ip()).then_some(buf)
}

/// The NetBIOS "who are you" (node status), which Windows and Samba answer.
pub fn netbios_query() -> Vec<u8> {
    let mut m = vec![0x4e, 0x44, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 32];
    // "*" padded with zeros, each half-byte written as a letter from 'A'
    let mut raw = [0u8; 16];
    raw[0] = b'*';
    for b in raw {
        m.extend([b'A' + (b >> 4), b'A' + (b & 15)]);
    }
    m.extend([0, 0, 0x21, 0, 1]);
    m
}

/// The machine's own name in a node status answer.
pub fn netbios_name(m: &[u8]) -> Option<String> {
    let (_, next) = read_name(m, 12)?;
    let count = *m.get(next + 10)? as usize;
    (0..count.min(32)).find_map(|i| {
        let entry = m.get(next + 11 + i * 18..next + 11 + i * 18 + 18)?;
        let (suffix, group) = (entry[15], entry[16] & 0x80 != 0);
        (suffix == 0 && !group).then(|| clean_name(&String::from_utf8_lossy(&entry[..15]))).filter(|n| !n.is_empty())
    })
}

fn reverse_dns(ip: Ipv4Addr) -> Option<String> {
    let mut address: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    address.sin_family = libc::AF_INET as libc::sa_family_t;
    address.sin_addr.s_addr = u32::from(ip).to_be();
    let mut name = [0 as libc::c_char; 256];
    // SAFETY: the address and the buffer are valid for the sizes given; the name is read only after success
    let ok = unsafe {
        libc::getnameinfo(&address as *const _ as *const libc::sockaddr, std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t, name.as_mut_ptr(), 256, std::ptr::null_mut(), 0, libc::NI_NAMEREQD)
    };
    (ok == 0).then(|| clean_name(&unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }.to_string_lossy())).filter(|n| !n.is_empty())
}

/// What a machine calls itself, or is called: NetBIOS, its own mDNS, the network's DNS. Empty when none answers.
pub async fn name_of(ip: Ipv4Addr, net: &Net) -> String {
    let mdns = async {
        let [a, b, c, d] = ip.octets();
        let answer = ask(SocketAddr::from((ip, net.mdns_port)), &dns_query(&[format!("{d}.{c}.{b}.{a}.in-addr.arpa")])).await?;
        dns_records(&answer).into_iter().find_map(|r| match r {
            Record::Ptr(_, name) => Some(clean_name(&name)).filter(|n| !n.is_empty()),
            _ => None,
        })
    };
    let netbios = async { netbios_name(&ask(SocketAddr::from((ip, net.netbios_port)), &netbios_query()).await?) };
    let dns = async { tokio::time::timeout(ANSWER, tokio::task::spawn_blocking(move || reverse_dns(ip))).await.ok()?.ok()? };
    let (mdns, netbios, dns) = tokio::join!(mdns, netbios, dns);
    mdns.or(netbios).or(dns).unwrap_or_default()
}

/// What announces itself (mDNS / DNS-SD). Only reaches the network when the container is on the host's network.
pub async fn announced(kind: Kind, net: &Net) -> Vec<Found> {
    let Some(to) = net.multicast else { return vec![] };
    let services: &[&str] = match kind {
        Kind::Smb => &["_smb._tcp.local"],
        Kind::Sftp => &["_sftp-ssh._tcp.local"],
        Kind::Webdav => &["_webdav._tcp.local", "_webdavs._tcp.local"],
    };
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0").await else { return vec![] };
    if socket.send_to(&dns_query(&services.iter().map(|s| s.to_string()).collect::<Vec<_>>()), to).await.is_err() {
        return vec![];
    }
    let mut records = vec![];
    let mut buf = vec![0u8; 9000];
    let listen = async {
        for _ in 0..100 {
            let Ok((n, _)) = socket.recv_from(&mut buf).await else { break };
            records.extend(dns_records(&buf[..n]));
        }
    };
    let _ = tokio::time::timeout(ANSWER, listen).await;
    from_records(&records, services, net)
}

pub fn from_records(records: &[Record], services: &[&str], net: &Net) -> Vec<Found> {
    let addresses: BTreeMap<String, Ipv4Addr> = records.iter().filter_map(|r| match r {
        Record::A(name, ip) if private(*ip, net) => Some((name.to_ascii_lowercase(), *ip)),
        _ => None,
    }).collect();
    let mut out: Vec<Found> = vec![];
    for r in records {
        let Record::Ptr(service, instance) = r else { continue };
        if !services.iter().any(|s| s.eq_ignore_ascii_case(service)) {
            continue;
        }
        let Some((port, target)) = records.iter().find_map(|x| match x {
            Record::Srv(owner, port, target) if owner.eq_ignore_ascii_case(instance) => Some((*port, target.to_ascii_lowercase())),
            _ => None,
        }) else { continue };
        let Some(address) = addresses.get(&target) else { continue };
        let name = instance.strip_suffix(service.as_str()).unwrap_or(instance);
        if port != 0 && !out.iter().any(|f| f.address == *address && f.port == port) {
            out.push(Found { address: *address, port, tls: service.to_ascii_lowercase().starts_with("_webdavs"), confirmed: true, note: "announced", name: clean_name(name) });
        }
    }
    out
}

/// One search: knocking and listening together, then names for what was found.
pub async fn find(kind: Kind, subnet: &str, server: &BTreeSet<String>, net: &Net) -> Result<Value, String> {
    let addresses = targets(subnet, net)?;
    let ((mut found, complete), said) = tokio::join!(scan(kind, &addresses, net), announced(kind, net));
    for a in said {
        match found.iter_mut().find(|f| f.address == a.address && f.port == a.port) {
            Some(f) => f.name = a.name,
            None => found.push(a),
        }
    }
    found.sort_by_key(|f| (!f.confirmed, f.address, f.port));
    found.truncate(64);
    let ips: BTreeSet<Ipv4Addr> = found.iter().filter(|f| f.name.is_empty()).map(|f| f.address).collect();
    let names: BTreeMap<Ipv4Addr, String> = futures_util::stream::iter(ips).map(|ip| async move { (ip, name_of(ip, net).await) }).buffer_unordered(16).collect().await;
    let list: Vec<Value> = found
        .iter()
        .map(|f| {
            let name = if f.name.is_empty() { names.get(&f.address).cloned().unwrap_or_default() } else { f.name.clone() };
            let address = f.address.to_string();
            let same = server.contains(&address) || (!name.is_empty() && server.contains(&name.to_ascii_lowercase()));
            let (service, fields) = match kind {
                Kind::Smb => ("SMB", json!({"host": address, "port": if f.port == 445 { String::new() } else { f.port.to_string() }})),
                Kind::Sftp => ("SFTP", json!({"host": address, "port": if f.port == 22 { String::new() } else { f.port.to_string() }})),
                Kind::Webdav => (if f.tls { "WebDAV (HTTPS)" } else { "WebDAV" }, json!({"url": format!("{}://{address}:{}", if f.tls { "https" } else { "http" }, f.port)})),
            };
            json!({"address": address, "port": f.port, "name": name, "service": service, "confirmed": f.confirmed, "note": f.note, "same_machine": same, "fields": fields})
        })
        .collect();
    Ok(json!({"ok": true, "found": list, "complete": complete, "searched": addresses.len()}))
}

/// The address of a host the GM typed, only if every address it has is a private one.
pub async fn private_address(host: &str, net: &Net) -> Result<Ipv4Addr, String> {
    const ONLY: &str = "Only a computer on your own network (a private address) can be asked";
    let host = host.trim();
    if host.is_empty() || host.len() > 253 || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
        return Err("Fill in the server name or IP address first".into());
    }
    let found = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, 445))).await.ok().and_then(Result::ok).ok_or("That name was not found. Use the IP address")?;
    let mut first = None;
    for address in found {
        match address.ip() {
            IpAddr::V4(ip) if private(ip, net) => {
                first.get_or_insert(ip);
            }
            IpAddr::V4(_) => return Err(ONLY.into()),
            IpAddr::V6(_) => {}
        }
    }
    first.ok_or_else(|| ONLY.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn only_private_blocks_of_at_most_a_24() {
        let net = Net::default();
        assert_eq!(targets("192.168.1.77/24", &net).unwrap().len(), 254);
        assert_eq!(targets("192.168.1.77/24", &net).unwrap()[0], Ipv4Addr::new(192, 168, 1, 1));
        assert_eq!(targets(" 10.0.0.5 ", &net).unwrap(), [Ipv4Addr::new(10, 0, 0, 5)]);
        assert_eq!(targets("172.31.4.0/30", &net).unwrap().len(), 2);
        assert_eq!(targets("169.254.9.0/24", &net).unwrap().len(), 254);
        for bad in ["192.168.0.0/16", "8.8.8.0/24", "172.32.0.1", "127.0.0.1", "0.0.0.0/24", "nas.local", "192.168.1.0/33", "::1", "100.64.0.0/24", ""] {
            assert!(targets(bad, &net).is_err(), "{bad}");
        }
    }

    #[test]
    fn suggestions_come_from_the_browsers_address_and_skip_dockers() {
        let own = [Ipv4Addr::new(172, 18, 0, 2)];
        let h = headers(&[("host", "192.168.5.10:8087")]);
        assert_eq!(suggestions(&h, Some("172.18.0.1".parse().unwrap()), &own), ["192.168.5.0/24"]);
        let h = headers(&[("host", "nas.example:8087"), ("x-forwarded-for", "8.8.8.8, 10.1.2.3")]);
        assert_eq!(suggestions(&h, Some("192.168.9.4".parse().unwrap()), &own), ["10.1.2.0/24", "192.168.9.0/24"]);
        // on the host's network its own address is a good hint
        assert_eq!(suggestions(&HeaderMap::new(), None, &[Ipv4Addr::new(192, 168, 7, 3)]), ["192.168.7.0/24"]);
        assert_eq!(suggestions(&headers(&[("host", "8.8.8.8")]), None, &own), Vec::<String>::new());
    }

    #[test]
    fn names_from_the_network_are_tamed() {
        assert_eq!(clean_name("NAS\u{202e}gpj.\r\n\u{0007}box."), "NASgpj.box");
        assert_eq!(clean_name(&"a".repeat(200)).len(), 63);
        assert_eq!(host_of("http://gm@Nas.Local.:5005/dav"), "nas.local");
        assert_eq!(host_of("[::1]:8000"), "::1");
    }

    /// An answer as a NAS would send it: PTR, then SRV and A for what it points to, with compressed names.
    fn answer() -> Vec<u8> {
        let mut m = vec![0, 0, 0x84, 0, 0, 0, 0, 3, 0, 0, 0, 0];
        let service = m.len();
        dns_name("_smb._tcp.local", &mut m);
        m.extend([0, 12, 0, 1, 0, 0, 0, 120, 0, 9, 6]);
        let instance = m.len() - 1;
        m.extend(b"My NAS");
        m.extend([0xc0, service as u8]);
        m.extend([0xc0, instance as u8, 0, 33, 0, 1, 0, 0, 0, 120, 0, 12, 0, 0, 0, 0, 0x01, 0xbd, 3]);
        let target = m.len() - 1;
        m.extend(b"nas");
        m.extend([0xc0, (service + 1 + 4 + 1 + 4) as u8]);
        m.extend([0xc0, target as u8, 0, 1, 0, 1, 0, 0, 0, 120, 0, 4, 192, 168, 1, 10]);
        m
    }

    #[test]
    fn mdns_answers_are_read_and_damaged_ones_do_no_harm() {
        let records = dns_records(&answer());
        let found = from_records(&records, &["_smb._tcp.local"], &Net::default());
        assert_eq!(found.len(), 1, "{records:?}");
        assert_eq!((found[0].name.as_str(), found[0].port, found[0].address), ("My NAS", 445, Ipv4Addr::new(192, 168, 1, 10)));
        let whole = answer();
        for cut in 0..whole.len() {
            let _ = dns_records(&whole[..cut]);
        }
        // a pointer to itself
        let mut looped = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0xc0, 12];
        looped.extend([0, 12, 0, 1, 0, 0, 0, 1, 0, 0]);
        assert_eq!(dns_records(&looped), vec![]);
    }

    #[test]
    fn netbios_answers_give_the_machine_name() {
        let mut m = netbios_query()[..12 + 34].to_vec();
        m[7] = 1;
        m.extend([0, 0x21, 0, 1, 0, 0, 0, 0, 0, 37, 2]);
        m.extend(b"WORKGROUP      \x00\x80\x00");
        m.extend(b"DESKTOP-GM     \x00\x04\x00");
        assert_eq!(netbios_name(&m).as_deref(), Some("DESKTOP-GM"));
        assert_eq!(netbios_name(&m[..20]), None);
    }

    #[test]
    fn the_smb_question_has_the_length_it_says() {
        let m = smb_negotiate();
        assert_eq!(m.len() - 4, m[3] as usize);
    }
}
