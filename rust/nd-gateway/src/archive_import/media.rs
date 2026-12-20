//! Pictures, audio and video clips of an archive attached to the entities they belong to (docs/IMPORT_PLAN.md IM-14).
//!
//! Matching (`auto_match`, pure): (1) what a note, table row or export names (explicit), (2) a file named like the entity or one of its aliases,
//! (3) the only picture in a folder named like the entity, (4) the pictures beside a note that sits in a folder of its own name. A file goes to one
//! entity only. After Apply (`attach`): a picture becomes the portrait only when the entity has none and the match is (1) or (2) (OD-04); every other
//! picture is kept on the Media tab, hidden from players; clips (audio and video) are attached hidden. Battle maps (.dd2vtt / .uvtt) belong to no entity: each becomes
//! a new schematic, the GM's until they show it (`attach_maps`). Everything made is recorded for Undo (`undo`, `undo_maps`).

use super::inventory::Item;
use crate::config::Config;
use crate::doc_import::dupes::norm_name;
use crate::doc_import::proposal::MediaRef;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A file of the archive that may be attached.
#[derive(Debug, Clone)]
pub struct Cand {
    pub idx: i64,
    pub path: String,
    pub class: String,
}

/// What `auto_match` needs to know about one proposed entity.
#[derive(Debug, Clone, Default)]
pub struct RowKey {
    /// the normalised name and aliases
    pub names: Vec<String>,
    /// the folder of the note the entry came from, and the note's name without extension (both as written)
    pub src_folder: String,
    pub src_stem: String,
}

fn stem_of(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file).to_string()
}

fn folder_of(path: &str) -> String {
    path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default()
}

fn last_component(folder: &str) -> &str {
    folder.rsplit('/').next().unwrap_or(folder)
}

/// For every row its media: what it named itself, then what the rules found.
pub fn auto_match(cands: &[Cand], rows: &[RowKey], explicit: &[Vec<MediaRef>]) -> Vec<Vec<MediaRef>> {
    let mut out: Vec<Vec<MediaRef>> = (0..rows.len()).map(|i| explicit.get(i).cloned().unwrap_or_default()).collect();
    let mut taken: std::collections::HashSet<i64> = out.iter().flatten().map(|m| m.item_idx).collect();
    // (2) the file's own name
    for c in cands {
        if taken.contains(&c.idx) {
            continue;
        }
        let stem = norm_name(&stem_of(&c.path));
        if stem.is_empty() {
            continue;
        }
        if let Some(i) = rows.iter().position(|r| r.names.contains(&stem)) {
            out[i].push(MediaRef { item_idx: c.idx, how: "name".into() });
            taken.insert(c.idx);
        }
    }
    // (3) the only picture of a folder named like the entity
    for c in cands.iter().filter(|c| c.class == "image") {
        if taken.contains(&c.idx) {
            continue;
        }
        let folder = folder_of(&c.path);
        if folder.is_empty() {
            continue;
        }
        let in_folder = cands.iter().filter(|o| o.class == "image" && folder_of(&o.path) == folder).count();
        let key = norm_name(last_component(&folder));
        if in_folder == 1 && !key.is_empty() {
            if let Some(i) = rows.iter().position(|r| r.names.contains(&key)) {
                out[i].push(MediaRef { item_idx: c.idx, how: "folder".into() });
                taken.insert(c.idx);
            }
        }
    }
    // (4) a note that sits in a folder of its own name brings the pictures and clips of that folder
    for (i, r) in rows.iter().enumerate() {
        if r.src_folder.is_empty() || r.src_stem.is_empty() || norm_name(last_component(&r.src_folder)) != norm_name(&r.src_stem) {
            continue;
        }
        let prefix = format!("{}/", r.src_folder);
        for c in cands {
            if !taken.contains(&c.idx) && c.path.starts_with(&prefix) {
                out[i].push(MediaRef { item_idx: c.idx, how: "folder".into() });
                taken.insert(c.idx);
            }
        }
    }
    out
}

/// A picture found inside a document: which document, under which headings (`A > B`), and its item.
#[derive(Debug, Clone, PartialEq)]
pub struct DocPicture {
    pub doc_path: String,
    pub heading: String,
    pub item_idx: i64,
}

