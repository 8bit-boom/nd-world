//! the prop library (app/routers/map_props.py)
use super::*;

// ── the prop library (app/routers/map_props.py) ──

/// `_cells(value, fallback)`: a footprint in squares — finite, clamped to 0.25..=40, quarter-square steps
pub(super) fn prop_cells(b: &Map<String, Value>, k: &str, fallback: f64) -> Option<f64> {
    let v = match b.get(k) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => return Some(fallback),
        Some(Value::Number(n)) => n.as_f64()?,
        Some(Value::String(t)) if t.is_empty() => return Some(fallback),
        Some(v) => match py_float(Some(v)) {
            Err(_) => return Some(fallback),
            Ok(None) => return Some(fallback),
            Ok(Some(f)) => f,
        },
    };
    if !v.is_finite() {
        return Some(fallback);
    }
    Some((v * 4.0).round_ties_even() / 4.0).map(|v| v.clamp(0.25, 40.0))
}

/// `_clean_name`: str(value or ""), whitespace-collapsed, capped at 128, "Object" when nothing is left
pub(super) fn prop_clean_name(v: Option<&Value>, fallback: &str) -> String {
    let raw = match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(v) => py_str_val(v).or_else(|| match v {
            Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(v)),
            _ => None,
        }).unwrap_or_default(),
    };
    let joined = nd_render::text::py_split_join(&raw);
    let cut: String = joined.chars().take(128).collect();
    if cut.is_empty() { fallback.to_string() } else { cut }
}

/// `POST /maps/schematic/import-uvtt` (app/main.py `schematic_import_uvtt`): a new schematic from a Universal VTT file - the picture as its background, the grid set
/// to the file's squares, walls / outlines / doors as wall data, lights and the ambient brightness as lights and darkness. -> {slug, url, warnings, stats}
pub(super) struct PlayableCopy {
    pub(super) id: i64,
    pub(super) slug: String,
    pub(super) image: String,
    pub(super) width: i64,
    pub(super) height: i64,
    pub(super) grid: String,
    pub(super) expected_image: String,
    pub(super) grid_type: String,
    pub(super) is_html: i64,
    pub(super) walls: String,
    pub(super) lights: String,
    pub(super) baseline_walls: Option<String>,
    pub(super) baseline_lights: Option<String>,
}

