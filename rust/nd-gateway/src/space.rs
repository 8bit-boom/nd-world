//! What takes space (docs/COMPRESSION_PLAN.md, pass 1). GM only. Everything here reads: no file and no row is changed, moved or removed.
//!
//! * `GET /api/space`             sizes by kind, the largest files, what could be saved without losing quality, what backups leave out
//! * `GET /api/space/duplicates`  files with the same content
//! * `GET /api/space/unused`      uploads nothing seems to refer to
//!
//! One look at a time, on a blocking thread (they walk every file; duplicates and unused files read many).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auto_backup::{content, settings, stage};
use crate::config::Config;

const LARGEST: usize = 20;
/// Most groups of duplicates, or files without a reference, that are listed (the totals count all of them).
const LISTED: usize = 200;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Route {
    Overview,
    Duplicates,
    Unused,
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    if method != Method::GET {
        return None;
    }
    match path {
        "/api/space" => Some(Route::Overview),
        "/api/space/duplicates" => Some(Route::Duplicates),
        "/api/space/unused" => Some(Route::Unused),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn reply(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder().status(status).header("content-type", "application/json").header("cache-control", "private, no-store").body(Body::from(value.to_string())).expect("response")
}

struct File {
    root: &'static str,
    rel: PathBuf,
    at: PathBuf,
    size: u64,
    kind: &'static str,
}

impl File {
    fn key(&self) -> String {
        format!("{}/{}", self.root, self.rel.to_string_lossy())
    }
}

/// What a file counts as: the first of these that fits.
fn kind_of(root: &str, rel: &Path, preview: bool) -> &'static str {
    const RECORDINGS: [&str; 2] = ["live", "session_audio"];
    const VIDEO: &[&str] = &["mp4", "m4v", "webm", "mkv", "mov", "avi", "wmv", "flv", "mpg", "mpeg", "ts", "m2ts", "3gp", "3g2", "ogv"];
    const DOCUMENTS: &[&str] = &["pdf", "doc", "docx", "odt", "rtf", "xls", "xlsx", "ods", "ppt", "pptx", "odp", "epub", "txt", "md", "markdown", "csv", "tsv", "html", "htm"];
    let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let first = rel.components().next().and_then(|c| c.as_os_str().to_str()).unwrap_or("");
    // the same rule as the backups: video, audio, and whatever is not text in the recording folders
    let sound_or_video = !content::Content::NoAv.keeps(root, rel, 0);
    if preview {
        "preview"
    } else if sound_or_video && root == "uploads" && RECORDINGS.iter().any(|r| r.eq_ignore_ascii_case(first)) {
        "recording"
    } else if sound_or_video && VIDEO.contains(&ext.as_str()) {
        "video"
    } else if sound_or_video {
        "audio"
    } else {
        match ext.as_str() {
            "jpg" | "jpeg" => "jpeg",
            "png" => "png",
            "avif" | "webp" | "gif" => "web_image",
            e if DOCUMENTS.contains(&e) => "document",
            _ => "other",
        }
    }
}

/// Every upload, map and map-project file, as a backup sees them.
fn all_files(cfg: &Config) -> Vec<File> {
    let mut out = vec![];
    for (name, root) in stage::roots(cfg) {
        let list = content::files(&root, name == "uploads");
        let previews = if name == "uploads" { content::previews(&root, &list) } else { BTreeSet::new() };
        for (rel, size) in list {
            let kind = kind_of(name, &rel, previews.contains(&rel));
            out.push(File { root: name, at: root.join(&rel), rel, size, kind });
        }
    }
    out.sort_by(|a, b| (a.root, &a.rel).cmp(&(b.root, &b.rel)));
    out
}

fn folder_size(dir: &Path) -> u64 {
    content::files(dir, false).iter().map(|(_, size)| size).sum()
}

fn overview(cfg: &Config) -> Value {
    let database: u64 = ["", "-wal"].iter().map(|s| std::fs::metadata(format!("{}{s}", cfg.db_path.display())).map_or(0, |m| m.len())).sum();
    let files = all_files(cfg);
    let mut kinds: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for f in &files {
        let k = kinds.entry(f.kind).or_default();
        k.0 += 1;
        k.1 += f.size;
    }
    let bytes = |k: &str| kinds.get(k).map_or(0, |v| v.1);
    let mut largest: Vec<&File> = files.iter().collect();
    largest.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| (a.root, &a.rel).cmp(&(b.root, &b.rel))));
    let data = settings::data_dir(cfg);
    json!({
        "ok": true,
        "database": database,
        "files": files.len(),
        "bytes": database + files.iter().map(|f| f.size).sum::<u64>(),
        "kinds": kinds.iter().map(|(k, (n, b))| json!({"kind": k, "files": n, "bytes": b})).collect::<Vec<_>>(),
        "largest": largest.iter().take(LARGEST).map(|f| json!({"path": f.key(), "bytes": f.size, "kind": f.kind})).collect::<Vec<_>>(),
        // estimates from the measurements of docs/COMPRESSION_PLAN.md section 2
        "estimate": {"jpeg": bytes("jpeg") * 22 / 100, "png": bytes("png") * 34 / 100, "preview": bytes("preview"), "wav_files": files.iter().filter(|f| f.rel.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"))).map(|f| f.size).sum::<u64>()},
        "not_in_backups": {"pre_upgrade": folder_size(&data.join("pre-upgrade")), "map_tiles": folder_size(&data.join("map_tiles"))},
        "choices": stage::estimate(cfg, settings::load(cfg).map(|s| s.skip_previews).unwrap_or(true)),
    })
}

fn sha256_of(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut chunk = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&chunk[..n]);
    }
}

