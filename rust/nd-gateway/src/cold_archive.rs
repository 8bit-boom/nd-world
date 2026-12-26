//! "Archive for cold storage": a complete copy of the server as one 7z archive, or its parts, to keep somewhere else. It holds what the Full Backup zip holds
//! (`world.db`, `manifest.json`, `uploads/`, `maps/`, `cartographer/`), packs the database and text, stores pictures, sound and video as they are (each file on
//! its own, so damage stays in one file), is read back and compared before it is offered, and is never part of a backup. Nothing is changed or deleted.
//!
//! * `POST /export/cold-archive`               `{part_mb: 0 (one file) | size, password?, password_confirm?}`: make it (the job slot of the backups)
//! * `GET  /api/cold-archive`                  the archive there is, and the running job
//! * `POST /api/cold-archive/check`            read the parts again and report a missing or changed one
//! * `POST /api/cold-archive/delete`           delete it from the server
//! * `GET  /api/cold-archive/part/{name}`      download a part or `SHA256SUMS.txt`

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{ArchiveEntry, ArchiveReader, ArchiveWriter, EncoderConfiguration, EncoderMethod, Password};
use sha2::{Digest, Sha256};

use crate::archive_export::zipout::stored_kind;
use crate::auto_backup::{content, job, stage};
use crate::config::Config;

const SUMS: &str = "SHA256SUMS.txt";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Part {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Info {
    pub created_at: u64,
    pub files: u64,
    pub encrypted: bool,
    pub parts: Vec<Part>,
    /// links and unreadable folders of the server, which the archive does not hold
    #[serde(default)]
    pub skipped: Vec<String>,
}

fn home(cfg: &Config) -> PathBuf {
    cfg.db_path.parent().unwrap_or(Path::new(".")).join("cold_archive")
}

fn current(cfg: &Config) -> PathBuf {
    home(cfg).join("current")
}

fn half_made(cfg: &Config) -> PathBuf {
    home(cfg).join("partial")
}

fn info(cfg: &Config) -> Option<Info> {
    serde_json::from_slice(&std::fs::read(current(cfg).join("info.json")).ok()?).ok()
}

/// One stream written over files of `part` bytes each (`0`: a single file), as 7-Zip and PeaZip read `.001`, `.002`, …
struct Split {
    dir: PathBuf,
    name: String,
    part: u64,
    at: u64,
    len: u64,
    open: Option<(u64, File)>,
}

impl Split {
    fn new(dir: &Path, name: &str, part: u64) -> Split {
        Split { dir: dir.to_path_buf(), name: name.into(), part, at: 0, len: 0, open: None }
    }

    fn name_of(&self, n: u64) -> String {
        if self.part == 0 { self.name.clone() } else { format!("{}.{:03}", self.name, n + 1) }
    }

    fn parts(&self) -> Vec<String> {
        let count = if self.part == 0 { 1 } else { self.len.div_ceil(self.part).max(1) };
        (0..count).map(|n| self.name_of(n)).collect()
    }

    /// The part holding the position, and how much of it is left.
    fn here(&mut self) -> std::io::Result<(&mut File, usize)> {
        let (n, offset, room) = if self.part == 0 { (0, self.at, u64::MAX) } else { (self.at / self.part, self.at % self.part, self.part - self.at % self.part) };
        if self.open.as_ref().is_none_or(|(open, _)| *open != n) {
            let file = File::options().read(true).write(true).create(true).truncate(false).open(self.dir.join(self.name_of(n)))?;
            self.open = Some((n, file));
        }
        let file = &mut self.open.as_mut().expect("just opened").1;
        file.seek(SeekFrom::Start(offset))?;
        Ok((file, room.min(1 << 20) as usize))
    }
}

impl Write for Split {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let (file, room) = self.here()?;
        let n = file.write(&buf[..buf.len().min(room)])?;
        self.at += n as u64;
        self.len = self.len.max(self.at);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.open.as_mut().map_or(Ok(()), |(_, f)| f.flush())
    }
}