pub(super) fn import_uvtt(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let up = c.upload.as_ref()?;
    if up.form.0.iter().any(|(k, _)| !matches!(k.as_str(), "name" | "project" | "floor" | "mode" | "revision" | "elements")) || up.form.0.len() > 6 || up.files.len() != 1 || up.files[0].name != "file" || up.files[0].filename.is_empty() {
        return None;
    }
    let name_field = up.form.get("name").unwrap_or("").to_string();
    let filename = up.files[0].filename.clone();
    let project = up.form.get("project").unwrap_or("").to_string();
    let floor = up.form.get("floor").unwrap_or("").to_string();
    let mode = up.form.get("mode").unwrap_or("").to_string();
    let source_rev = up.form.get("revision").and_then(|v| v.parse::<i64>().ok()).filter(|v| *v >= 0);
    let Some(wid) = c.world_id() else { return Some(bad400("No world selected")) };
    if !c.can_edit_section("maps")? {
        return Some(crate::idpages::refusal(403));
    }
    let linked = !project.is_empty() || !floor.is_empty() || !mode.is_empty();
    if linked {
        if !c.p.is_gm {
            return Some(crate::idpages::refusal(403));
        }
        let valid_id = |id: &str| !id.is_empty() && id.len() <= 64
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !project.starts_with("doc_") || !valid_id(&project) || !valid_id(&floor)
            || !matches!(mode.as_str(), "create" | "ensure" | "refresh" | "geometry")
        {
            return Some(bad400("Invalid Map Maker project or floor"));
        }
        let manifest = std::fs::read(crate::cartographer::base(c.cfg).join("data").join(&project).join("manifest.json")).ok();
        if manifest.as_deref().and_then(|b| serde_json::from_slice::<Value>(b).ok())
            .and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_owned)).as_deref() != Some(&project)
        {
            return Some(bad400("Map Maker project not found"));
        }
    }
    let raw = { let up = c.upload.as_ref()?; up.read_part(&up.files[0], 80 * 1024 * 1024 + 1)? };
    let prep = match uvtt_prepare(&raw) {
        Ok(Some(p)) => p,
        Ok(None) => return None,
        Err(msg) => return Some(bad400(&msg)),
    };
    let UvttPrepared { parsed, webp, walls, wwarn, lwarn, walls_json, lights_json } = prep;
    if linked {
        let resolution: Value = match serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v.get("resolution").cloned()) {
            Some(r) => r,
            None => return Some(bad400("Invalid Map Maker export")),
        };
        if !crate::cartographer::compatible_playable_export(&resolution, parsed.width, parsed.height, parsed.cell) {
            return Some(bad400("Map Maker export has an incompatible origin or grid"));
        }
        let existing: Option<PlayableCopy> = {
            use rusqlite::OptionalExtension;
            c.db.query_row(
                "SELECT s.id, s.slug, COALESCE(s.image_url, ''), s.canvas_width, s.canvas_height, s.grid_config_json,
                        p.image_url, s.grid_type, COALESCE(s.is_html, 0), COALESCE(s.walls_json, '[]'),
                        COALESCE(s.lights_json, '[]'), p.walls_json, p.lights_json
                 FROM cartographer_playable p JOIN schematics s ON s.id = p.schematic_id
                 WHERE p.world_id = ?1 AND s.world_id = ?1 AND p.project_id = ?2 AND p.floor_id = ?3",
                rusqlite::params![wid, project, floor],
                |r| Ok(PlayableCopy {
                    id:r.get(0)?, slug:r.get(1)?, image:r.get(2)?, width:r.get(3)?, height:r.get(4)?,
                    grid:r.get(5)?, expected_image:r.get(6)?, grid_type:r.get(7)?, is_html:r.get(8)?,
                    walls:r.get(9)?, lights:r.get(10)?, baseline_walls:r.get(11)?, baseline_lights:r.get(12)?,
                })
            ).optional().ok()?
        };
        if mode == "create" {
            if let Some(PlayableCopy { slug, .. }) = &existing {
                return json_response(&json!({"slug":slug, "url":format!("/maps/schematic/{slug}"), "warnings":[], "existing":true}));
            }
        }
        if matches!(mode.as_str(), "refresh" | "geometry") || (mode == "ensure" && existing.is_some()) {
            let Some(copy) = existing else {
                return Some(bad400("This floor has no playable copy."));
            };
            let grid: Value = match serde_json::from_str(&copy.grid) {
                Ok(grid) => grid,
                Err(_) => return Some(bad400("The playable map's grid is invalid; its artwork cannot be safely refreshed.")),
            };
            if !crate::cartographer::compatible_playable_map(&copy.image, &copy.expected_image, (copy.width, copy.height),
                (parsed.width, parsed.height), &copy.grid_type, copy.is_html, &grid) {
                return Some(bad400("The playable map's background, dimensions or grid changed; its artwork cannot be safely refreshed."));
            }
            if matches!(mode.as_str(), "ensure" | "geometry") {
                let filename = copy.image.strip_prefix("/uploads/schematics/").filter(|name| {
                    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                });
                let Some(filename) = filename else { return Some(bad400("The playable map's background cannot be checked.")) };
                let path = uploads_root(c)?.join("schematics").join(filename);
                let same = std::fs::metadata(&path).ok().filter(|m| m.len() == webp.len() as u64)
                    .and_then(|_| std::fs::read(path).ok()).map_or(false, |bytes| bytes == webp);
                if !same {
                    return Some(bad400("The playable floor has different artwork. Refresh its artwork first."));
                }
                if mode == "ensure" {
                    if let Some(rev) = source_rev {
                        c.db.execute("UPDATE cartographer_playable SET source_rev = ?1 WHERE schematic_id = ?2",
                            rusqlite::params![rev, copy.id]).ok()?;
                    }
                    return json_response(&json!({"slug":copy.slug, "url":format!("/maps/schematic/{}",copy.slug), "warnings":[], "existing":true,
                        "width":copy.width, "height":copy.height, "image_url":copy.image}));
                }
                let same_json = |a: Option<&str>, b: &str| {
                    a.and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .zip(serde_json::from_str::<Value>(b).ok()).map_or(false, |(x, y)| x == y)
                };
                if !same_json(copy.baseline_walls.as_deref(), &copy.walls)
                    || !same_json(copy.baseline_lights.as_deref(), &copy.lights) {
                    return Some(bad400("The playable floor's walls or lights changed since import. Update them manually; no geometry was replaced."));
                }
                c.db.execute("UPDATE schematics SET walls_json = ?1, lights_json = ?2 WHERE id = ?3 AND world_id = ?4",
                    rusqlite::params![walls_json, lights_json, copy.id, wid]).ok()?;
                c.db.execute("UPDATE cartographer_playable SET walls_json = ?1, lights_json = ?2 WHERE schematic_id = ?3",
                    rusqlite::params![walls_json, lights_json, copy.id]).ok()?;
                if let Some(rev) = source_rev {
                    c.db.execute("UPDATE cartographer_playable SET source_rev = ?1 WHERE schematic_id = ?2",
                        rusqlite::params![rev, copy.id]).ok()?;
                }
                orm::bump_scene(&c.db, copy.id, wid)?;
                let mut warnings = parsed.warnings.clone();
                warnings.extend(wwarn);
                warnings.extend(lwarn);
                return json_response(&json!({"slug":copy.slug, "url":format!("/maps/schematic/{}",copy.slug), "warnings":warnings, "geometry_refreshed":true}));
            }
            let dir = uploads_root(c)?.join("schematics");
            std::fs::create_dir_all(&dir).ok()?;
            let filename = format!("cartographer-{:016x}.webp", rand::random::<u64>());
            let dest = dir.join(&filename);
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&dest).ok()?;
            c.created.push(dest);
            file.write_all(&webp).ok()?;
            let image_url = format!("/uploads/schematics/{filename}");
            c.db.execute("UPDATE schematics SET image_url = ?1 WHERE id = ?2 AND world_id = ?3",
                rusqlite::params![image_url, copy.id, wid]).ok()?;
            c.db.execute("UPDATE cartographer_playable SET image_url = ?1 WHERE schematic_id = ?2",
                rusqlite::params![image_url, copy.id]).ok()?;
            if let Some(rev) = source_rev {
                c.db.execute("UPDATE cartographer_playable SET source_rev = ?1 WHERE schematic_id = ?2",
                    rusqlite::params![rev, copy.id]).ok()?;
            }
            orm::bump_scene(&c.db, copy.id, wid)?;
            return json_response(&json!({"slug":copy.slug, "url":format!("/maps/schematic/{}",copy.slug), "warnings":parsed.warnings, "refreshed":true}));
        }
    }
    let elements_raw = up.form.get("elements").unwrap_or("").to_string();
    let rich_elements: Vec<Value> = if elements_raw.is_empty() { Vec::new() } else {
        serde_json::from_str::<Value>(&elements_raw).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default()
    }
        .into_iter()
        .filter_map(|item| {
            let o = item.as_object()?;
            let x = o.get("x").and_then(|v| v.as_f64()).filter(|n| n.is_finite())?;
            let y = o.get("y").and_then(|v| v.as_f64()).filter(|n| n.is_finite())?;
            let source = o.get("source").and_then(|v| v.as_str()).unwrap_or("manual");
            if !matches!(source, "pc" | "entity" | "item" | "merchant" | "manual") { return None; }
            let name = o.get("name").and_then(|v| v.as_str()).unwrap_or("Token");
            let name: String = nd_render::text::py_split_join(name).chars().take(120).collect();
            let id = o.get("id").and_then(|v| v.as_str()).unwrap_or("")
                .chars().filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')).take(40).collect::<String>();
            let id = if id.is_empty() { format!("{:08x}", rand::random::<u32>()) } else { id };
            let mut token = Map::new();
            token.insert("id".into(), json!(id));
            token.insert("type".into(), json!("token"));
            token.insert("x".into(), json!(x.max(0.0).min(parsed.width as f64)));
            token.insert("y".into(), json!(y.max(0.0).min(parsed.height as f64)));
            token.insert("r".into(), json!(if source == "item" { 16 } else { 20 }));
            token.insert("layer".into(), json!("Tracks"));
            token.insert("source".into(), json!(source));
            token.insert("name".into(), json!(if name.is_empty() { "Token".to_string() } else { name }));
            token.insert("color".into(), json!(match source { "pc" => "#4488ff", "entity" => "#e63946", "item" => "#f4a261", "merchant" => "#22aa66", _ => "#888888" }));
            token.insert("visible_to_players".into(), json!(o.get("visible").and_then(|v| v.as_bool()).unwrap_or(source != "manual")));
            if let Some(pc_id) = o.get("pc_id").and_then(|v| v.as_i64()).filter(|v| *v > 0) { token.insert("pc_id".into(), json!(pc_id)); }
            if let Some(entity_id) = o.get("entity_id").and_then(|v| v.as_i64()).filter(|v| *v > 0) { token.insert("entity_id".into(), json!(entity_id)); }
            if source == "item" {
                let qty = o.get("qty").and_then(|v| v.as_i64()).unwrap_or(1).clamp(1, 999);
                token.insert("qty".into(), json!(qty));
                token.insert("quantity".into(), json!(qty));
            }
            if source == "merchant" {
                let inventory = o.get("inventory").and_then(|v| v.as_array()).cloned().unwrap_or_default()
                    .into_iter().filter_map(|row| {
                        let r = row.as_object()?;
                        let name = r.get("name").and_then(|v| v.as_str())?.trim();
                        if name.is_empty() { return None; }
                        let mut stock = Map::new();
                        stock.insert("id".into(), json!(r.get("id").and_then(|v| v.as_str()).unwrap_or("").chars().take(40).collect::<String>()));
                        stock.insert("name".into(), json!(name));
                        stock.insert("entity_id".into(), r.get("entity_id").cloned().unwrap_or(Value::Null));
                        stock.insert("price".into(), r.get("price").cloned().unwrap_or(json!(0)));
                        stock.insert("currency_abbr".into(), r.get("currency_abbr").cloned().unwrap_or(json!("CR")));
                        let qty = r.get("qty").and_then(|v| v.as_i64()).unwrap_or(-1);
                        stock.insert("qty".into(), json!(qty));
                        Some(Value::Object(stock))
                    }).take(100).collect::<Vec<_>>();
                token.insert("inventory".into(), json!(inventory));
                token.insert("locked".into(), json!(false));
            }
            Some(Value::Object(token))
        })
        .collect();
    let (schematic_id, unique) = uvtt_insert_schematic(&c.db, &uploads_root(c)?, wid, &parsed, &webp, &walls_json, &lights_json, &name_field, &filename, &rich_elements, &mut c.created)?;
    if linked {
        c.db.execute("INSERT INTO cartographer_playable(project_id, floor_id, world_id, schematic_id, image_url, walls_json, lights_json, source_rev) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![project, floor, wid, schematic_id, format!("/uploads/schematics/{unique}.webp"), walls_json, lights_json, source_rev.unwrap_or(0)]).ok()?;
    }
    orm::touch(&c.db, wid)?;
    let mut warnings: Vec<String> = parsed.warnings.clone();
    warnings.extend(wwarn);
    warnings.extend(lwarn);
    let mut stats = parsed.stats.clone();
    stats.insert("wall_lines".into(), json!(walls.len()));
    let mut result = json!({"slug": unique, "url": format!("/maps/schematic/{unique}"), "warnings": warnings, "stats": stats});
    if mode == "ensure" {
        result["width"] = json!(parsed.width);
        result["height"] = json!(parsed.height);
        result["image_url"] = json!(format!("/uploads/schematics/{unique}.webp"));
    }
    json_response(&result)
}