/// Files with the same content. Only files of equal size are read; two names of one file (a hard link) are not a duplicate.
fn duplicates(cfg: &Config) -> Value {
    let mut by_size: BTreeMap<u64, Vec<File>> = BTreeMap::new();
    for f in all_files(cfg).into_iter().filter(|f| f.size > 0 && f.kind != "preview") {
        by_size.entry(f.size).or_default().push(f);
    }
    let mut groups: Vec<(u64, Vec<String>)> = vec![];
    for (size, files) in by_size.into_iter().filter(|(_, v)| v.len() > 1) {
        let mut seen = BTreeSet::new();
        let mut same: HashMap<[u8; 32], Vec<String>> = HashMap::new();
        for f in files {
            let Ok(meta) = std::fs::metadata(&f.at) else { continue };
            if !seen.insert((meta.dev(), meta.ino())) {
                continue;
            }
            if let Ok(hash) = sha256_of(&f.at) {
                same.entry(hash).or_default().push(f.key());
            }
        }
        groups.extend(same.into_values().filter(|v| v.len() > 1).map(|mut v| {
            v.sort();
            (size, v)
        }));
    }
    groups.sort_by(|a, b| (b.0 * (b.1.len() as u64 - 1)).cmp(&(a.0 * (a.1.len() as u64 - 1))).then_with(|| a.1.cmp(&b.1)));
    let extra: u64 = groups.iter().map(|(size, paths)| size * (paths.len() as u64 - 1)).sum();
    json!({"ok": true, "count": groups.len(), "extra_bytes": extra,
        "groups": groups.iter().take(LISTED).map(|(size, paths)| json!({"bytes": size, "paths": paths})).collect::<Vec<_>>()})
}

/// Folders whose files are found by the page of their session, not by a reference.
const BY_FOLDER: [&str; 4] = ["live", "session_audio", "session_media", crate::originals::FOLDER];