impl Read for Split {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.len.saturating_sub(self.at);
        if buf.is_empty() || left == 0 {
            return Ok(0);
        }
        let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let (file, room) = self.here()?;
        let n = file.read(&mut buf[..want.min(room)])?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Split {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.at.checked_add_signed(d),
        };
        self.at = at.ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

/// Hashes what passes through it.
struct Hashed<R> {
    inner: R,
    hash: Sha256,
    size: u64,
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hash.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }
}

fn digest(path: &Path) -> std::io::Result<(String, u64)> {
    let mut read = Hashed { inner: File::open(path)?, hash: Sha256::new(), size: 0 };
    std::io::copy(&mut read, &mut std::io::sink())?;
    Ok((format!("{:x}", read.hash.finalize()), read.size))
}

/// 2^19 rounds of key derivation, as 7-Zip itself uses.
const CYCLES_POWER: u8 = 19;

fn methods(name: &str, password: &str, salt: [u8; 16]) -> Vec<EncoderConfiguration> {
    let mut methods: Vec<EncoderConfiguration> = vec![];
    if !password.is_empty() {
        // one salt for the archive, so that a reader derives the key once; a new IV (from `new`) each time
        let mut aes = AesEncoderOptions::new(Password::from(password));
        aes.salt = salt;
        aes.num_cycles_power = CYCLES_POWER;
        methods.push(aes.into());
    }
    // pictures, sound and video do not get smaller: hours are not spent on them
    methods.push(if stored_kind(name) { EncoderMethod::COPY.into() } else { Lzma2Options::from_level(6).into() });
    methods
}

/// Every file of the archive: (its name in it, where it is read from).
fn sources(full: &stage::Full, manifest: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    // the manifest first: an unpacking that stops early leaves the list of what should be there
    let mut out = vec![("manifest.json".to_string(), manifest.to_path_buf()), ("world.db".to_string(), full.snapshot.clone())];
    for (root, from) in &full.roots {
        let mut list = content::files(from, *root == "uploads");
        list.sort();
        for (rel, _) in list {
            let name = rel.to_str().ok_or_else(|| format!("A file name in {root} is not valid text: {}", rel.to_string_lossy()))?;
            out.push((format!("{root}/{}", name.replace('\\', "/")), from.join(&rel)));
        }
    }
    Ok(out)
}

