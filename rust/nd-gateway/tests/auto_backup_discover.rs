//! "Find on my network" against servers on 127.0.0.1: real SFTP and WebDAV servers (rclone serve), and small stand-ins for SMB, NetBIOS and mDNS. The
//! search is pointed at them through `discover::set_for_tests`; rclone is wrapped by a script for the share listing (rclone cannot serve SMB). Both are
//! global, hence a test file of its own and one test at a time.
mod common;

use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::{send, start, TestApp};
use nd_gateway::auto_backup::{discover, engine};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};

const API: &str = "/api/backups/auto";

static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Served(Child, u16);

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The real rclone (None when not installed), with a script put in its place for `lsjson`: it notes what it was given beside itself and lists two shares.
fn rclone() -> Option<&'static (PathBuf, PathBuf)> {
    static TOOLS: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    TOOLS
        .get_or_init(|| {
            let real = engine::tool("rclone");
            assert!(real.is_some() || std::env::var_os("ND_REQUIRE_BACKUP_TOOLS").is_none(), "rclone is required here");
            let real = real?;
            let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shares-{}", std::process::id()));
            let script = log.with_extension("sh");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\nif [ \"$1\" = lsjson ]; then\n  echo \"$@\" > '{log}.args'; cp \"$RCLONE_CONFIG\" '{log}.conf'; stat -c %a \"$RCLONE_CONFIG\" > '{log}.mode'; echo \"$RCLONE_CONFIG\" > '{log}.where'\n  \
                     echo '[{{\"Name\":\"backup\",\"IsDir\":true}},{{\"Name\":\"C$\",\"IsDir\":true}},{{\"Name\":\"ph\\u202eotos\",\"IsDir\":true}}]'; exit 0\nfi\nexec '{real}' \"$@\"\n",
                    log = log.display(),
                    real = real.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::env::set_var("ND_RCLONE", &script);
            Some((real, log))
        })
        .as_ref()
}

fn serve(kind: &str, dir: &Path, sign_in: bool) -> Served {
    let port = free_port();
    let child = Command::new(&rclone().expect("rclone").0)
        .args(["serve", kind, dir.to_str().unwrap(), "--addr", &format!("127.0.0.1:{port}")])
        .args(if sign_in { &["--user", "gm", "--pass", "pw"][..] } else { &[] })
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let served = Served(child, port);
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "rclone serve {kind} did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    served
}

/// Answers every connection with `reply` after reading what was sent.
async fn answering(reply: &'static [u8]) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let _ = stream.write_all(reply).await;
                tokio::time::sleep(Duration::from_millis(200)).await;
            });
        }
    });
    port
}

async fn udp(reply: Vec<u8>) -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((_, from)) = socket.recv_from(&mut buf).await {
            let _ = socket.send_to(&reply, from).await;
        }
    });
    port
}

fn nothing_listens() -> discover::Net {
    let port = free_port();
    discover::Net { allow_loopback: true, smb: vec![port], sftp: vec![port], web: vec![(port, false)], web_possible: vec![], netbios_port: port, mdns_port: port, multicast: None }
}