/// Uploads that no row of the database, map file or map project names. A name can hide in ways this cannot see, so this is only ever a list.
fn unused(cfg: &Config) -> Result<Value, String> {
    let data = settings::data_dir(cfg);
    let uploads = data.join("uploads");
    let (all, families) = stage::index_uploads(&uploads);
    let db = stage::read_only(&cfg.db_path)?;
    let mut named = BTreeSet::new();
    stage::all_text(&db, &all, &mut named)?;
    // a column may hold the file's name alone, without its folder
    let mut by_name: HashMap<&str, Vec<&String>> = HashMap::new();
    for rel in &all {
        by_name.entry(rel.rsplit('/').next().unwrap_or(rel)).or_default().push(rel);
    }
    let mut whole = BTreeSet::new();
    text_values(&db, &mut |t| {
        if let Some(found) = by_name.get(t) {
            whole.extend(found.iter().map(|s| s.to_string()));
        }
    })?;
    named.append(&mut whole);
    for (name, root) in stage::roots(cfg) {
        if name == "uploads" {
            continue;
        }
        for (rel, size) in content::files(&root, false) {
            if size <= 10 * 1024 * 1024 {
                if let Ok(text) = std::fs::read_to_string(root.join(&rel)) {
                    stage::names_in(&text, &all, &mut named);
                }
            }
        }
    }
    let mut used: BTreeSet<String> = named.iter().map(|n| crate::upload_access::family(n)).collect();
    // a map's pictures go by the map's name
    for (rel, _) in content::files(&data.join("maps"), false) {
        if let Some(slug) = rel.to_str().and_then(|r| r.strip_suffix(".json")) {
            used.insert(format!("maps/{slug}"));
        }
    }
    let mut found: Vec<(u64, String)> = vec![];
    for (family, files) in &families {
        let folder = family.split('/').next().unwrap_or("");
        if used.contains(family) || BY_FOLDER.contains(&folder) {
            continue;
        }
        let originals: BTreeSet<PathBuf> = {
            let list: Vec<(PathBuf, u64)> = files.iter().map(|f| (PathBuf::from(f), 0)).collect();
            let previews = content::previews(&uploads, &list);
            list.into_iter().map(|(f, _)| f).filter(|f| !previews.contains(f)).collect()
        };
        for f in originals {
            if let Ok(meta) = std::fs::metadata(uploads.join(&f)) {
                found.push((meta.len(), format!("uploads/{}", f.to_string_lossy())));
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let bytes: u64 = found.iter().map(|f| f.0).sum();
    Ok(json!({"ok": true, "count": found.len(), "bytes": bytes,
        "files": found.iter().take(LISTED).map(|(size, path)| json!({"path": path, "bytes": size})).collect::<Vec<_>>()}))
}

/// Every text value of every table.
fn text_values(db: &rusqlite::Connection, see: &mut dyn FnMut(&str)) -> Result<(), String> {
    let fail = |e: rusqlite::Error| e.to_string();
    let mut st = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").map_err(fail)?;
    let tables: Vec<String> = st.query_map([], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    for t in tables.iter().filter(|t| stage::ident(t)) {
        let mut st = db.prepare(&format!("SELECT * FROM \"{t}\"")).map_err(fail)?;
        let n = st.column_count();
        let mut rows = st.query([]).map_err(fail)?;
        while let Some(row) = rows.next().map_err(fail)? {
            for i in 0..n {
                if let Ok(rusqlite::types::ValueRef::Text(b)) = row.get_ref(i) {
                    see(&String::from_utf8_lossy(b));
                }
            }
        }
    }
    Ok(())
}

/// One look at a time (per data folder): it reads every file, and two at once would only slow each other down.
struct Looking(PathBuf);

static LOOKING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

impl Looking {
    fn start(data: &Path) -> Option<Looking> {
        let mut busy = LOOKING.lock().unwrap_or_else(|e| e.into_inner());
        (!busy.iter().any(|p| p == data)).then(|| {
            busy.push(data.to_path_buf());
            Looking(data.to_path_buf())
        })
    }
}

impl Drop for Looking {
    fn drop(&mut self) {
        LOOKING.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != &self.0);
    }
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Response<Body> {
    let Some(route) = parse(req.method(), req.uri().path()) else { return reply(StatusCode::NOT_FOUND, &json!({"ok": false, "detail": "Not found"})) };
    let (method, uri, headers) = (req.method().clone(), req.uri().clone(), req.headers().clone());
    tokio::task::spawn_blocking(move || {
        if let Err(refusal) = crate::auto_backup::gm(&cfg, &method, &uri, &headers) {
            return refusal;
        }
        let Some(_one) = Looking::start(&cfg.db_path) else { return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": "The files are already being looked through. Try again in a moment"})) };
        match route {
            Route::Overview => reply(StatusCode::OK, &overview(&cfg)),
            Route::Duplicates => reply(StatusCode::OK, &duplicates(&cfg)),
            Route::Unused => match unused(&cfg) {
                Ok(v) => reply(StatusCode::OK, &v),
                Err(e) => reply(StatusCode::INTERNAL_SERVER_ERROR, &json!({"ok": false, "detail": e})),
            },
        }
    })
    .await
    .unwrap_or_else(|_| reply(StatusCode::INTERNAL_SERVER_ERROR, &json!({"ok": false, "detail": "Internal error"})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_look_at_a_time_per_data_folder() {
        let first = Looking::start(Path::new("/a")).unwrap();
        assert!(Looking::start(Path::new("/a")).is_none());
        assert!(Looking::start(Path::new("/b")).is_some());
        drop(first);
        assert!(Looking::start(Path::new("/a")).is_some());
    }
}