/// Writes the archive into `half_made`, reads it back, and only then makes it the one that is offered.
fn make(cfg: &Config, slot: &job::Slot, part: u64, password: &str) -> Result<Value, String> {
    let dir = half_made(cfg);
    let _ = std::fs::remove_dir_all(&dir);
    crate::auto_backup::settings::make_dir(&dir).map_err(|e| format!("The archive folder could not be made: {e}"))?;
    let result = build(cfg, slot, &dir, part, password).and_then(|info| {
        let mut file = File::create(dir.join("info.json")).map_err(|e| e.to_string())?;
        file.write_all(&serde_json::to_vec(&info).map_err(|e| e.to_string())?).and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
        let _ = File::open(&dir).and_then(|d| d.sync_all());
        std::fs::rename(&dir, current(cfg)).map_err(|e| format!("The finished archive could not be kept: {e}"))?;
        Ok(json!({"files": info.files, "parts": info.parts.len(), "bytes": info.parts.iter().map(|p| p.size).sum::<u64>()}))
    });
    stage::clean(cfg);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

fn build(cfg: &Config, slot: &job::Slot, dir: &Path, part: u64, password: &str) -> Result<Info, String> {
    slot.step("Copying the database", "");
    let full = stage::full(cfg)?;
    let created_at = crate::util::now_secs();
    let tables: serde_json::Map<String, Value> = {
        let db = stage::read_only(&full.snapshot)?;
        ["worlds", "entities", "users", "player_characters", "game_sessions"].iter().filter_map(|t| db.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get::<_, i64>(0)).ok().map(|n| (t.to_string(), json!(n)))).collect()
    };
    let manifest = dir.join("manifest.json");
    let files = sources(&full, &manifest)?;
    let total: u64 = files.iter().map(|(_, p)| std::fs::metadata(p).map_or(0, |m| m.len())).sum();
    let need = total.saturating_add(total / 50).saturating_add(crate::disk::reserve_bytes());
    if let Some(free) = crate::disk::free_bytes(dir).filter(|free| *free < need) {
        return Err(format!("Not enough free disk space for the archive: it needs about {} MB, {} MB are free", crate::disk::mb(need), free / (1024 * 1024)));
    }
    if part > 0 && total / part > 990 {
        return Err("Choose larger parts: there would be more than 999".into());
    }
    // every file with its size and hash: a restore from an unpacked archive checks them all before it changes anything
    let mut listed = serde_json::Map::new();
    for (i, (entry, path)) in files.iter().enumerate().skip(1) {
        slot.step(&format!("Reading {} of {}", i, files.len() - 1), "");
        let (sha256, size) = digest(path).map_err(|e| format!("{entry} could not be read: {e}"))?;
        listed.insert(entry.clone(), json!({"size": size, "sha256": sha256}));
    }
    let skipped = stage::skipped(cfg);
    let text = json!({"app": "nd-world", "created_at": crate::archive_export::iso(created_at as i64), "tables": tables, "skipped": skipped, "files": listed});
    std::fs::write(&manifest, format!("{text:#}\n")).map_err(|e| e.to_string())?;
    let name = format!("nd-world-{}.7z", crate::archive_export::iso(created_at as i64).chars().filter(char::is_ascii_digit).take(12).collect::<String>());
    let fail = |e: sevenz_rust2::Error| format!("The archive could not be written: {e}");
    let mut writer = ArchiveWriter::new(Split::new(dir, &name, part)).map_err(fail)?;
    // the list of names is encrypted with the files
    writer.set_encrypt_header(!password.is_empty());
    let salt: [u8; 16] = rand::random();
    let mut hashes: BTreeMap<String, (String, u64)> = BTreeMap::new();
    for (i, (entry, path)) in files.iter().enumerate() {
        slot.step(&format!("Packing {} of {}", i + 1, files.len()), "");
        writer.set_content_methods(methods(entry, password, salt));
        let source = File::open(path).map_err(|e| format!("{entry} could not be read: {e}"))?;
        let empty = source.metadata().map_or(false, |m| m.len() == 0);
        let mut read = Hashed { inner: source, hash: Sha256::new(), size: 0 };
        writer.push_archive_entry(ArchiveEntry::from_path(path, entry.clone()), (!empty).then_some(&mut read)).map_err(fail)?;
        let packed = (format!("{:x}", read.hash.finalize()), read.size);
        if listed.get(entry).is_some_and(|l| l["sha256"] != json!(packed.0)) {
            return Err(format!("{entry} changed while it was being packed. Try again"));
        }
        hashes.insert(entry.clone(), packed);
    }
    // the header goes out with the methods of the last entry: it is packed, whatever that was
    writer.set_content_methods(methods("header", password, salt));
    let mut split = writer.finish().map_err(|e| format!("The archive could not be finished: {e}"))?;
    split.flush().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&manifest);

    slot.step("Checking the archive", "");
    split.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let names = split.parts();
    let wrong = |e: sevenz_rust2::Error| format!("The finished archive could not be read back: {e}");
    let mut reader = ArchiveReader::new(split, Password::from(password)).map_err(wrong)?;
    let mut unseen = hashes.clone();
    let mut differs = None;
    reader
        .for_each_entries(|entry, data| {
            let mut read = Hashed { inner: data, hash: Sha256::new(), size: 0 };
            std::io::copy(&mut read, &mut std::io::sink())?;
            if unseen.remove(entry.name()) != Some((format!("{:x}", read.hash.finalize()), read.size)) {
                differs = Some(entry.name().to_string());
                return Ok(false);
            }
            Ok(true)
        })
        .map_err(wrong)?;
    // an empty file has no data to visit
    let empty = format!("{:x}", Sha256::new().finalize());
    unseen.retain(|name, (hash, size)| !(*size == 0 && *hash == empty && reader.archive().files.iter().any(|f| f.name() == name)));
    if let Some(name) = differs.or_else(|| unseen.keys().next().cloned()) {
        return Err(format!("The finished archive does not match the server's files ({name}): it was not kept"));
    }
    let mut parts = vec![];
    for name in names {
        let (sha256, size) = digest(&dir.join(&name)).map_err(|e| e.to_string())?;
        // on the disk before it is offered (and before anything is given up for it)
        File::open(dir.join(&name)).and_then(|f| f.sync_all()).map_err(|e| format!("The archive could not be written to the disk: {e}"))?;
        parts.push(Part { name, size, sha256 });
    }
    let sums: String = parts.iter().map(|p| format!("{}  {}\n", p.sha256, p.name)).collect();
    std::fs::write(dir.join(SUMS), sums).map_err(|e| e.to_string())?;
    Ok(Info { created_at, files: hashes.len() as u64, encrypted: !password.is_empty(), parts, skipped })
}