/// A Universal VTT file read and cleaned, ready to become a schematic (shared by the `import-uvtt` route and the archive importer).
pub(crate) struct UvttPrepared {
    pub(crate) parsed: crate::uvtt::Parsed,
    pub(crate) webp: Vec<u8>,
    pub(crate) walls: Vec<Value>,
    pub(crate) wwarn: Vec<String>,
    pub(crate) lwarn: Vec<String>,
    pub(crate) walls_json: String,
    pub(crate) lights_json: String,
}

/// Parse the file and clean its walls and lights. `Err` is a message for the GM; `Ok(None)` is what the route leaves to Python.
pub(crate) fn uvtt_prepare(raw: &[u8]) -> Result<Option<UvttPrepared>, String> {
    let Some(parsed) = crate::uvtt::parse_uvtt(raw)? else { return Ok(None) };
    let had_alpha = parsed.image.color().has_alpha();
    let Some(webp) = crate::uvtt::encode_webp(&parsed.image, had_alpha) else { return Err("The picture in that file could not be converted".into()) };
    let mut dims = Map::new();
    dims.insert("canvas_width".into(), json!(parsed.width));
    dims.insert("canvas_height".into(), json!(parsed.height));
    let Some((walls, wwarn)) = clean_walls(&parsed.walls, &dims) else { return Err("The walls in that file could not be read".into()) };
    let Some((lights, lwarn)) = clean_lights(&parsed.lights, &dims) else { return Err("The lights in that file could not be read".into()) };
    let walls_json = nd_render::py_dumps(&Value::Array(walls.clone()));
    let lights_json = nd_render::py_dumps(&Value::Array(lights));
    Ok(Some(UvttPrepared { parsed, webp, walls, wwarn, lwarn, walls_json, lights_json }))
}

