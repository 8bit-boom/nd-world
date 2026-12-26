//! Getting data back. Nothing here writes over live data: a whole-instance snapshot goes into the staged restore that the next start applies (the same as an
//! uploaded Full Backup), and a world snapshot becomes a download or a new world.

use std::path::{Path, PathBuf};

use rand::Rng;
use serde_json::{json, Value};

use super::engine::Repo;
use super::content::{self, Content, Omitted};
use super::job::{self, Slot};
use super::settings::{self, base, data_dir, make_dir, Destination};
use super::{stage, world_import};
use crate::config::Config;

/// A snapshot as the page shows it.
#[derive(Debug)]
pub struct Snapshot {
    pub id: String,
    pub time: String,
    pub tag: String,
    pub paths: Vec<String>,
    pub host: String,
}

impl Snapshot {
    pub fn is_world(&self) -> bool {
        self.tag.starts_with("world-")
    }

    /// "this" server's, "other" (another server's), or "unnamed": made before servers had their own names.
    pub fn server(&self, instance: &str) -> &'static str {
        if self.host == job::host(instance) {
            "this"
        } else if self.host == job::UNNAMED_HOST {
            "unnamed"
        } else {
            "other"
        }
    }

    pub fn view(&self, instance: &str) -> Value {
        let (tag, content) = Content::of_tag(&self.tag);
        let (kind, world) = match tag.strip_prefix("world-").and_then(|r| r.split_once('-')) {
            Some((id, slug)) => ("world", json!({"id": id.parse::<i64>().ok(), "slug": slug})),
            None => ("full", Value::Null),
        };
        json!({"id": self.id, "time": self.time, "kind": kind, "world": world, "server": self.server(instance), "content": content.key(),
            "server_id": self.host.strip_prefix(job::UNNAMED_HOST).map(|h| h.trim_start_matches('-'))})
    }
}

fn open<'a>(cfg: &'a Config, destination: &str) -> Result<(Repo<'a>, Destination), String> {
    let s = settings::load(cfg)?;
    let dest = s.destination(destination).ok_or("That destination is not there")?.clone();
    Ok((Repo::open(cfg, &dest, s.passphrase_for(&dest)?)?, dest))
}

fn parse(listing: &str) -> Result<Vec<Snapshot>, String> {
    let rows: Vec<Value> = serde_json::from_str(listing.trim()).map_err(|_| "restic's list could not be read")?;
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut out: Vec<Snapshot> = rows
        .iter()
        .map(|r| Snapshot {
            id: text(&r["id"]),
            time: text(&r["time"]),
            tag: text(&r["tags"][0]),
            paths: r["paths"].as_array().map(|a| a.iter().map(text).collect()).unwrap_or_default(),
            host: text(&r["hostname"]),
        })
        .filter(|s| (Content::of_tag(&s.tag).0 == "full" || s.tag.starts_with("world-")) && (s.host == job::UNNAMED_HOST || s.host.starts_with(&job::host(""))))
        .collect();
    out.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.tag.cmp(&b.tag)));
    Ok(out)
}

pub fn list(cfg: &Config, destination: &str) -> Result<Vec<Snapshot>, String> {
    let (repo, _) = open(cfg, destination)?;
    parse(&repo.ok(&["snapshots", "--json", "--no-lock"], false)?)
}

fn find(repo: &Repo, id: &str) -> Result<Snapshot, String> {
    if id.len() < 8 || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("That is not a snapshot".into());
    }
    let all = parse(&repo.ok(&["snapshots", "--json", "--no-lock"], false)?)?;
    all.into_iter().find(|s| s.id.starts_with(id)).ok_or_else(|| "That snapshot is not there".into())
}

/// `restic restore <snapshot>:<folder in it> --target <folder here>`
fn extract(repo: &Repo, snapshot: &str, folder: &str, target: &Path) -> Result<(), String> {
    make_dir(target).map_err(|e| e.to_string())?;
    repo.ok(&["restore", &format!("{snapshot}:{folder}"), "--target", &target.to_string_lossy(), "--no-lock"], true)?;
    scrub(target).map_err(|e| format!("The restored files could not be checked: {e}"))
}