/// The parts that are missing or no longer what was made.
fn damaged(cfg: &Config, info: &Info) -> Vec<String> {
    info.parts.iter().filter(|p| !digest(&current(cfg).join(&p.name)).is_ok_and(|(hash, size)| hash == p.sha256 && size == p.size)).map(|p| p.name.clone()).collect()
}

fn status(cfg: &Config) -> Value {
    let running = job::current(cfg);
    if running.is_none() {
        // left by a stop in the middle
        let _ = std::fs::remove_dir_all(half_made(cfg));
    }
    let last = job::last_job(cfg).filter(|j| j["kind"] == "cold_archive");
    json!({"ok": true, "job": running, "last": last, "archive": info(cfg), "source_bytes": stage::estimate(cfg, false)["all"].as_u64().unwrap_or(0) + stage::models_bytes(cfg)})
}

#[derive(Clone)]
enum Route {
    Make,
    Status,
    Check,
    Delete,
    Download(String),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    if path == "/export/cold-archive" {
        return (method == Method::POST).then_some(Route::Make);
    }
    let rest: Vec<&str> = path.strip_prefix("/api/cold-archive")?.split('/').filter(|s| !s.is_empty()).collect();
    match (method.as_str(), rest.as_slice()) {
        ("GET", []) => Some(Route::Status),
        ("POST", ["check"]) => Some(Route::Check),
        ("POST", ["delete"]) => Some(Route::Delete),
        ("GET", ["part", name]) => Some(Route::Download(name.to_string())),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn reply(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder().status(status).header("content-type", "application/json").header("cache-control", "private, no-store").body(Body::from(value.to_string())).expect("response")
}

fn refuse(status: StatusCode, detail: &str) -> Response<Body> {
    reply(status, &json!({"ok": false, "detail": detail}))
}

/// The bytes a `Range` header asks for (one range): None for the whole file, Err when it asks for nothing there is.
fn range_of(header: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.strip_prefix("bytes=")).filter(|s| !s.contains(',')) else { return Ok(None) };
    let Some((from, to)) = spec.trim().split_once('-') else { return Ok(None) };
    let range = match (from.parse::<u64>().ok(), to.parse::<u64>().ok()) {
        (Some(from), None) if to.is_empty() => (from, size.saturating_sub(1)),
        (Some(from), Some(to)) if from <= to => (from, to.min(size.saturating_sub(1))),
        (None, Some(last)) if from.is_empty() && last > 0 => (size.saturating_sub(last), size.saturating_sub(1)),
        (None, Some(0)) if from.is_empty() => return Err(()),
        _ => return Ok(None),
    };
    if range.0 < size { Ok(Some(range)) } else { Err(()) }
}

async fn download(cfg: &Config, name: &str, range: Option<&str>) -> Response<Body> {
    // only the names the archive has
    let known = info(cfg).is_some_and(|i| name == SUMS || i.parts.iter().any(|p| p.name == name));
    let opened = if known { tokio::fs::File::open(current(cfg).join(name)).await.ok() } else { None };
    let Some(mut file) = opened else { return refuse(StatusCode::NOT_FOUND, "That part is not there") };
    let size = file.metadata().await.map_or(0, |m| m.len());
    let Ok(range) = range_of(range, size) else {
        return Response::builder().status(StatusCode::RANGE_NOT_SATISFIABLE).header("content-range", format!("bytes */{size}")).body(Body::empty()).expect("response");
    };
    let mut reply = Response::builder()
        .header("content-type", "application/octet-stream")
        .header("content-disposition", format!("attachment; filename=\"{name}\""))
        .header("accept-ranges", "bytes")
        .header("cache-control", "private, no-store");
    let (from, length) = match range {
        Some((from, to)) => {
            reply = reply.status(StatusCode::PARTIAL_CONTENT).header("content-range", format!("bytes {from}-{to}/{size}"));
            (from, to - from + 1)
        }
        None => (0, size),
    };
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    if file.seek(SeekFrom::Start(from)).await.is_err() {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "The part could not be read");
    }
    reply.header("content-length", length).body(Body::from_stream(tokio_util::io::ReaderStream::new(file.take(length)))).expect("response")
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Response<Body> {
    let Some(route) = parse(req.method(), req.uri().path()) else { return refuse(StatusCode::NOT_FOUND, "Not found") };
    let (method, uri, headers) = (req.method().clone(), req.uri().clone(), req.headers().clone());
    let body = match axum::body::to_bytes(req.into_body(), 16 * 1024).await {
        Ok(b) => serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null),
        Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "The request is too large"),
    };
    let headers_range = headers.get("range").and_then(|v| v.to_str().ok()).map(str::to_string);
    let who = {
        let (cfg, method, uri, headers) = (cfg.clone(), method, uri, headers);
        tokio::task::spawn_blocking(move || crate::auto_backup::gm(&cfg, &method, &uri, &headers).map(|_| ())).await
    };
    match who {
        Ok(Ok(())) => {}
        Ok(Err(refusal)) => return refusal,
        Err(_) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "The request failed"),
    }
    if let Route::Download(name) = &route {
        return download(&cfg, name, headers_range.as_deref()).await;
    }
    tokio::task::spawn_blocking(move || match route {
        Route::Status => reply(StatusCode::OK, &status(&cfg)),
        Route::Make => {
            let Some(part_mb) = body["part_mb"].as_u64().filter(|n| *n <= 1024 * 1024) else { return refuse(StatusCode::BAD_REQUEST, "Choose the size of the parts") };
            let password = body["password"].as_str().unwrap_or("").to_string();
            if password.len() > 200 {
                return refuse(StatusCode::BAD_REQUEST, "The password is too long");
            }
            // a mistyped password makes an archive nobody can open
            if !password.is_empty() && body["password_confirm"].as_str() != Some(password.as_str()) {
                return refuse(StatusCode::BAD_REQUEST, "The two passwords are not the same");
            }
            if info(&cfg).is_some() {
                return refuse(StatusCode::CONFLICT, "Delete the archive that is there first");
            }
            if job::start(&cfg, "cold_archive", move |cfg, slot| make(cfg, slot, part_mb * 1024 * 1024, &password)) {
                reply(StatusCode::ACCEPTED, &json!({"ok": true}))
            } else {
                refuse(StatusCode::CONFLICT, "A backup or restore is already running")
            }
        }
        Route::Check => match info(&cfg) {
            Some(i) => reply(StatusCode::OK, &json!({"ok": true, "damaged": damaged(&cfg, &i)})),
            None => refuse(StatusCode::NOT_FOUND, "There is no archive"),
        },
        Route::Delete => {
            // the job slot: nothing is being made or read while it goes
            // ("settings" is the kind the Automatic backups page does not report)
            let Some(mut slot) = job::Slot::take(&cfg, "settings") else { return refuse(StatusCode::CONFLICT, "A backup or restore is already running") };
            slot.finish(Ok(Value::Null));
            match std::fs::remove_dir_all(current(&cfg)) {
                Ok(()) => reply(StatusCode::OK, &json!({"ok": true})),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => reply(StatusCode::OK, &json!({"ok": true})),
                Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, &format!("It could not be deleted: {e}")),
            }
        }
        Route::Download(_) => refuse(StatusCode::NOT_FOUND, "Not found"),
    })
    .await
    .unwrap_or_else(|e| refuse(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))
}