/// The pictures of the batch that sat inside its .docx / .odt files (IM-25).
pub fn document_pictures(db: &Connection, bid: i64) -> Vec<DocPicture> {
    db.prepare("SELECT idx, result_json FROM archive_import_items WHERE batch_id=?1 AND idx>=?2 AND class='image' AND status='extracted' ORDER BY idx")
        .and_then(|mut s| {
            s.query_map(params![bid, super::run::DOC_PICTURE_BASE], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map(|it| it.flatten().filter_map(|(idx, j)| {
                    let v: Value = serde_json::from_str(&j).ok()?;
                    Some(DocPicture { doc_path: v["doc_path"].as_str()?.to_string(), heading: v["heading"].as_str()?.to_string(), item_idx: idx })
                }).collect())
        })
        .unwrap_or_default()
}

/// The media an entry gets from the pictures of its own section: pictures of a document whose headings are one of the entry's sections (and, when the
/// entry knows its file, that file). How is `document`: a picture of the Media tab, never the portrait.
pub fn document_media(pics: &[DocPicture], sections: &[String], source_path: Option<&str>) -> Vec<MediaRef> {
    pics.iter()
        .filter(|p| sections.iter().any(|s| *s == p.heading) && source_path.is_none_or(|sp| sp.is_empty() || p.doc_path.chars().take(200).collect::<String>() == sp))
        .map(|p| MediaRef { item_idx: p.item_idx, how: "document".into() })
        .collect()
}

/// The files of a batch that are unpacked and may be attached.
pub fn candidates(items: &[Item]) -> Vec<Cand> {
    items.iter().filter(|i| i.idx < super::run::DOC_PICTURE_BASE && matches!(i.class.as_str(), "image" | "audio" | "video") && i.status == "extracted").map(|i| Cand { idx: i.idx, path: i.path.clone(), class: i.class.clone() }).collect()
}

/// The unpacked file of an item.
pub fn file_of(tmp: &Path, it: &Item) -> PathBuf {
    if it.parent_idx < 0 {
        super::safety::member_path(tmp, it.idx as usize)
    } else {
        super::safety::member_path(&tmp.join(format!("n{}", it.parent_idx)), (it.idx - super::run::base_of(it.parent_idx)) as usize)
    }
}

/// Is the match one that may become the portrait?
fn portrait_ok(how: &str) -> bool {
    matches!(how, "explicit" | "name")
}

fn uploads_of(cfg: &Config) -> PathBuf {
    cfg.db_path.parent().map(|p| p.join("uploads")).unwrap_or_else(|| PathBuf::from("uploads"))
}

/// Attach the media of the rows that were written. `written` is (row id, entity id, name); `rows` are the server's rows (with their `media`).
/// Returns `(records for Undo, report)`.
pub fn attach(cfg: &Config, db: &Connection, wid: i64, bid: i64, rows: &std::collections::HashMap<String, Value>, written: &[(String, i64, String)]) -> (Vec<Value>, Value) {
    let items = super::load_items(db, bid);
    let tmp = super::store::tmp_dir(cfg, bid);
    let uploads = uploads_of(cfg);
    let mut records: Vec<Value> = Vec::new();
    let (mut portraits, mut pictures, mut clips, mut videos) = (0, 0, 0, 0);
    let mut skipped: Vec<Value> = Vec::new();
    for (row_id, eid, ename) in written {
        let Some(row) = rows.get(row_id) else { continue };
        let Some(media) = row["media"].as_array() else { continue };
        for m in media {
            let (Some(idx), how) = (m["item_idx"].as_i64(), m["how"].as_str().unwrap_or("")) else { continue };
            let Some(it) = items.iter().find(|i| i.idx == idx) else { continue };
            let src = file_of(&tmp, it);
            let why_not = |why: &str| json!({"path": it.path, "entity": ename, "why": why});
            if !src.exists() {
                skipped.push(why_not("the file was not unpacked"));
                continue;
            }
            let filename = it.path.rsplit('/').next().unwrap_or(&it.path).to_string();
            let caption = stem_of(&it.path);
            match it.class.as_str() {
                "image" => {
                    let has_portrait: bool = db.query_row("SELECT COALESCE(image_url,'')<>'' FROM entities WHERE id=?1 AND world_id=?2", params![eid, wid], |r| r.get(0)).unwrap_or(true);
                    if !has_portrait && portrait_ok(how) {
                        match crate::entity_media::attach_picture(db, &uploads, *eid, &src, &filename, &caption, false, false) {
                            Ok(a) => {
                                let _ = db.execute("UPDATE entities SET image_url=?1, updated_at=?2 WHERE id=?3", params![a.url, crate::orm::now_stamp(), eid]);
                                records.push(json!({"entity_id": eid, "kind": "portrait", "url": a.url, "files": a.files, "item_idx": idx}));
                                portraits += 1;
                            }
                            Err(why) => skipped.push(why_not(&why)),
                        }
                    } else {
                        match crate::entity_media::attach_picture(db, &uploads, *eid, &src, &filename, &caption, false, true) {
                            Ok(a) => {
                                records.push(json!({"entity_id": eid, "kind": "picture", "uid": a.uid, "url": a.url, "files": a.files, "item_idx": idx}));
                                pictures += 1;
                            }
                            Err(why) => skipped.push(why_not(&why)),
                        }
                    }
                }
                "audio" => match crate::entity_media::attach_audio(db, &uploads, wid, *eid, ename, &src, &filename, false) {
                    Ok(a) => {
                        records.push(json!({"entity_id": eid, "kind": "clip", "clip_id": a.uid.parse::<i64>().unwrap_or(0), "url": a.url, "files": a.files, "item_idx": idx}));
                        clips += 1;
                    }
                    Err(why) => skipped.push(why_not(&why)),
                },
                "video" => match crate::entity_media::attach_video(db, &uploads, wid, *eid, ename, &src, &filename, false) {
                    Ok(a) => {
                        records.push(json!({"entity_id": eid, "kind": "video", "clip_id": a.uid.parse::<i64>().unwrap_or(0), "url": a.url, "files": a.files, "item_idx": idx}));
                        videos += 1;
                    }
                    Err(why) => skipped.push(why_not(&why)),
                },
                _ => {}
            }
        }
    }
    (records, json!({"portraits": portraits, "pictures": pictures, "clips": clips, "videos": videos, "skipped": skipped}))
}

/// The most maps one archive import adds to a world.
pub const MAX_MAPS_PER_IMPORT: usize = 50;

/// The battle maps of the batch (class `map`, choice `map`, unpacked): each becomes a new schematic, the GM's until they show it to players. Returns
/// `(records for Undo, the maps that could not be imported as {path, entity: "", why})`. A record is `{kind: "map", schematic_id, slug, name, files,
/// item_idx, path, scene_rev}`.
pub fn attach_maps(cfg: &Config, db: &Connection, wid: i64, bid: i64) -> (Vec<Value>, Vec<Value>) {
    let items = super::load_items(db, bid);
    let tmp = super::store::tmp_dir(cfg, bid);
    let uploads = uploads_of(cfg);
    let mut records: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for it in items.iter().filter(|i| i.class == "map" && i.status == "extracted" && super::inventory::effective(i, false) == "map") {
        let why_not = |why: &str| json!({"path": it.path, "entity": "", "why": why});
        if records.len() >= MAX_MAPS_PER_IMPORT {
            skipped.push(why_not(&format!("at most {MAX_MAPS_PER_IMPORT} maps are imported at once")));
            continue;
        }
        let src = file_of(&tmp, it);
        // streamed: the file is read by the importer from disk, at most the map size limit of the class (never the whole archive)
        let raw = match std::fs::File::open(&src).and_then(|f| {
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(f, super::safety::Limits::from_env().max_map_file + 1), &mut buf).map(|_| buf)
        }) {
            Ok(b) if b.len() as u64 <= super::safety::Limits::from_env().max_map_file => b,
            Ok(_) => {
                skipped.push(why_not("the map file is too large"));
                continue;
            }
            Err(_) => {
                skipped.push(why_not("the file was not unpacked"));
                continue;
            }
        };
        let filename = it.path.rsplit('/').next().unwrap_or(&it.path);
        match crate::edits::import_uvtt_file(db, &uploads, wid, &raw, "", filename) {
            Ok(m) => {
                let scene_rev: i64 = db.query_row("SELECT COALESCE(scene_rev,0) FROM schematics WHERE id=?1", params![m.id], |r| r.get(0)).unwrap_or(0);
                records.push(json!({"kind": "map", "schematic_id": m.id, "slug": m.slug, "name": stem_of(filename), "files": m.files, "item_idx": it.idx, "path": it.path, "scene_rev": scene_rev, "warnings": m.warnings}));
            }
            Err(why) => skipped.push(why_not(&why)),
        }
    }
    (records, skipped)
}