async fn call(t: &TestApp, path: &str, body: Value) -> (u16, Value) {
    let (s, _, text) = send(&t.app, "POST", &format!("{API}{path}"), &t.gm, Some(body), &[]).await;
    (s.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn search(t: &TestApp, kind: &str) -> Vec<Value> {
    let (s, v) = call(t, "/discover", json!({"kind": kind, "subnet": "127.0.0.1"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((v["complete"].as_bool(), v["searched"].as_u64()), (Some(true), Some(1)));
    v["found"].as_array().unwrap().clone()
}

#[tokio::test]
async fn public_addresses_other_kinds_and_a_second_search_are_refused() {
    let _one = ONE.lock().await;
    discover::set_for_tests(discover::Net::default());
    let t = start("abd_refuse.db").await;
    for subnet in ["8.8.8.0/24", "192.168.0.0/16", "127.0.0.1", "example.com", ""] {
        let (s, v) = call(&t, "/discover", json!({"kind": "smb", "subnet": subnet})).await;
        assert_eq!(s, 400, "{subnet}: {v}");
    }
    assert_eq!(call(&t, "/discover", json!({"kind": "dropbox", "subnet": "192.168.1.0/24"})).await.0, 400);
    for host in ["8.8.8.8", "127.0.0.1", "", "a b", "smb://x"] {
        let (s, v) = call(&t, "/shares", json!({"host": host, "user": "gm", "pass": "secret-pw"})).await;
        assert_eq!(s, 400, "{host}: {v}");
        assert!(!v.to_string().contains("secret-pw"));
    }
    discover::set_for_tests(nothing_listens());
    let held = discover::BUSY.lock().await;
    assert_eq!(call(&t, "/discover", json!({"kind": "smb", "subnet": "127.0.0.1"})).await.0, 409);
    drop(held);
    assert!(search(&t, "smb").await.is_empty());
}

#[tokio::test]
async fn servers_are_found_by_their_greeting_and_named() {
    let _one = ONE.lock().await;
    if rclone().is_none() {
        return;
    }
    let t = start("abd_find.db").await;
    let dir = tempfile::tempdir().unwrap();
    let (sftp, dav) = (serve("sftp", dir.path(), true), serve("webdav", dir.path(), false));
    // many WebDAV servers say nothing but "sign in" to a stranger
    let guarded = serve("webdav", dir.path(), true);
    let smb = answering(&[0, 0, 0, 68, 0xfe, b'S', b'M', b'B', 64, 0]).await;
    let other = answering(b"HTTP/1.1 200 OK\r\nServer: router\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    let locked = answering(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    // a node status answer: the name, then "nas-in-the-hall<00>"
    let mut status = discover::netbios_query()[..46].to_vec();
    status[5] = 0;
    status[7] = 1;
    status.extend([0, 0x21, 0, 1, 0, 0, 0, 0, 0, 19, 1]);
    status.extend(b"HALL-NAS       \x00\x04\x00");
    let silent = free_port();
    discover::set_for_tests(discover::Net {
        allow_loopback: true,
        // each list also holds servers of another kind, which must not be listed
        smb: vec![smb, other, sftp.1],
        sftp: vec![sftp.1, smb, other],
        // a password prompt on a port that is not a NAS's usual WebDAV port is some other web page
        web: vec![(dav.1, false), (other, false), (locked, false), (guarded.1, false), (silent, false)],
        web_possible: vec![guarded.1],
        netbios_port: udp(status).await,
        mdns_port: silent,
        multicast: None,
    });
    for (kind, port, service) in [("smb", smb, "SMB"), ("sftp", sftp.1, "SFTP")] {
        let found = search(&t, kind).await;
        assert_eq!(found.len(), 1, "{kind}: {found:?}");
        let f = &found[0];
        assert_eq!((f["port"].as_u64(), f["service"].as_str(), f["confirmed"].as_bool()), (Some(port.into()), Some(service), Some(true)));
        assert_eq!((f["name"].as_str(), f["fields"]["host"].as_str()), (Some("HALL-NAS"), Some("127.0.0.1")));
        assert_eq!(f["fields"]["port"], port.to_string());
        assert_eq!(f["same_machine"], true);
    }
    let found = search(&t, "webdav").await;
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!((found[0]["confirmed"].as_bool(), found[0]["fields"]["url"].as_str()), (Some(true), Some(format!("http://127.0.0.1:{}", dav.1).as_str())));
    assert_eq!((found[1]["confirmed"].as_bool(), found[1]["note"].as_str()), (Some(false), Some("password")));
}

#[tokio::test]
async fn what_announces_itself_is_listed_too() {
    let _one = ONE.lock().await;
    let t = start("abd_mdns.db").await;
    let name = |n: &str, m: &mut Vec<u8>| {
        for label in n.split('.') {
            m.push(label.len() as u8);
            m.extend(label.as_bytes());
        }
        m.push(0);
    };
    let record = |m: &mut Vec<u8>, owner: &str, kind: u16, data: Vec<u8>| {
        name(owner, m);
        m.extend(kind.to_be_bytes());
        m.extend([0, 1, 0, 0, 0, 120]);
        m.extend((data.len() as u16).to_be_bytes());
        m.extend(data);
    };
    let mut m = vec![0, 0, 0x84, 0, 0, 0, 0, 3, 0, 0, 0, 0];
    let mut ptr = vec![];
    name("Family NAS._smb._tcp.local", &mut ptr);
    record(&mut m, "_smb._tcp.local", 12, ptr);
    let mut srv = vec![0, 0, 0, 0, 0x01, 0xbd];
    name("family.local", &mut srv);
    record(&mut m, "Family NAS._smb._tcp.local", 33, srv);
    record(&mut m, "family.local", 1, Ipv4Addr::LOCALHOST.octets().to_vec());
    let mut net = nothing_listens();
    net.multicast = Some(SocketAddr::from((Ipv4Addr::LOCALHOST, udp(m).await)));
    discover::set_for_tests(net);
    let found = search(&t, "smb").await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0]["name"].as_str(), found[0]["port"].as_u64(), found[0]["note"].as_str()), (Some("Family NAS"), Some(445), Some("announced")));
    assert_eq!(found[0]["fields"], json!({"host": "127.0.0.1", "port": ""}));
}

#[tokio::test]
async fn the_network_is_suggested_and_the_servers_own_address_is_marked() {
    let _one = ONE.lock().await;
    let t = start("abd_suggest.db").await;
    let host = [("host", "192.168.5.10:8087")];
    let (s, _, text) = send(&t.app, "GET", &format!("{API}/discover"), &t.gm, None, &host).await;
    assert_eq!(s.as_u16(), 200, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["subnets"][0], "192.168.5.0/24");
    if rclone().is_none() {
        return;
    }
    for (name, address) in [("here", "192.168.5.10"), ("there", "192.168.5.11")] {
        let (s, v) = call(&t, "/destinations", json!({"kind": "sftp", "name": name, "enabled": false, "encrypted": false, "fields": {"host": address, "user": "gm", "pass": "pw-123456"}})).await;
        assert_eq!(s, 200, "{v}");
    }
    let (_, _, text) = send(&t.app, "GET", API, &t.gm, None, &host).await;
    let v: Value = serde_json::from_str(&text).unwrap();
    let same: Vec<bool> = v["destinations"].as_array().unwrap().iter().map(|d| d["same_machine"].as_bool().unwrap()).collect();
    assert_eq!(same, [true, false]);
}

#[tokio::test]
async fn shares_are_listed_with_the_typed_sign_in_and_nothing_is_kept() {
    let _one = ONE.lock().await;
    let Some((_, log)) = rclone() else { return };
    discover::set_for_tests(nothing_listens());
    let t = start("abd_shares.db").await;
    let (s, v) = call(&t, "/shares", json!({"host": "127.0.0.1", "user": "gm", "pass": "very-secret-pw", "domain": "", "port": ""})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["shares"], json!(["backup", "photos"]), "no administrative share, no direction marks");
    let read = |ext: &str| std::fs::read_to_string(log.with_extension(ext)).unwrap();
    assert!(!read("args").contains("very-secret-pw") && !read("conf").contains("very-secret-pw"), "only rclone's obscured form is written down");
    assert!(read("conf").contains("type = smb") && read("conf").contains("host = 127.0.0.1") && read("conf").contains("user = gm"));
    assert_eq!(read("mode").trim(), "600");
    assert!(!Path::new(read("where").trim()).exists(), "the settings file is removed");
    assert_eq!(call(&t, "/shares", json!({"host": "127.0.0.1", "user": "gm", "pass": ""})).await.0, 400);
    assert_eq!(call(&t, "/shares", json!({"host": "127.0.0.1", "user": "gm\npass = x", "pass": "p"})).await.0, 400);
}
