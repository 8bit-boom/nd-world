//! (LM-21) The agent's read-only `look`: the vision model describes an entity's picture or a map of this world. The file is found from the id alone (an
//! entity of this world, or a map listed for it), never from a path or an address the model wrote. A map's picture is the drawing only, without its layers;
//! all the same, what comes back is GM working material and goes nowhere but the GM's job.

use super::*;
use std::path::PathBuf;

use super::media;

/// A picture this large is not read at all (it is scaled before it is sent)
const MAX_FILE_BYTES: u64 = 40 * 1024 * 1024;
const LISTED: usize = 40;

/// What a look came back with
#[derive(Default)]
pub(super) struct Looked {
    pub text: String,
    pub summary: String,
    /// a picture was sent to the model (it costs one of the run's looks)
    pub used: bool,
    /// the entity looked at: (citation label, citation)
    pub cite: Option<(String, Value)>,
}

fn told(text: impl Into<String>, summary: impl Into<String>) -> Looked {
    Looked { text: text.into(), summary: summary.into(), ..Default::default() }
}

/// The maps of this world with a picture: (id, name, url)
fn maps_of(cfg: &Config, db: &Connection, wid: i64) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = crate::maps::world_maps(db, cfg, wid).unwrap_or_default().into_iter()
        .filter_map(|(slug, data)| {
            let url = crate::maps::map_image(cfg, &slug).flatten()?;
            let name = data.get("name").and_then(Value::as_str).unwrap_or(&slug).to_string();
            Some((slug, name, url))
        }).collect();
    if let Ok(mut st) = db.prepare("SELECT slug, name, image_url FROM schematics WHERE world_id=?1 AND COALESCE(image_url,'')<>'' ORDER BY name, id") {
        if let Ok(rows) = st.query_map(params![wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))) {
            for row in rows.flatten() {
                if !out.iter().any(|m| m.0 == row.0) {
                    out.push(row);
                }
            }
        }
    }
    out
}

/// The file of a map's url: a bundled one under static/, an uploaded one under uploads/
fn map_file(cfg: &Config, db: &Connection, url: &str) -> Option<PathBuf> {
    match url.strip_prefix("/static/") {
        Some(rest) => {
            let root = cfg.static_dir.canonicalize().ok()?;
            let path = cfg.static_dir.join(rest).canonicalize().ok()?;
            (path.starts_with(&root) && path.is_file()).then_some(path)
        }
        None => media::disk(&media::uploads_of(db), url),
    }
}

/// What a call asks to look at
struct Target {
    path: PathBuf,
    url: String,
    /// "map" or "entity"
    map: bool,
    title: String,
    cite: Option<(String, Value)>,
}

fn find(cfg: &Config, db: &Connection, wid: i64, args: &Value) -> Result<Target, Looked> {
    let id = args.get("entity_id").and_then(Value::as_i64).unwrap_or(0);
    let wanted = args.get("map").and_then(Value::as_str).unwrap_or("").trim();
    if id > 0 {
        let Ok((name, summary)) = db.query_row("SELECT name, COALESCE(summary,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) else {
            return Err(told(format!("There is no entity #{id} in this world."), format!("No entity #{id}")));
        };
        // the portrait first, then the entry's other pictures
        let mut pictures: Vec<media::Medium> = media::entity_media(db, wid, id).into_iter().map(|(m, _)| m).filter(|m| m.kind == "image").collect();
        pictures.sort_by_key(|m| m.place != "Portrait");
        let uploads = media::uploads_of(db);
        let Some((path, url)) = pictures.iter().find_map(|m| media::disk(&uploads, &m.url).filter(|_| media::image_mime(&m.url).is_some()).map(|p| (p, m.url.clone()))) else {
            return Err(told(format!("Entity #{id} “{name}” has no picture file."), format!("#{id} has no picture")));
        };
        let cite = Some((format!("E{id}"), json!({"id": format!("E{id}"), "entity_id": id, "title": name, "excerpt": clean(&summary, 300)})));
        return Ok(Target { path, url, map: false, title: format!("the picture of entity #{id} “{name}” [E{id}]"), cite });
    }
    let maps = maps_of(cfg, db, wid);
    if let Some((slug, name, url)) = maps.iter().find(|m| m.0 == wanted) {
        let Some(path) = map_file(cfg, db, url) else {
            return Err(told(format!("The picture of the map “{name}” is missing."), format!("Map {slug}: no file")));
        };
        return Ok(Target { path, url: url.clone(), map: true, title: format!("the map “{name}” (id {slug})"), cite: None });
    }
    let list: Vec<String> = maps.iter().take(LISTED).map(|(slug, name, _)| format!("{slug} = {}", clean(name, 60))).collect();
    let what = if wanted.is_empty() { "Give {entity_id} or {map}.".to_string() } else { format!("There is no map with the id “{}” in this world.", clean(wanted, 60)) };
    let maps = if list.is_empty() { "This world has no map with a picture.".to_string() } else { format!("The maps of this world (id = name): {}", list.join("; ")) };
    Err(told(format!("{what} {maps}"), "Listed the maps"))
}