/// Write the picture and add the `schematics` row (a new schematic is the GM's until they show it to players). Returns (id, slug). Every file written is
/// pushed to `created` so a failed request can remove it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn uvtt_insert_schematic(db: &Connection, uploads: &std::path::Path, wid: i64, parsed: &crate::uvtt::Parsed, webp: &[u8], walls_json: &str, lights_json: &str,
    name_field: &str, filename: &str, rich_elements: &[Value], created: &mut Vec<std::path::PathBuf>) -> Option<(i64, String)> {
    // title: the name, else the file's stem with _ and - as spaces; white space folded, 120 characters at most
    let base_title = if !name_field.is_empty() { name_field.to_string() } else { let (stem, _) = py_path_parts(filename)?; stem.replace('_', " ").replace('-', " ") };
    let title: String = nd_render::text::py_split_join(&base_title).chars().take(120).collect();
    let title = if title.is_empty() { "Imported map".to_string() } else { title };
    let slug = py_slug(&title, usize::MAX)?;
    let slug = if slug.is_empty() { "imported-map".to_string() } else { slug };
    let mut unique = slug.clone();
    let mut i = 2;
    loop {
        let taken: bool = db.query_row("SELECT 1 FROM schematics WHERE slug = ?1", [&unique], |r| r.get::<_, i64>(0)).map(|_| true).unwrap_or(false);
        if !taken {
            break;
        }
        unique = format!("{slug}-{i}");
        i += 1;
    }
    let dir = uploads.join("schematics");
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{unique}.webp"));
    created.push(dest.clone());
    std::fs::write(&dest, webp).ok()?;
    let mut fog_in = Map::new();
    fog_in.insert("darkness".into(), json!(parsed.darkness));
    let fog = clean_fog(&fog_in)?;
    let grid = json!({"cell_size": parsed.cell, "offset_x": 0, "offset_y": 0, "unit_per_cell": 5, "unit_label": "ft"});
    let schematic_id = orm::insert(db, "schematics", &[
        ("world_id", Sql::Integer(wid)), ("name", s(&title)), ("slug", s(&unique)), ("is_html", Sql::Integer(0)),
        ("canvas_width", Sql::Integer(parsed.width)), ("canvas_height", Sql::Integer(parsed.height)), ("canvas_bg", s("dark")), ("elements_json", s(&nd_render::py_dumps(&Value::Array(rich_elements.to_vec())))),
        ("image_url", s(&format!("/uploads/schematics/{unique}.webp"))), ("grid_type", s("square")), ("grid_config_json", s(&nd_render::py_dumps(&grid))),
        ("walls_json", s(walls_json)), ("lights_json", s(lights_json)),
        ("fog_json", s(&nd_render::py_dumps(&Value::Object(fog)))),
    ])?;
    Some((schematic_id, unique))
}

