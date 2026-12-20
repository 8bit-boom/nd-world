//! nd-world's own exports read back without a model (docs/IMPORT_PLAN.md IM-13): the world JSON (`{world, entities}`), a bare list of entities (the
//! per-kind export), one entity object, and the bundle's `manifest.json`. Every entry goes through the review like any other; nothing is overwritten.
//! A picture embedded as a data URI is handed back as bytes so the importer can attach it like any picture of the archive.

use super::structured_md::{resolve_media, sha_hex, Ctx};
use crate::doc_import::proposal::{MediaRef, Proposal, Relation, Source};
use base64::Engine;
use serde_json::{json, Map, Value};

/// A picture an exported entity carried inside the JSON.
pub struct Picture {
    /// index into `Read::proposals`
    pub proposal: usize,
    pub ext: String,
    pub bytes: Vec<u8>,
}

pub struct Read {
    pub proposals: Vec<Proposal>,
    pub pictures: Vec<Picture>,
    /// what the file says about itself (the bundle manifest, or a note that this is a world JSON export)
    pub manifest: Option<Value>,
    pub skipped: usize,
}

/// Most relations one entry of an export brings.
pub const MAX_RELATIONS: usize = 60;

/// Most bytes of one embedded picture.
pub const MAX_PICTURE: usize = 20 * 1024 * 1024;

fn s(o: &Map<String, Value>, k: &str) -> String {
    o.get(k).map(|v| match v {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }).unwrap_or_default()
}

fn list(o: &Map<String, Value>, k: &str) -> Vec<String> {
    match o.get(k) {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        Some(Value::String(t)) => t.split([',', ';']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        _ => vec![],
    }
}

/// `data:image/png;base64,...` into (extension, bytes) when it really is a picture.
pub fn data_uri_picture(uri: &str) -> Option<(String, Vec<u8>)> {
    let rest = uri.strip_prefix("data:")?;
    let (head, data) = rest.split_once(',')?;
    if !head.contains("base64") || data.len() > MAX_PICTURE * 4 / 3 + 16 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
    if bytes.len() > MAX_PICTURE {
        return None;
    }
    let ext = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Png => "png",
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::Gif => "gif",
        image::ImageFormat::WebP => "webp",
        image::ImageFormat::Bmp => "bmp",
        _ => return None,
    };
    Some((ext.to_string(), bytes))
}

fn entity(o: &Map<String, Value>, path: &str, item_idx: i64, n: usize, ctx: &Ctx) -> Option<(Proposal, Option<Picture>)> {
    let name = s(o, "name");
    if name.is_empty() {
        return None;
    }
    let kind = {
        let k = s(o, "kind");
        if ctx.kinds.iter().any(|x| x.0 == k) { k } else { ctx.default_kind.to_string() }
    };
    let mut fields = Map::new();
    if let Some(Value::Object(cf)) = o.get("custom_fields_json").or_else(|| o.get("custom_fields")) {
        for (k, v) in cf {
            if !v.is_null() {
                fields.insert(k.clone(), v.clone());
            }
        }
    }
    let relations: Vec<Relation> = o
        .get("relations")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|r| Some(Relation { to: r.get("to").or_else(|| r.get("target_name"))?.as_str()?.trim().to_string(), kind: r.get("type").or_else(|| r.get("relation")).and_then(Value::as_str).unwrap_or("").trim().to_string() })).filter(|r| !r.to.is_empty()).take(MAX_RELATIONS).collect())
        .unwrap_or_default();
    // the pictures and clips an export bundle carries as files of the archive (`file` is a path from the archive's root); the portrait comes first
    let mut media: Vec<MediaRef> = Vec::new();
    for key in ["pictures", "clips"] {
        for item in o.get(key).and_then(Value::as_array).into_iter().flatten() {
            if let Some(i) = item.get("file").and_then(Value::as_str).and_then(|f| resolve_media("", f, ctx.media)) {
                if !media.iter().any(|m| m.item_idx == i) {
                    media.push(MediaRef { item_idx: i, how: "explicit".into() });
                }
            }
        }
    }
    // the notes an export carried (text ones; they come back GM-only)
    let notes: Vec<String> = o
        .get("notes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|n| n.get("content_is_html").and_then(Value::as_bool) != Some(true))
                .filter_map(|n| n.get("content").and_then(Value::as_str).or_else(|| n.as_str()))
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default();
    // an id the export gave it (a bundle's `nd_id`), else one made from what identifies it (name and kind), so a second import finds it again
    let external_id = Some(s(o, "nd_id")).filter(|x| !x.is_empty()).or_else(|| Some(s(o, "external_id")).filter(|x| !x.is_empty())).unwrap_or_else(|| format!("nd-json:{}", &sha_hex(format!("{}\u{1f}{}", name.to_lowercase(), kind).as_bytes())[..16]));
    let visible = o.get("visible_to_players").map(|v| v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1))).unwrap_or(false);
    let norm = serde_json::to_string(&json!([name, kind, s(o, "subtype"), s(o, "folder"), list(o, "tags"), list(o, "aliases"), s(o, "summary"), s(o, "body"), fields, notes, relations])).unwrap_or_default();
    let picture = o.get("image_data").and_then(Value::as_str).and_then(data_uri_picture);
    let p = Proposal {
        name: name.chars().take(120).collect(),
        kind,
        subtype: s(o, "subtype"),
        aliases: list(o, "aliases").into_iter().take(8).collect(),
        summary: s(o, "summary").chars().take(500).collect(),
        body: s(o, "body"),
        tags: list(o, "tags").into_iter().map(|t| t.to_lowercase()).take(12).collect(),
        relations,
        confidence: "high".into(),
        folder: s(o, "folder"),
        source: Some(Source { item_idx, path: path.to_string(), line: n as u32 }),
        external_id,
        fields,
        // only set when the export says so; Apply honours it only when the GM ticked "keep the visibility saved in the export"
        visibility: if visible { "players".into() } else { String::new() },
        content_sha256: sha_hex(norm.as_bytes()),
        media,
        notes,
        template: Some(s(o, "template_slug")).filter(|x| !x.is_empty()).unwrap_or_else(|| s(o, "template")),
        ..Default::default()
    };
    Some((p, picture.map(|(ext, bytes)| Picture { proposal: 0, ext, bytes })))
}

