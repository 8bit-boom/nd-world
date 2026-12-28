//! What the GM configured, and how the last runs went. Everything lives in `<data>/auto_backup/` (folder 0700, files 0600), never in the database: database
//! snapshots, Full Backup zips, world exports and the training bundle therefore cannot carry a passphrase or a destination credential.
//!
//! * `config.json`: destinations (without their credentials), schedule, retention and the generated passphrase;
//! * `rclone-<id>.conf`: one destination's rclone section, with its credentials. rclone rewrites it when an OAuth token is renewed, so it is the only place they are kept;
//! * `state.json`: the outcome of the latest runs, and the snapshots this server made;
//! * `instance`: the name this server's snapshots carry, so that two servers never treat each other's as their own.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::Config;

/// `<data>`: the folder of the database.
pub fn data_dir(cfg: &Config) -> PathBuf {
    let dir = cfg.db_path.parent().map(Path::to_path_buf).unwrap_or_default();
    std::path::absolute(&dir).unwrap_or(dir)
}

pub fn base(cfg: &Config) -> PathBuf {
    data_dir(cfg).join("auto_backup")
}

pub fn make_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Writes a file only its owner can read, in one step (a half-written file is never seen).
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        make_dir(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{:08x}", rand::thread_rng().gen::<u32>()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Held around every read-change-write of the two JSON files.
static FILES: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Schedule {
    /// "off", "daily" or "weekly"
    pub mode: String,
    pub hour: u32,
    /// 0 = Monday
    pub weekday: u32,
    /// when this schedule was saved: a slot before it is not "missed"
    pub since: i64,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule { mode: "off".into(), hour: 3, weekday: 0, since: 0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Keep {
    pub daily: u32,
    pub weekly: u32,
    pub monthly: u32,
}

impl Default for Keep {
    fn default() -> Self {
        Keep { daily: 7, weekly: 4, monthly: 6 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Destination {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub encrypted: bool,
    /// the passphrase of a repository made elsewhere (a new server reading old backups); None = the passphrase of this server
    pub own_passphrase: Option<String>,
    /// the folder: on this machine for "local", else inside the remote
    pub path: String,
    /// the settings that are not secret, as the GM typed them
    pub options: BTreeMap<String, String>,
    pub enabled: bool,
    /// a repository has been seen here: if it is gone later, that is an error and it is not made again
    pub initialized: bool,
    /// `content::Content::key`; empty (saved before the choice) is everything
    #[serde(default)]
    pub content: String,
    /// back each world up on its own to this destination too; None follows `Settings::worlds`
    pub worlds: Option<bool>,
    /// "Smallest size": restic's strongest compression, and no unused data is left behind at clean-up
    pub tight: bool,
    /// when this destination is backed up on its own; None follows `Settings::schedule`
    pub schedule: Option<Schedule>,
    /// which old backups stay here; None follows `Settings::keep`
    pub keep: Option<Keep>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub passphrase: Option<String>,
    /// the GM said they saved the passphrase: from then on it is never shown again
    pub confirmed: bool,
    pub destinations: Vec<Destination>,
    pub schedule: Schedule,
    pub keep: Keep,
    pub check_days: u32,
    /// back each world up on its own too
    pub worlds: bool,
    /// leave out the previews the app can make again from the pictures (a config saved before the choice leaves them out too)
    pub skip_previews: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { passphrase: None, confirmed: false, destinations: vec![], schedule: Schedule::default(), keep: Keep::default(), check_days: 7, worlds: true, skip_previews: true }
    }
}

impl Settings {
    /// Which old backups are kept at `dest`. Destinations that point at one place share a repository, and removing by one's rule would remove the other's
    /// backups: the most generous of their rules counts there. All zeros keeps everything.
    pub fn keep_for(&self, dest: &Destination) -> Keep {
        let own = |d: &Destination| d.keep.clone().unwrap_or_else(|| self.keep.clone());
        let mut out = own(dest);
        for other in self.destinations.iter().filter(|d| d.id != dest.id && d.kind == dest.kind && d.path.trim_end_matches('/') == dest.path.trim_end_matches('/') && d.options == dest.options) {
            let k = own(other);
            let all = |k: &Keep| k.daily + k.weekly + k.monthly == 0;
            out = if all(&out) || all(&k) { Keep { daily: 0, weekly: 0, monthly: 0 } } else { Keep { daily: out.daily.max(k.daily), weekly: out.weekly.max(k.weekly), monthly: out.monthly.max(k.monthly) } };
        }
        out
    }

    pub fn destination(&self, id: &str) -> Option<&Destination> {
        self.destinations.iter().find(|d| d.id == id)
    }

    /// The passphrase a destination's repository is opened with: None for an unencrypted one, Err while there is none to use.
    pub fn passphrase_for(&self, dest: &Destination) -> Result<Option<String>, String> {
        if !dest.encrypted {
            return Ok(None);
        }
        if let Some(own) = &dest.own_passphrase {
            return Ok(Some(own.clone()));
        }
        match (&self.passphrase, self.confirmed) {
            (Some(p), true) => Ok(Some(p.clone())),
            _ => Err("Create the backup passphrase and confirm that you saved it first".into()),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct RunState {
    /// when the schedule of its own last started a run here
    pub last_scheduled: i64,
    pub at: i64,
    pub ok: bool,
    pub error: String,
    pub warning: String,
    /// bytes this run had to upload (everything else was already there)
    pub added_bytes: u64,
    pub processed_bytes: u64,
    pub worlds: u32,
    pub failures: u32,
    pub last_success: i64,
    pub check_at: i64,
    pub check_error: String,
    /// the latest run stored a snapshot that is missing files
    pub degraded: bool,
    /// snapshots under this server's name that it did not make: nothing is removed there
    pub shared_identity: bool,
    /// free space at the destination at that run, where it says
    pub free_bytes: Option<u64>,
    /// what that run sent (`Content::key`) and how much it left out
    pub content: String,
    pub omitted_files: u64,
    pub omitted_bytes: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct State {
    pub last_scheduled: i64,
    pub destinations: BTreeMap<String, RunState>,
    /// the failure the GM dismissed the banner for (`job::warning`)
    pub dismissed: String,
    /// ids of the snapshots this server made
    pub written: BTreeSet<String>,
}

fn read_json<T: Default + for<'a> Deserialize<'a>>(path: &Path) -> Result<T, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{} could not be read: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

pub fn load(cfg: &Config) -> Result<Settings, String> {
    read_json(&base(cfg).join("config.json"))
}

pub fn load_state(cfg: &Config) -> State {
    read_json(&base(cfg).join("state.json")).unwrap_or_default()
}

/// Read, change and save the settings as one step.
pub fn update<T>(cfg: &Config, f: impl FnOnce(&mut Settings) -> Result<T, String>) -> Result<T, String> {
    let _held = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let path = base(cfg).join("config.json");
    let mut s: Settings = read_json(&path)?;
    let out = f(&mut s)?;
    let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    write_private(&path, &bytes).map_err(|e| format!("The backup settings could not be saved: {e}"))?;
    Ok(out)
}

pub fn update_state(cfg: &Config, f: impl FnOnce(&mut State)) {
    let _held = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let path = base(cfg).join("state.json");
    let mut s: State = read_json(&path).unwrap_or_default();
    f(&mut s);
    if let Err(e) = serde_json::to_vec_pretty(&s).map_err(std::io::Error::from).and_then(|b| write_private(&path, &b)) {
        eprintln!("nd-gateway: automatic backup: the state could not be saved ({e})");
    }
}

/// This server's own name. The file remembers its own inode: a data folder that was copied (to a test server, say) has another one, and gets a new name
/// before it can remove anything of the original's.
pub fn instance(cfg: &Config) -> Result<String, String> {
    let _held = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let path = base(cfg).join("instance");
    if let (Ok(text), Ok(meta)) = (std::fs::read_to_string(&path), std::fs::metadata(&path)) {
        let mut words = text.split_whitespace();
        if let (Some(id), Some(inode)) = (words.next(), words.next()) {
            if inode.parse() == Ok(meta.ino()) && id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(id.to_string());
            }
        }
    }
    let id = format!("{:016x}", rand::rngs::OsRng.gen::<u64>());
    let write = || -> std::io::Result<()> {
        make_dir(&base(cfg))?;
        let _ = std::fs::remove_file(&path);
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        let inode = file.metadata()?.ino();
        file.write_all(format!("{id} {inode}\n").as_bytes())?;
        file.sync_all()
    };
    write().map_err(|e| format!("This server's backup name could not be saved: {e}"))?;
    Ok(id)
}

/// A new name: what was made under the old one stays where it is and is never removed by this server again.
pub fn new_instance(cfg: &Config) -> Result<String, String> {
    {
        let _held = FILES.lock().unwrap_or_else(|e| e.into_inner());
        let _ = std::fs::remove_file(base(cfg).join("instance"));
    }
    update_state(cfg, |st| st.destinations.values_mut().for_each(|r| r.shared_identity = false));
    instance(cfg)
}

/// 24 characters from an alphabet without look-alikes: 120 bits.
pub fn new_passphrase() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut rng = rand::rngs::OsRng;
    (0..6)
        .map(|_| (0..4).map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char).collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

// ── destinations ────────────────────────────────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
pub enum Field {
    Plain,
    Secret,
    /// a secret rclone wants "obscured"
    Password,
}

pub struct Kind {
    pub id: &'static str,
    pub rclone_type: &'static str,
    /// (key, input label, sort of value, required)
    pub fields: &'static [(&'static str, &'static str, Field, bool)],
}

use Field::{Password, Plain, Secret};

pub const KINDS: &[Kind] = &[
    Kind { id: "local", rclone_type: "", fields: &[] },
    Kind { id: "smb", rclone_type: "smb", fields: &[("host", "Server name or IP address", Plain, true), ("user", "User name", Plain, false), ("pass", "Password", Password, false),
        ("port", "Port (empty = 445)", Plain, false), ("domain", "Domain or workgroup", Plain, false)] },
    Kind { id: "sftp", rclone_type: "sftp", fields: &[("host", "Server name or IP address", Plain, true), ("user", "User name", Plain, true), ("pass", "Password", Password, false),
        ("key_pem", "Private key (PEM), instead of a password", Secret, false), ("port", "Port (empty = 22)", Plain, false), ("host_key", "Server host key line (optional)", Plain, false)] },
    Kind { id: "webdav", rclone_type: "webdav", fields: &[("url", "Address (https://...)", Plain, true), ("user", "User name", Plain, false), ("pass", "Password", Password, false),
        ("bearer_token", "Bearer token, instead of a password", Secret, false)] },
    Kind { id: "nextcloud", rclone_type: "webdav", fields: &[("url", "Address (https://cloud.example/remote.php/dav/files/USER)", Plain, true), ("user", "User name", Plain, true),
        ("pass", "App password", Password, true)] },
    Kind { id: "drive", rclone_type: "drive", fields: &[("token", "Token from rclone authorize", Secret, true), ("client_id", "Own client ID (optional)", Plain, false),
        ("client_secret", "Own client secret (optional)", Secret, false), ("root_folder_id", "Folder ID to use as the root (optional)", Plain, false)] },
    Kind { id: "onedrive", rclone_type: "onedrive", fields: &[("token", "Token from rclone authorize", Secret, true), ("drive_id", "Drive ID", Plain, true),
        ("drive_type", "Drive type (personal, business or documentLibrary)", Plain, false)] },
    Kind { id: "box", rclone_type: "box", fields: &[("token", "Token from rclone authorize", Secret, true)] },
    Kind { id: "mega", rclone_type: "mega", fields: &[("user", "E-mail", Plain, true), ("pass", "Password", Password, true)] },
    Kind { id: "pcloud", rclone_type: "pcloud", fields: &[("token", "Token from rclone authorize", Secret, true), ("hostname", "API host (eapi.pcloud.com for Europe)", Plain, false)] },
    Kind { id: "dropbox", rclone_type: "dropbox", fields: &[("token", "Token from rclone authorize", Secret, true)] },
    Kind { id: "rclone", rclone_type: "", fields: &[("section", "rclone config section", Secret, true)] },
];

pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

pub fn conf_path(cfg: &Config, id: &str) -> PathBuf {
    base(cfg).join(format!("rclone-{id}.conf"))
}

/// The `key = value` lines of a destination's rclone section.
pub fn conf_values(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

/// A value that goes into an INI file or a command argument: one line, no control characters.
fn one_line(label: &str, v: &str) -> Result<(), String> {
    if v.len() > 16_000 || v.chars().any(|c| c.is_control()) {
        return Err(format!("{label}: one line of text, without control characters"));
    }
    Ok(())
}

/// What `rclone authorize` printed: the JSON token, with or without the arrows around it.
fn token_of(raw: &str) -> Result<String, String> {
    let start = raw.find('{');
    let end = raw.rfind('}');
    let (Some(start), Some(end)) = (start, end) else { return Err("That is not a token: paste the whole {...} that rclone authorize printed".into()) };
    let v: Value = serde_json::from_str(raw.get(start..=end).unwrap_or("")).map_err(|_| "The token is not complete: paste the whole {...} that rclone authorize printed".to_string())?;
    if v.get("access_token").is_none() {
        return Err("The token has no access_token".into());
    }
    Ok(v.to_string())
}

/// Backends that only wrap a path (a local one included) would let a pasted section read or write any folder of the server.
const REFUSED_TYPES: [&str; 9] = ["local", "alias", "union", "combine", "chunker", "crypt", "compress", "cache", "hasher"];

/// A pasted rclone config section: one section, a `type`, and nothing that runs a program or reads a file of this server.
pub fn pasted_section(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let mut headers = 0;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            headers += 1;
            if headers > 1 || !out.is_empty() {
                return Err("Paste one config section only".into());
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { return Err("Each line of the section is: name = value".into()) };
        let (key, value) = (key.trim().to_lowercase(), value.trim().to_string());
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            return Err("A setting name in the section is not one rclone uses".into());
        }
        one_line(&key, &value)?;
        // settings that make rclone use this server's own sign-ins, sockets or environment
        const SERVER: [&str; 9] = ["unix_socket", "use_kerberos", "kerberos_ccache", "env_auth", "use_msi", "use_az", "profile", "config_profile", "key_use_agent"];
        if SERVER.contains(&key.as_str()) || key.starts_with("msi_") {
            return Err(format!("The setting \"{key}\" uses the server's own files or sign-ins and is not accepted"));
        }
        if key == "ssh" || key.ends_with("_command") || key.ends_with("_file") || key.ends_with("_path") {
            return Err(format!("The setting \"{key}\" runs a program or reads a file on the server and is not accepted"));
        }
        out.insert(key, value);
    }
    let Some(kind) = out.get("type") else { return Err("The section has no \"type = ...\" line".into()) };
    if REFUSED_TYPES.contains(&kind.to_lowercase().as_str()) || kind.to_lowercase() == "archive" {
        return Err(format!("The rclone type \"{kind}\" points at other folders and is not accepted"));
    }
    if kind.eq_ignore_ascii_case("oracleobjectstorage") && out.get("provider").map(String::as_str) != Some("no_auth") {
        return Err("Oracle object storage signs in with the server's own files and is not accepted".into());
    }
    if !kind.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("That is not an rclone type".into());
    }
    Ok(out)
}

/// Where a path really leads, links followed as far as it exists.
fn real_path(p: &Path) -> PathBuf {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut rest = vec![];
    let mut at = p.as_path();
    loop {
        if let Ok(real) = at.canonicalize() {
            return rest.iter().rev().fold(real, |acc: PathBuf, name| acc.join(name));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                at = parent;
            }
            _ => return p,
        }
    }
}

/// What the GM sent for one destination, checked: the record, its rclone section (None for a local folder) and the known_hosts line.
pub struct Checked {
    pub destination: Destination,
    pub section: Option<BTreeMap<String, String>>,
    pub host_key: Option<String>,
}

/// `previous` is the stored destination and its rclone values when this is a change: an empty secret field keeps what was there.
pub fn check_destination(cfg: &Config, input: &Map<String, Value>, previous: Option<(&Destination, &BTreeMap<String, String>)>,
    obscure: &dyn Fn(&str) -> Result<String, String>) -> Result<Checked, String> {
    let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let kind_id = text("kind");
    let spec = kind(&kind_id).ok_or("Unknown kind of destination")?;
    if previous.is_some_and(|(d, _)| d.kind != kind_id) {
        return Err("The kind of a destination cannot be changed: add a new one".into());
    }
    let name = text("name");
    if name.is_empty() || name.chars().count() > 60 {
        return Err("Give the destination a name (up to 60 characters)".into());
    }
    one_line("Name", &name)?;
    let encrypted = input.get("encrypted").and_then(Value::as_bool).unwrap_or(true);
    let mut own = text("passphrase");
    one_line("Passphrase", &own)?;
    if own.is_empty() {
        own = previous.and_then(|(d, _)| d.own_passphrase.clone()).unwrap_or_default();
    }
    let mut path = text("path");
    one_line("Folder", &path)?;
    if kind_id == "local" {
        let p = Path::new(&path);
        if !p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            return Err("The folder must be a full path such as /backups".into());
        }
        let (real, data, assets) = (real_path(p), real_path(&data_dir(cfg)), real_path(&cfg.static_dir));
        if real.starts_with(&data) || data.starts_with(&real) || real.starts_with(&assets) {
            return Err("The backup folder cannot be the data folder, inside it or around it: mount another disk or share".into());
        }
    } else {
        if path.is_empty() {
            path = "nd-world-backup".into();
        }
        if path.starts_with('-') || path.split('/').any(|s| s == "..") {
            return Err("The folder on the destination cannot start with - or contain ..".into());
        }
        if kind_id == "smb" && path.trim_matches('/').is_empty() {
            return Err("For SMB the folder starts with the share name, for example backups/nd-world".into());
        }
    }
    let empty = Map::new();
    let fields = input.get("fields").and_then(Value::as_object).unwrap_or(&empty);
    let mut options = BTreeMap::new();
    let mut section = BTreeMap::new();
    let mut host_key = None;
    // a saved password or token is never sent to an address it was not typed for
    let moved = previous.is_some_and(|(d, _)| {
        ["url", "host", "port", "user", "hostname"].iter().any(|k| d.options.get(*k).map_or("", String::as_str) != fields.get(*k).and_then(Value::as_str).unwrap_or("").trim())
    });
    if moved {
        let saved = |key: &str| previous.is_some_and(|(_, conf)| conf.contains_key(key));
        let secret = |f: &&(&str, &str, Field, bool)| f.2 != Plain;
        let typed = spec.fields.iter().filter(secret).any(|f| !fields.get(f.0).and_then(Value::as_str).unwrap_or("").trim().is_empty());
        if !typed && spec.fields.iter().filter(secret).any(|f| saved(f.0)) {
            return Err("The address or user changed: type the password, key or token again".into());
        }
    }
    for (key, label, sort, required) in spec.fields {
        let raw = fields.get(*key).and_then(Value::as_str).unwrap_or("").trim().to_string();
        let old = previous.filter(|_| *sort == Plain || !moved).and_then(|(d, conf)| match sort {
            Plain => d.options.get(*key).cloned(),
            _ => conf.get(*key).cloned(),
        });
        if *key == "section" {
            let parsed = if raw.is_empty() {
                previous.map(|(_, conf)| conf.clone()).ok_or("Paste the rclone config section")?
            } else {
                pasted_section(&raw)?
            };
            section = parsed;
            continue;
        }
        if raw.is_empty() {
            match (sort, old) {
                // a secret left empty keeps what was saved
                (Secret | Password, Some(v)) => {
                    section.insert(key.to_string(), v);
                }
                _ if *required => return Err(format!("{label}: required")),
                _ => {}
            }
            continue;
        }
        let value = match *key {
            "token" => token_of(&raw)?,
            "key_pem" => {
                if !raw.contains("PRIVATE KEY") {
                    return Err(format!("{label}: paste the whole private key"));
                }
                raw.replace("\r\n", "\n").replace('\n', "\\n")
            }
            _ => raw,
        };
        one_line(label, &value)?;
        match sort {
            Plain => {
                options.insert(key.to_string(), value.clone());
                if *key == "host_key" {
                    host_key = Some(value);
                } else {
                    section.insert(key.to_string(), value);
                }
            }
            Secret => {
                section.insert(key.to_string(), value);
            }
            Password => {
                section.insert(key.to_string(), obscure(&value)?);
            }
        }
    }
    if let Some(url) = section.get("url") {
        if spec.id != "rclone" && !url.starts_with("https://") && !url.starts_with("http://") {
            return Err("The address starts with https:// or http://".into());
        }
        let authority = url.split_once("://").map_or("", |(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""));
        if spec.id != "rclone" && authority.contains('@') {
            return Err("Leave the user and password out of the address: they have their own fields".into());
        }
    }
    if spec.id != "rclone" && !spec.rclone_type.is_empty() {
        section.insert("type".into(), spec.rclone_type.into());
    }
    match spec.id {
        "nextcloud" => {
            section.insert("vendor".into(), "nextcloud".into());
        }
        "webdav" => {
            section.insert("vendor".into(), "other".into());
        }
        "drive" => {
            section.insert("scope".into(), "drive".into());
        }
        "onedrive" => {
            section.entry("drive_type".into()).or_insert_with(|| "personal".into());
        }
        _ => {}
    }
    let destination = Destination {
        id: previous.map(|(d, _)| d.id.clone()).unwrap_or_else(|| format!("{:08x}", rand::thread_rng().gen::<u32>())),
        name,
        kind: kind_id.clone(),
        encrypted,
        own_passphrase: (encrypted && !own.is_empty()).then_some(own),
        enabled: input.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        // another folder or passphrase is another repository
        initialized: previous.is_some_and(|(d, _)| d.initialized && d.path == path && d.encrypted == encrypted),
        content: {
            let asked = input.get("content").and_then(Value::as_str).or(previous.map(|(d, _)| d.content.as_str())).unwrap_or("");
            super::content::Content::parse(asked).ok_or("Choose what the destination receives")?.key().into()
        },
        path,
        options,
        // null: follow the Schedule's switch; left out of the request: as it was
        worlds: match input.get("worlds") {
            Some(v) => v.as_bool(),
            None => previous.and_then(|(d, _)| d.worlds),
        },
        tight: input.get("tight").and_then(Value::as_bool).unwrap_or_else(|| previous.is_some_and(|(d, _)| d.tight)),
        // read by `save_destination`; what is not sent stays
        schedule: previous.and_then(|(d, _)| d.schedule.clone()),
        keep: previous.and_then(|(d, _)| d.keep.clone()),
    };
    Ok(Checked { destination, section: (kind_id != "local").then_some(section), host_key })
}

/// Saves the rclone section of a destination (and its host key).
pub fn write_conf(cfg: &Config, id: &str, section: &BTreeMap<String, String>, host_key: Option<&str>) -> Result<(), String> {
    let mut section = section.clone();
    let hosts = base(cfg).join(format!("known_hosts-{id}"));
    if let Some(line) = host_key {
        write_private(&hosts, format!("{line}\n").as_bytes()).map_err(|e| e.to_string())?;
        section.insert("known_hosts_file".into(), hosts.to_string_lossy().to_string());
    } else {
        let _ = std::fs::remove_file(&hosts);
    }
    let mut text = String::from("[nd]\n");
    if let Some(t) = section.get("type") {
        text.push_str(&format!("type = {t}\n"));
    }
    for (k, v) in section.iter().filter(|(k, _)| k.as_str() != "type") {
        text.push_str(&format!("{k} = {v}\n"));
    }
    write_private(&conf_path(cfg, id), text.as_bytes()).map_err(|e| format!("The destination settings could not be saved: {e}"))
}

pub fn remove_conf(cfg: &Config, id: &str) {
    let _ = std::fs::remove_file(conf_path(cfg, id));
    let _ = std::fs::remove_file(base(cfg).join(format!("known_hosts-{id}")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_saved_before_the_new_choices_behaves_as_before_but_for_the_previews() {
        let old = r#"{"keep":{"daily":3,"weekly":0,"monthly":0},"worlds":false,"destinations":[{"id":"ab","name":"disk","kind":"local","path":"/x","enabled":true}]}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert!(s.skip_previews && !s.worlds);
        assert_eq!((s.destinations[0].worlds, s.destinations[0].tight, s.destinations[0].content.as_str()), (None, false, ""));
        assert_eq!(s.keep.daily, 3);
    }

    #[test]
    fn pasted_sections_cannot_run_programs_or_read_server_files() {
        let ok = pasted_section("[my]\ntype = s3\nprovider = Minio\nsecret_access_key = abc=def\n").unwrap();
        assert_eq!(ok["secret_access_key"], "abc=def");
        for bad in [
            "type = local", "type = alias\nremote = /etc", "type = crypt\nremote = :local:/", "type = sftp\nssh = /bin/sh -c id",
            "type = webdav\nbearer_token_command = id", "type = sftp\nkey_file = /etc/shadow", "type = drive\nservice_account_file = /x",
            "type = webdav\nunix_socket = /var/run/docker.sock", "type = smb\nuse_kerberos = true", "type = smb\nkerberos_ccache = /tmp/cc",
            "type = s3\nenv_auth = true", "type = azureblob\nuse_msi = true", "type = azureblob\nmsi_client_id = x", "type = s3\nprofile = default",
            "type = oracleobjectstorage\nconfig_profile = a", "type = sftp\nkey_use_agent = true", "type = oracleobjectstorage\nprovider = env_auth",
            "host = x", "[a]\ntype = s3\n[b]\ntype = s3", "type = s3\nnot a line",
        ] {
            assert!(pasted_section(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tokens_are_taken_with_the_arrows_around_them() {
        let t = token_of("--->\n{\"access_token\":\"a\",\"refresh_token\":\"r\"}\n<---End paste").unwrap();
        assert_eq!(t, r#"{"access_token":"a","refresh_token":"r"}"#);
        assert!(token_of("abc").is_err());
        assert!(token_of("{\"x\":1}").is_err());
    }

    #[test]
    fn passphrases_differ_and_are_long() {
        let a = new_passphrase();
        assert_eq!(a.len(), 29);
        assert_ne!(a, new_passphrase());
    }
}