/// What the archive importer needs of a map it made.
pub(crate) struct ImportedMap {
    pub(crate) id: i64,
    pub(crate) slug: String,
    /// the picture written under uploads/ (for Undo)
    pub(crate) files: Vec<std::path::PathBuf>,
    pub(crate) warnings: Vec<String>,
}

/// A Universal VTT file as a new schematic, without a request: the core of the `import-uvtt` route (no Map Maker link, no tokens). `uploads` is the
/// uploads folder. Err is a plain reason for the batch report.
pub(crate) fn import_uvtt_file(db: &Connection, uploads: &std::path::Path, wid: i64, raw: &[u8], name: &str, filename: &str) -> Result<ImportedMap, String> {
    let prep = uvtt_prepare(raw)?.ok_or_else(|| "That file could not be read as a Universal VTT map".to_string())?;
    let UvttPrepared { parsed, webp, walls: _, wwarn, lwarn, walls_json, lights_json } = prep;
    let mut created: Vec<std::path::PathBuf> = Vec::new();
    let Some((id, slug)) = uvtt_insert_schematic(db, uploads, wid, &parsed, &webp, &walls_json, &lights_json, name, filename, &[], &mut created) else {
        for f in &created {
            let _ = std::fs::remove_file(f);
        }
        return Err("The map could not be saved".into());
    };
    orm::touch(db, wid);
    let mut warnings = parsed.warnings.clone();
    warnings.extend(wwarn);
    warnings.extend(lwarn);
    Ok(ImportedMap { id, slug, files: created, warnings })
}