/// One exported JSON file. `Ok(None)` for a manifest (it holds no entries).
pub fn read(path: &str, item_idx: i64, bytes: &[u8], ctx: &Ctx) -> Result<Read, String> {
    let text = super::structured_table::decode(bytes);
    let v: Value = serde_json::from_str(&text).map_err(|_| "This JSON file could not be read".to_string())?;
    let mut out = Read { proposals: vec![], pictures: vec![], manifest: None, skipped: 0 };
    let mut list_of: Vec<Value> = Vec::new();
    match &v {
        Value::Array(a) => list_of = a.clone(),
        Value::Object(o) if o.get("app").and_then(Value::as_str) == Some("nd-world") && o.get("format").and_then(Value::as_str) == Some("nd-export") => {
            out.manifest = Some(v.clone());
            return Ok(out);
        }
        Value::Object(o) if o.get("entities").is_some_and(Value::is_array) => {
            list_of = o["entities"].as_array().cloned().unwrap_or_default();
            out.manifest = Some(json!({"format": "world-json", "world": o.get("world").cloned().unwrap_or(Value::Null), "audience": "gm"}));
        }
        Value::Object(_) => list_of = vec![v.clone()],
        _ => return Err("This JSON file is not an nd-world export".into()),
    }
    for (n, e) in list_of.iter().enumerate() {
        match e.as_object().and_then(|o| entity(o, path, item_idx, n + 1, ctx)) {
            Some((p, pic)) => {
                if let Some(mut pic) = pic {
                    pic.proposal = out.proposals.len();
                    out.pictures.push(pic);
                }
                out.proposals.push(p);
            }
            None => out.skipped += 1,
        }
        if out.proposals.len() >= super::structured_table::MAX_ROWS {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds() -> Vec<(String, String)> {
        [("character", "Characters"), ("note", "Notes")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRxxxxxxxxxxxxxxxx";

    #[test]
    fn a_world_export_is_read_with_fields_pictures_and_a_stable_id() {
        let k = kinds();
        let ctx = Ctx { kinds: &k, default_kind: "note", media: &[] };
        let uri = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(PNG));
        let j = json!({"world": {"name": "Gull", "slug": "gull"}, "entities": [
            {"kind": "character", "name": "Mira", "tags": "crew, ship", "folder": "Cast", "summary": "s", "body": "b", "visible_to_players": true, "image_data": uri, "template_slug": "npc", "custom_fields_json": {"hp": 5, "traits": ["brave"]}},
            {"kind": "weird", "name": "Odd"}, {"body": "no name"}]});
        let r = read("w.json", 3, j.to_string().as_bytes(), &ctx).unwrap();
        assert_eq!((r.proposals.len(), r.skipped, r.pictures.len()), (2, 1, 1));
        let m = &r.proposals[0];
        assert_eq!((m.kind.as_str(), m.folder.as_str(), m.template.as_str(), m.visibility.as_str()), ("character", "Cast", "npc", "players"));
        assert_eq!(m.tags, vec!["crew", "ship"]);
        assert_eq!(m.fields["traits"], json!(["brave"]));
        assert!(m.external_id.starts_with("nd-json:") && m.external_id.len() == 8 + 16);
        assert_eq!(r.proposals[1].kind, "note", "an unknown kind falls back to the default");
        assert_eq!(r.pictures[0].proposal, 0);
        assert_eq!(r.pictures[0].ext, "png");
        assert_eq!(r.manifest.as_ref().unwrap()["format"], "world-json");
        // the same data gives the same id and hash
        let again = read("w.json", 3, j.to_string().as_bytes(), &ctx).unwrap();
        assert_eq!((again.proposals[0].external_id.clone(), again.proposals[0].content_sha256.clone()), (m.external_id.clone(), m.content_sha256.clone()));
    }

    #[test]
    fn lists_single_entities_and_manifests() {
        let k = kinds();
        let ctx = Ctx { kinds: &k, default_kind: "note", media: &[] };
        assert_eq!(read("a.json", 0, br#"[{"name":"A","kind":"character","nd_id":"x:1"}]"#, &ctx).unwrap().proposals[0].external_id, "x:1");
        assert_eq!(read("a.json", 0, br#"{"name":"A","kind":"note"}"#, &ctx).unwrap().proposals.len(), 1);
        let m = read("manifest.json", 0, br#"{"app":"nd-world","format":"nd-export","audience":"players","world":{"name":"W"}}"#, &ctx).unwrap();
        assert!(m.proposals.is_empty() && m.manifest.unwrap()["audience"] == "players");
        assert!(read("a.json", 0, b"12", &ctx).is_err());
        assert!(data_uri_picture("data:image/png;base64,AAAA").is_none(), "not a picture");
        assert!(data_uri_picture("data:text/plain,hi").is_none());
    }
}