/// Take back the maps `attach_maps` made, for one file of the archive (`only_path`) or all of them; a map the GM changed since (its scene revision moved,
/// elements were added, or it is gone) is left. Marks what it handled `undone`. Returns (removed, left).
pub fn undo_maps(db: &Connection, wid: i64, records: &mut [Value], only_path: Option<&str>) -> (usize, usize) {
    let (mut removed, mut left) = (0, 0);
    for r in records.iter_mut() {
        if r["undone"] == json!(true) || only_path.is_some_and(|p| r["path"].as_str() != Some(p)) {
            continue;
        }
        let id = r["schematic_id"].as_i64().unwrap_or(0);
        let now: Option<(i64, String)> = db.query_row("SELECT COALESCE(scene_rev,0), COALESCE(elements_json,'[]') FROM schematics WHERE id=?1 AND world_id=?2", params![id, wid], |x| Ok((x.get(0)?, x.get(1)?))).optional().ok().flatten();
        match now {
            None => {
                r["undone"] = json!(true);
            }
            Some((rev, elements)) if rev == r["scene_rev"].as_i64().unwrap_or(0) && elements.trim() == "[]" => {
                let _ = db.execute("DELETE FROM schematic_floors WHERE schematic_id=?1", params![id]);
                let _ = db.execute("DELETE FROM schematics WHERE id=?1 AND world_id=?2", params![id, wid]);
                for f in r["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    let _ = std::fs::remove_file(f);
                }
                let _ = crate::orm::touch(db, wid);
                r["undone"] = json!(true);
                removed += 1;
            }
            Some(_) => left += 1,
        }
    }
    (removed, left)
}