/// `POST /api/maps/props/upload` (app/routers/map_props.py `props_upload`): several pictures at once, each processed on its own - the answer lists what
/// was added and, for the files that could not be used, why. `cells_w` (optional) is the width in squares for every file of the batch.
pub(super) fn props_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let up = c.upload.as_ref()?;
    // the form: `files` parts (each with a file name) and at most a `cells_w` text field; anything else is Python's
    if up.form.0.iter().any(|(k, _)| k != "cells_w") || up.form.0.len() > 1 || up.files.is_empty() || up.files.iter().any(|f| f.name != "files" || f.filename.is_empty()) {
        return None;
    }
    let cells_w = up.form.get("cells_w").unwrap_or("").to_string();
    let n_files = up.files.len();
    let Some(wid) = c.world_id() else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No world selected")) };
    if c.p.user_id <= 0 || !c.can_edit_section("maps")? {
        return Some(crate::idpages::refusal(403));
    }
    if n_files > 25 {
        return Some(bad400("At most 25 pictures at a time"));
    }
    let have: i64 = c.db.query_row("SELECT COUNT(*) FROM map_props WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    let dir = uploads_root(c)?.join("props");
    std::fs::create_dir_all(&dir).ok()?;
    let (mut added, mut refused) = (vec![], vec![]);
    for i in 0..n_files {
        let (name, len) = { let f = &c.upload.as_ref()?.files[i]; (f.filename.clone(), f.len) };
        if have + added.len() as i64 >= 500 {
            refused.push(json!({"file": name, "reason": "The library is full (500 objects)"}));
            continue;
        }
        let ext = py_suffix_lower(&name)?;
        let raw = { let up = c.upload.as_ref()?; up.read_part(&up.files[i], crate::props::MAX_RAW_BYTES + 1)? };
        let _ = len;
        let out = match crate::props::process_prop(&raw, &ext) {
            Ok(Some(o)) => o,
            Ok(None) => return None,
            Err(reason) => {
                refused.push(json!({"file": name, "reason": reason}));
                continue;
            }
        };
        let stored = unique_upload_filename(&name, out.ext)?;
        let dest = dir.join(&stored);
        c.created.push(dest.clone());
        std::fs::write(&dest, &out.data).ok()?;
        let (mut cw, mut ch) = crate::props::default_cells(out.width, out.height);
        if !cells_w.trim().is_empty() {
            let mut b = Map::new();
            b.insert("cells_w".into(), Value::String(cells_w.clone()));
            let want = prop_cells(&b, "cells_w", cw)?;
            ch = ((want * (out.height / out.width) * 4.0).round_ties_even() / 4.0).max(0.25);
            cw = want;
        }
        let ch = ch.min(40.0);
        let stem = { let (stem, _) = py_path_parts(&name)?; stem };
        let pname = prop_clean_name(Some(&Value::String(stem.replace('_', " ").replace('-', " "))), "Object");
        let (px_w, px_h) = (out.width as i64, out.height as i64);
        let kind = if out.ext == ".svg" { "svg" } else { "raster" };
        let url = format!("/uploads/props/{stored}");
        let id = orm::insert(&c.db, "map_props", &[("world_id", Sql::Integer(wid)), ("name", s(&pname)), ("file_url", s(&url)), ("kind", s(kind)),
            ("px_w", Sql::Integer(px_w)), ("px_h", Sql::Integer(px_h)), ("cells_w", Sql::Real(cw)), ("cells_h", Sql::Real(ch))])?;
        added.push(json!({"id": id, "name": pname, "tags": "", "url": url, "kind": kind, "px_w": px_w, "px_h": px_h, "cells_w": cw, "cells_h": ch}));
    }
    json_response(&json!({"added": added, "refused": refused}))
}