/// Run one `look`. `allowed`: the run has looks left (`limit` of them in all).
pub(super) async fn run(cfg: &Config, backend: &crate::ai::Backend, model: &str, wid: i64, args: &Value, allowed: bool, limit: i64) -> Looked {
    let question = clean(args.get("question").and_then(Value::as_str).unwrap_or(""), 500);
    let (target, stored) = {
        let Some(db) = writes::open(cfg) else { return told("The database is busy.", "Database busy") };
        let target = match find(cfg, &db, wid, args) {
            Ok(t) => t,
            Err(said) => return said,
        };
        // a description already made for this very file (the media reading of an entity's pictures)
        let fresh = media::stat(&target.path).and_then(|(size, mtime)| db.query_row(
            "SELECT text FROM ai_media_reads WHERE world_id=?1 AND url=?2 AND kind='image' AND size=?3 AND mtime=?4", params![wid, target.url, size, mtime], |r| r.get::<_, String>(0)).ok());
        (target, fresh.filter(|t| !t.trim().is_empty()))
    };
    let Target { path, url, map, title, cite } = target;
    let answer = |text: String, summary: String, used: bool| Looked { text, summary, used, cite: cite.clone() };
    let with_stored = |why: &str| match &stored {
        Some(t) => format!("{why} A stored description of {title}: {t}"),
        None => format!("{why} No description of {title} is stored; do not guess what is in it."),
    };
    if question.is_empty() {
        if let Some(t) = &stored {
            return answer(format!("A stored description of {title}: {t}"), "Read the stored description".into(), false);
        }
    }
    let blind = super::model_facts(model).and_then(|f| f.is_vision) == Some(false) || media::vision_capable(backend).await == Some(false);
    if blind {
        return answer(with_stored("The loaded model was loaded without pictures, so nothing was sent. Say so in your answer."), "The model cannot read pictures".into(), false);
    }
    if !allowed {
        return answer(with_stored(&format!("All {limit} looks of this run are used.")), "No looks left".into(), false);
    }
    if std::fs::metadata(&path).map_or(true, |m| m.len() > MAX_FILE_BYTES) {
        return answer(with_stored("The picture is too large to read."), "Picture too large".into(), false);
    }
    let kind = if map { "a map" } else { "a picture" };
    let mut ask = format!("Describe this picture. It is {kind} of the campaign: {title}.");
    if map {
        ask.push_str(" Write out its labels and say where the places are relative to each other.");
    }
    if !question.is_empty() {
        ask.push_str(&format!(" Answer this too: {question}"));
    }
    let room = if map { media::MAP_TOKENS } else { media::PICTURE_TOKENS };
    match media::describe_image(backend, model, &path, crate::imaging::model_side(&url), room, &ask).await {
        Ok(t) if !t.is_empty() => answer(format!("What the vision model sees in {title}:\n{t}"), format!("Looked at {title}"), true),
        Ok(_) => answer(with_stored("The model returned no text."), "No description".into(), true),
        Err(e) => answer(with_stored(&format!("The picture could not be read: {}.", clean(&e, 200))), "The picture could not be read".into(), true),
    }
}