/// Take back what `attach` made, for the entities that have not been edited since (`unedited(entity id)`); the entities' recorded `updated_at` are
/// refreshed through `touched` so the usual undo check still sees them as unchanged. Returns (removed, left).
pub fn undo(db: &Connection, wid: i64, records: &[Value], unedited: &dyn Fn(i64) -> bool, touched: &mut Vec<i64>) -> (usize, usize) {
    let (mut removed, mut left) = (0, 0);
    for r in records {
        let eid = r["entity_id"].as_i64().unwrap_or(0);
        if !unedited(eid) {
            left += 1;
            continue;
        }
        let url = r["url"].as_str().unwrap_or("");
        match r["kind"].as_str().unwrap_or("") {
            "picture" => {
                let stored: Option<String> = db.query_row("SELECT media_images_json FROM entities WHERE id=?1 AND world_id=?2", params![eid, wid], |x| x.get(0)).optional().ok().flatten().flatten();
                if let Some(mut items) = crate::entity_media::load_pictures(stored.as_deref()) {
                    let uid = r["uid"].as_str().unwrap_or("");
                    items.retain(|p| p["uid"].as_str() != Some(uid));
                    let _ = crate::entity_media::store_pictures(db, eid, &items);
                }
            }
            "portrait" => {
                let _ = db.execute("UPDATE entities SET image_url=NULL, updated_at=?1 WHERE id=?2 AND world_id=?3 AND image_url=?4", params![crate::orm::now_stamp(), eid, wid, url]);
            }
            "clip" => {
                let _ = db.execute("DELETE FROM audio_clips WHERE id=?1 AND world_id=?2 AND entity_id=?3", params![r["clip_id"].as_i64().unwrap_or(0), wid, eid]);
            }
            "video" => {
                let _ = db.execute("DELETE FROM video_clips WHERE id=?1 AND world_id=?2 AND entity_id=?3", params![r["clip_id"].as_i64().unwrap_or(0), wid, eid]);
            }
            _ => {}
        }
        for f in r["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let _ = std::fs::remove_file(f);
        }
        if !touched.contains(&eid) {
            touched.push(eid);
        }
        removed += 1;
    }
    (removed, left)
}