/// `POST /api/maps/props/{prop_id}/update` (app/routers/map_props.py `props_update`): name / tags /
/// cells_w / cells_h from the JSON body, each only when present in it.
pub(super) fn props_update(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let p = row(&c.db, "SELECT * FROM map_props WHERE id = ?1", ids[0])?;
    if p.get("world_id")?.as_i64() != c.world_id() {
        return Some(crate::idpages::refusal(404));
    }
    if !c.can_edit_section("maps")? {
        return Some(crate::idpages::refusal(403));
    }
    let body: Map<String, Value> = if c.body.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(c.body) {
            Ok(Value::Object(o)) => o,
            Ok(_) => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "JSON object required")),
            Err(_) => Map::new(), // parse_json raises -> body = {}
        }
    };
    let mut set: Vec<(&str, Sql)> = vec![];
    if body.contains_key("name") {
        set.push(("name", s(&prop_clean_name(body.get("name"), &p.get("name").and_then(|v| v.as_str()).unwrap_or("Object").to_string()))));
    }
    if body.contains_key("tags") {
        // " ".join(str(v or "").split())[:256]
        let raw = match body.get("tags") {
            Some(v) if py_truthy(Some(v)) => py_str_val(v).or_else(|| match v {
                Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(v)),
                _ => None,
            })?,
            _ => String::new(),
        };
        let joined = nd_render::text::py_split_join(&raw);
        let cut: String = joined.chars().take(256).collect();
        set.push(("tags", s(&cut)));
    }
    for (k, col) in [("cells_w", "cells_w"), ("cells_h", "cells_h")] {
        if body.contains_key(k) {
            let fallback = p.get(col).and_then(|v| v.as_f64()).unwrap_or(1.0);
            let v = prop_cells(&body, k, fallback)?;
            set.push((col, Sql::Real(v)));
        }
    }
    orm::update(&c.db, "map_props", ids[0], &set)?;
    let p = row(&c.db, "SELECT * FROM map_props WHERE id = ?1", ids[0])?;
    json_response(&json!({
        "id": p.get("id").cloned().unwrap_or(Value::Null),
        "name": p.get("name").cloned().unwrap_or(Value::Null),
        "tags": p.get("tags").cloned().unwrap_or(json!("")),
        "url": p.get("file_url").cloned().unwrap_or(Value::Null),
        "kind": p.get("kind").cloned().unwrap_or(Value::Null),
        "px_w": p.get("px_w").cloned().unwrap_or(Value::Null),
        "px_h": p.get("px_h").cloned().unwrap_or(Value::Null),
        "cells_w": p.get("cells_w").cloned().unwrap_or(Value::Null),
        "cells_h": p.get("cells_h").cloned().unwrap_or(Value::Null),
    }))
}