fn room_for(cfg: &Config, repo: &Repo, snapshot: &str, copies: u64) -> Result<(), String> {
    let out = repo.ok(&["stats", snapshot, "--mode", "restore-size", "--json", "--no-lock"], true)?;
    let size = serde_json::from_str::<Value>(out.trim()).ok().and_then(|v| v["total_size"].as_u64()).unwrap_or(0);
    let need = size.saturating_mul(copies).saturating_add(crate::disk::reserve_bytes());
    match crate::disk::free_bytes(crate::disk::existing_dir(&data_dir(cfg))) {
        Some(free) if free < need => Err(format!("Not enough free disk space to restore: it needs {} MB, {} MB are free", crate::disk::mb(need), free / (1024 * 1024))),
        _ => Ok(()),
    }
}

/// A folder for one restore, removed when it goes out of scope.
pub struct Scratch(pub PathBuf);

impl Scratch {
    fn new(cfg: &Config) -> Result<Scratch, String> {
        let dir = base(cfg).join("restore").join(format!("{:08x}", rand::thread_rng().gen::<u32>()));
        make_dir(&dir).map_err(|e| e.to_string())?;
        Ok(Scratch(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A whole-instance snapshot into `restore_staging/`, checked exactly as an uploaded Full Backup is; the next start applies it.
pub fn stage_full(cfg: &Config, slot: &Slot, destination: &str, snapshot: &str) -> Result<Value, String> {
    let staging = data_dir(cfg).join("restore_staging");
    if staging.join("world.db").exists() {
        return Err("A restore is already waiting. Apply it (restart) or cancel it on the Export & Backup page first".into());
    }
    let (repo, dest) = open(cfg, destination)?;
    slot.step("Reading the snapshot", &dest.name);
    let snap = find(&repo, snapshot)?;
    if snap.is_world() {
        return Err("That snapshot holds one world, not the whole server".into());
    }
    let staged = snap.paths.iter().find(|p| p.ends_with("/stage/full")).ok_or("The snapshot has no database in it")?.clone();
    // the download, and the copy the start makes of it
    room_for(cfg, &repo, &snap.id, 2)?;
    let partial = data_dir(cfg).join("restore_staging.partial");
    let _ = std::fs::remove_dir_all(&partial);
    let result = (|| -> Result<Value, String> {
        slot.step("Downloading", &dest.name);
        extract(&repo, &snap.id, &staged, &partial)?;
        let manifest: Value = std::fs::read(partial.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("The snapshot has no manifest")?;
        for name in ["uploads", "maps", "cartographer"] {
            if let Some(folder) = manifest["roots"][name].as_str() {
                extract(&repo, &snap.id, folder, &partial.join(name))?;
            }
        }
        slot.step("Checking the database", &dest.name);
        let worlds = crate::restore::check_database(&partial.join("world.db"))?;
        // nothing is removed by the restore: what a partial backup lacks and this server has stays
        let omitted = content::omitted_of(&manifest);
        let content = manifest["content"].as_str().unwrap_or("all");
        let missing = missing_here(cfg, &omitted);
        let shown = json!({"app": "nd-world", "created_at": snap.time, "tables": manifest["tables"], "content": content, "omitted": omitted.len(), "missing": missing, "previews_left_out": manifest["previews_left_out"]});
        std::fs::write(partial.join("manifest.json"), shown.to_string()).map_err(|e| e.to_string())?;
        publish(&partial, &staging)?;
        Ok(json!({"staged": true, "worlds": worlds, "created_at": snap.time, "content": content, "omitted": omitted.len(), "missing": missing}))
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    result
}

/// Puts the files of a whole-instance snapshot in place where this server has none. Nothing is overwritten and the database is not touched: the second half of
/// a backup that was divided over two places.
pub fn add_files(cfg: &Config, slot: &Slot, destination: &str, snapshot: &str) -> Result<Value, String> {
    let (repo, dest) = open(cfg, destination)?;
    slot.step("Reading the snapshot", &dest.name);
    let snap = find(&repo, snapshot)?;
    if snap.is_world() {
        return Err("That snapshot holds one world, not the whole server".into());
    }
    let staged = snap.paths.iter().find(|p| p.ends_with("/stage/full")).ok_or("The snapshot has no database in it")?.clone();
    room_for(cfg, &repo, &snap.id, 2)?;
    let scratch = Scratch::new(cfg)?;
    slot.step("Downloading", &dest.name);
    extract(&repo, &snap.id, &staged, &scratch.0.join("full"))?;
    let manifest: Value = std::fs::read(scratch.0.join("full/manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("The snapshot has no manifest")?;
    let (mut added, mut present, mut failed, mut pictures) = (0u64, 0u64, 0u64, Vec::new());
    for name in ["uploads", "maps", "cartographer"] {
        let Some(folder) = manifest["roots"][name].as_str() else { continue };
        let from = scratch.0.join(name);
        extract(&repo, &snap.id, folder, &from)?;
        slot.step("Adding files", &dest.name);
        for (rel, _) in content::files(&from, false) {
            let Some(to) = rel.to_str().and_then(|r| here(cfg, &format!("{name}/{r}"))) else {
                failed += 1;
                continue;
            };
            // a map or a schematic background is found by its name with any ending: another one would be shown instead
            if to.symlink_metadata().is_ok() || (name == "uploads" && picture_under_that_name(&to, &rel)) {
                present += 1;
            } else if world_import::put(&from.join(&rel), &to).is_ok() {
                added += 1;
                if name == "uploads" {
                    pictures.push(to);
                }
            } else {
                failed += 1;
            }
        }
    }
    if manifest["previews_left_out"].as_u64().unwrap_or(0) > 0 {
        crate::imaging::thumbnail_missing(cfg, pictures);
    }
    Ok(json!({"added": added, "present": present, "failed": failed, "created_at": snap.time}))
}

/// Whether `to` is one of the pictures found by name (`uploads/maps`, `uploads/schematics`) and one of that name, with whatever ending, is here.
fn picture_under_that_name(to: &Path, rel: &Path) -> bool {
    const ENDINGS: [&str; 6] = ["webp", "jpg", "jpeg", "png", "gif", "avif"];
    let folder = rel.parent().and_then(|p| p.to_str());
    let picture = rel.extension().and_then(|e| e.to_str()).is_some_and(|e| ENDINGS.iter().any(|x| e.eq_ignore_ascii_case(x)));
    matches!(folder, Some("maps") | Some("schematics")) && picture && ENDINGS.iter().any(|e| to.with_extension(e).is_file())
}

/// Where a file a partial backup lacks would be on this server.
fn here(cfg: &Config, key: &str) -> Option<PathBuf> {
    let (root, rel) = content::below(key)?;
    Some(match root {
        "cartographer" => std::path::absolute(&cfg.accel_root).ok()?.join(root).join(rel),
        _ => data_dir(cfg).join(root).join(rel),
    })
}

fn missing_here(cfg: &Config, omitted: &Omitted) -> usize {
    omitted.keys().filter(|key| !here(cfg, key).is_some_and(|p| p.is_file())).count()
}

/// Puts the uploads a partial world snapshot lacks next to it, from this server where the same file (by name and size) is here: they are then restored
/// like any other. Links, so nothing of the server is moved or changed. Returns what is not here.
fn borrow(cfg: &Config, scratch: &Path, omitted: &Omitted) -> Vec<String> {
    let mut missing = vec![];
    for (key, size) in omitted {
        let Some(("uploads", rel)) = content::below(key) else { continue };
        let live = data_dir(cfg).join("uploads").join(rel);
        let same = std::fs::symlink_metadata(&live).is_ok_and(|m| m.is_file() && m.len() == *size);
        if !same || world_import::put(&live, &scratch.join("uploads").join(rel)).is_err() {
            if let Some(rel) = rel.to_str() {
                missing.push(rel.to_string());
            }
        }
    }
    missing
}

/// Makes a finished download the waiting restore, unless another one appeared while it was downloading.
pub fn publish(partial: &Path, staging: &Path) -> Result<(), String> {
    if staging.exists() {
        return Err("There is already a restore_staging folder on the server, which is kept. Apply or cancel that restore (or move the folder away) first".into());
    }
    std::fs::rename(partial, staging).map_err(|e| format!("The restore could not be staged: {e}"))
}

/// Removes whatever is not a plain file or folder (restic restores links as links, and a link could lead anywhere).
pub fn scrub(dir: &Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let kind = e.file_type()?;
        if kind.is_dir() {
            scrub(&e.path())?;
        } else if !kind.is_file() {
            std::fs::remove_file(e.path())?;
        }
    }
    Ok(())
}

/// A world snapshot unpacked into a scratch folder.
fn unpack_world(cfg: &Config, slot: &Slot, destination: &str, snapshot: &str) -> Result<(Scratch, Snapshot, Value), String> {
    let (repo, dest) = open(cfg, destination)?;
    slot.step("Reading the snapshot", &dest.name);
    let snap = find(&repo, snapshot)?;
    if !snap.is_world() {
        return Err("That snapshot holds the whole server, not one world".into());
    }
    let staged = snap.paths.first().filter(|p| p.contains("/stage/worlds/")).ok_or("The snapshot has no world in it")?.clone();
    room_for(cfg, &repo, &snap.id, 2)?;
    let scratch = Scratch::new(cfg)?;
    slot.step("Downloading", &dest.name);
    extract(&repo, &snap.id, &staged, &scratch.0)?;
    let manifest: Value = std::fs::read(scratch.0.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("The snapshot has no manifest")?;
    let db = stage::read_only(&scratch.0.join("world.db"))?;
    let check: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    if check != "ok" || manifest["world"]["id"].as_i64().is_none() {
        return Err("The world's copy in this snapshot is damaged".into());
    }
    Ok((scratch, snap, manifest))
}

pub fn downloads_dir(cfg: &Config) -> PathBuf {
    base(cfg).join("downloads")
}

/// Downloads older than a day are removed.
pub fn sweep_downloads(cfg: &Config) {
    for e in std::fs::read_dir(downloads_dir(cfg)).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 86400);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The world's entities as the file "Import" on the Worlds page reads.
pub fn world_download(cfg: &Config, slot: &Slot, destination: &str, snapshot: &str) -> Result<Value, String> {
    let (scratch, snap, manifest) = unpack_world(cfg, slot, destination, snapshot)?;
    let db = stage::read_only(&scratch.0.join("world.db"))?;
    let world = manifest["world"]["id"].as_i64().unwrap_or(0);
    let omitted = content::omitted_of(&manifest);
    let missing = borrow(cfg, &scratch.0, &omitted);
    let (slug, text) = crate::export::world_export_without(&db, &scratch.0.join("uploads"), world, &missing.iter().cloned().collect()).ok_or("The world's entities could not be exported")?;
    sweep_downloads(cfg);
    let slug: String = slug.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let name = format!("{slug}-{}-export.json", snap.id.get(..8).unwrap_or("backup"));
    let path = downloads_dir(cfg).join(&name);
    settings::write_private(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(json!({"download": name, "content": manifest["content"].as_str().unwrap_or("all"), "omitted": omitted.len(), "missing": missing.len()}))
}

pub fn world_as_new(cfg: &Config, slot: &Slot, destination: &str, snapshot: &str) -> Result<Value, String> {
    let (scratch, snap, manifest) = unpack_world(cfg, slot, destination, snapshot)?;
    slot.step("Making the new world", "");
    let omitted = content::omitted_of(&manifest);
    let missing = borrow(cfg, &scratch.0, &omitted);
    let mut report = world_import::import(cfg, &scratch.0, manifest["world"]["id"].as_i64().unwrap_or(0), snap.time.get(..10).unwrap_or(""), &missing)?;
    report["content"] = json!(manifest["content"].as_str().unwrap_or("all"));
    report["omitted"] = json!(omitted.len());
    report["missing"] = json!(missing.len());
    if report["files_pending"] == json!(true) {
        // the journal needs them at the next start
        std::mem::forget(scratch);
    }
    Ok(report)
}