/// The rows' media as the review shows them: `{item_idx, how, path, class}` for every explicit ref and every automatic match among the unpacked files.
pub fn decorate(db: &Connection, bid: i64, rows: &[(Vec<String>, String, String, Vec<MediaRef>)]) -> Vec<Vec<Value>> {
    let items = super::load_items(db, bid);
    let cands = candidates(&items);
    let keys: Vec<RowKey> = rows.iter().map(|(names, folder, stem, _)| RowKey { names: names.clone(), src_folder: folder.clone(), src_stem: stem.clone() }).collect();
    let explicit: Vec<Vec<MediaRef>> = rows.iter().map(|r| r.3.clone()).collect();
    auto_match(&cands, &keys, &explicit)
        .into_iter()
        .map(|list| {
            list.into_iter()
                .filter_map(|m| {
                    let it = items.iter().find(|i| i.idx == m.item_idx)?;
                    Some(json!({"item_idx": m.item_idx, "how": m.how, "path": it.path, "class": it.class, "ready": it.status == "extracted"}))
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(idx: i64, path: &str, class: &str) -> Cand {
        Cand { idx, path: path.into(), class: class.into() }
    }
    fn row(names: &[&str], folder: &str, stem: &str) -> RowKey {
        RowKey { names: names.iter().map(|n| norm_name(n)).collect(), src_folder: folder.into(), src_stem: stem.into() }
    }

    #[test]
    fn a_file_named_like_the_entity_or_its_alias_matches_by_name() {
        let cands = vec![cand(1, "img/Мира.png", "image"), cand(2, "img/Cap.jpg", "image"), cand(3, "img/other.png", "image")];
        let rows = vec![row(&["Мира", "Cap"], "", ""), row(&["Bob"], "", "")];
        let m = auto_match(&cands, &rows, &[vec![], vec![]]);
        assert_eq!(m[0].iter().map(|x| (x.item_idx, x.how.as_str())).collect::<Vec<_>>(), vec![(1, "name"), (2, "name")]);
        assert!(m[1].is_empty(), "nothing matched Bob and `other` is left alone");
    }

    #[test]
    fn explicit_refs_win_and_a_file_goes_to_one_entity() {
        let cands = vec![cand(1, "a/mira.png", "image")];
        let rows = vec![row(&["Bob"], "", ""), row(&["Mira"], "", "")];
        let m = auto_match(&cands, &rows, &[vec![MediaRef { item_idx: 1, how: "explicit".into() }], vec![]]);
        assert_eq!(m[0].len(), 1);
        assert!(m[1].is_empty(), "the note that named the file keeps it");
    }

    #[test]
    fn the_only_picture_of_a_folder_named_like_the_entity_and_a_note_in_its_own_folder() {
        let cands = vec![cand(1, "Мира/photo1.png", "image"), cand(2, "Pier/a.png", "image"), cand(3, "Pier/b.png", "image"), cand(4, "Gull/x.png", "image"), cand(5, "Gull/theme.mp3", "audio")];
        let rows = vec![row(&["Мира"], "", ""), row(&["Pier"], "", ""), row(&["The Gull"], "Gull", "Gull")];
        let m = auto_match(&cands, &rows, &[vec![], vec![], vec![]]);
        assert_eq!(m[0][0].how, "folder");
        assert!(m[1].is_empty(), "two pictures in the folder: no way to tell which");
        assert_eq!(m[2].iter().map(|x| x.item_idx).collect::<Vec<_>>(), vec![4, 5]);
        assert!(!portrait_ok("folder") && portrait_ok("name") && portrait_ok("explicit"));
    }
}