/// `POST /api/maps/props/{prop_id}/delete`: the row goes, the file only when no map and no other
/// library entry still references it
pub(super) fn props_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let p = row(&c.db, "SELECT * FROM map_props WHERE id = ?1", ids[0])?;
    if p.get("world_id")?.as_i64() != c.world_id() {
        return Some(crate::idpages::refusal(404));
    }
    if !c.can_edit_section("maps")? {
        return Some(crate::idpages::refusal(403));
    }
    let url = p.get("file_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    c.db.execute("DELETE FROM map_props WHERE id = ?1", [ids[0]]).ok()?;
    let in_map: i64 = c.db.query_row("SELECT count(*) FROM schematics WHERE world_id = ?1 AND elements_json LIKE ?2", rusqlite::params![c.world_id()?, format!("%{url}%")], |r| r.get(0)).unwrap_or(0);
    let others: i64 = c.db.query_row("SELECT count(*) FROM map_props WHERE file_url = ?1", [&url], |r| r.get(0)).unwrap_or(0);
    let kept = in_map > 0 || others > 0;
    if !kept && url.starts_with("/uploads/props/") {
        // delete_prop_file is a no-op for a file that is already gone; a missing folder is too
        let rest = url.trim_start_matches("/uploads/props/");
        if !rest.is_empty() && !rest.split('/').any(|seg| seg == "." || seg == "..") {
            if let Ok(root) = std::path::Path::new(&c.cfg.accel_root).join("uploads").join("props").canonicalize() {
                if let Ok(path) = root.join(rest).canonicalize() {
                    if path.starts_with(&root) {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }
    json_response(&json!({"ok": true, "file_kept": kept}))
}

/// `POST /api/sessions/{session_id}/recap-audio/upload` (app/routers/session_audio.py
/// `recap_audio_upload`): a new audio file into the library, attached to the session's recap — the
/// extension allowlist (400 with the message), require_room, the 300-per-world cap, the settings
/// audio cap, the clip's capped name / description / transcript, then `_attach` + the panel + clip.
pub(super) fn sm_recap_audio_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let wid = gs.get("world_id")?.as_i64()?;
    let (f, pick) = form_and_file(c, "file")?;
    let Some(pick) = pick else {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "No file uploaded"));
    };
    let filename = pick.filename(c)?.to_string();
    if filename.is_empty() {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "No file uploaded"));
    }
    let ext = py_suffix_lower(&filename)?;
    if !AUDIO_EXTS.contains(&ext.as_str()) {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Unsupported file type ".to_string() + format!("{ext:?}").as_str() + " — allowed: .mp3, .oga, .ogg, .opus, .wav, .webm, .aac, .flac, .m4a"));
    }
    if (sm_clip_ids(&gs)?.len() + sm_items(&gs)?.len()) as i64 >= sm_limit(c)? {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "This session media panel is full"));
    }
    let n: i64 = c.db.query_row("SELECT COUNT(*) FROM audio_clips WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    if n >= 300 {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "This world already has the maximum of 300 audio clips."));
    }
    let cap = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    if pick.len(c)? as i64 > cap {
        return None; // copy_upload_bounded's 413: Python's
    }
    let dir = uploads_root(c)?.join("audio");
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    pick.write_to(c, &dest)?;
    let label = strip(f.get("name").unwrap_or(""));
    let (stem, _) = py_path_parts(&filename)?;
    let visible = ["1", "true", "on", "yes"].contains(&strip(f.get("visible_to_players").unwrap_or("")).to_lowercase().as_str());
    let lyrics_raw = f.get("lyrics").unwrap_or("");
    let transcript: String = strip(lyrics_raw).chars().take(20000).collect();
    let title = gs.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let name = [take_chars(&label, 256), take_chars(&stem, 256)].into_iter().find(|n| !n.is_empty()).unwrap_or_else(|| "Recap audio".into());
    let desc = take_chars(&format!("Recap audio for {title}"), 512);
    let url = format!("/uploads/audio/{}", dest.file_name()?.to_string_lossy());
    let cid = orm::insert(&c.db, "audio_clips", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("description", s(&desc)),
        ("file_url", s(&url)), ("visible_to_players", Sql::Integer(visible as i64)), ("transcript", s(&transcript))])?;
    let clip = row(&c.db, "SELECT * FROM audio_clips WHERE id = ?1", cid)?;
    let gs = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", ids[0])?;
    sm_attach_audio(c, &gs, &clip, None)?;
    let Value::Object(mut out) = sm_panel_value(c, ids[0])? else { return None };
    out.insert("clip".into(), sm_audio_dict(&clip));
    json_response(&Value::Object(out))
}
