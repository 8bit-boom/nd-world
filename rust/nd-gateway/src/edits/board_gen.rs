//! the two deterministic board generators (app/routers/boards_generate.py)
use super::*;

// ── the two deterministic board generators (app/routers/boards_generate.py) ──

/// `_upsert_board`: the board `replace` names (this world's), else a new one under a free slug; its slug
pub(super) fn upsert_generated_board(c: &Ctx, wid: i64, replace: Option<&str>, name: &str, base_slug: &str, description: &str, nodes: &Value, edges: &Value) -> Option<String> {
    let find = |slug: &str| c.db.query_row("SELECT id FROM invest_boards WHERE slug = ?1 AND world_id = ?2 ORDER BY id LIMIT 1", rusqlite::params![slug, wid], |r| r.get::<_, i64>(0)).ok();
    let (nodes_json, edges_json) = (nd_render::py_dumps(nodes), nd_render::py_dumps(edges));
    if let Some(id) = replace.filter(|r| !r.is_empty()).and_then(|r| find(r)) {
        orm::update(&c.db, "invest_boards", id, &[("nodes_json", s(&nodes_json)), ("edges_json", s(&edges_json))])?;
        return c.db.query_row("SELECT slug FROM invest_boards WHERE id = ?1", [id], |r| r.get(0)).ok();
    }
    let mut slug = base_slug.to_string();
    let mut i = 2;
    while find(&slug).is_some() {
        slug = format!("{base_slug}-{i}");
        i += 1;
    }
    orm::insert(&c.db, "invest_boards", &[("world_id", Sql::Integer(wid)), ("name", s(name)), ("slug", s(&slug)), ("description", s(description)),
        ("canvas_bg", s("dark")), ("nodes_json", s(&nodes_json)), ("edges_json", s(&edges_json))])?;
    Some(slug)
}

pub(super) fn generated_board_gate(c: &Ctx) -> Option<(i64, Option<String>)> {
    if !c.p.is_gm {
        return None; // another role's refusal is Python's
    }
    let wid = c.world_id()?;
    let replace = crate::pages::query_param(c.uri, "replace");
    Some((wid, replace))
}

/// `POST /boards/generate-orgs`: the faction / organization relationship board, built from the world's organizations
pub(super) fn boards_generate_orgs(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let (wid, replace) = generated_board_gate(c)?;
    let world_name = c.p.world.as_ref()?.get("name")?.as_str()?.to_string();
    let (nodes, edges) = crate::apis::faction_graph(&c.db, wid)?;
    let name = format!("Factions \u{2014} {world_name}");
    let mut base = String::new();
    for ch in format!("factions-{}", crate::textfold::ascii_fold(&world_name)).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            base.push(ch);
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    let base = base.trim_matches('-').to_string();
    let slug = upsert_generated_board(c, wid, replace.as_deref(), &name, &base, "Auto-generated faction & organization relationship board.",
        &json!({"nodes": nodes, "groups": []}), &Value::Array(edges))?;
    redirect(&format!("/boards/{slug}"))
}

/// `POST /boards/generate-dreamlands`: the fixed 50-location Dreamlands atlas
pub(super) fn boards_generate_dreamlands(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let (wid, replace) = generated_board_gate(c)?;
    let atlas: Value = serde_json::from_str(include_str!("../../../nd-render/data/dreamlands.json")).ok()?;
    let slug = upsert_generated_board(c, wid, replace.as_deref(), "Atlas of Dreams \u{2014} Dreamlands Map", "atlas-of-dreams",
        "Geographic map of the 50 canonical Dreamlands locations, colour-coded by region.", atlas.get("payload")?, atlas.get("edges")?)?;
    redirect(&format!("/boards/{slug}"))
}

pub(super) fn entity_new(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "image_file")?;
    let world = c.world_id()?;
    let slug = c.p.world.as_ref()?.get("slug")?.as_str()?.to_string();
    let e = entity_fields(&f)?;
    let saved = match &pick {
        Some(p) => save_picture(c, p, "", true)?,
        None => None,
    };
    let mut cols = e.cols;
    cols.push(("world_id", Sql::Integer(world)));
    // save_upload(image_file) or (image_url.strip() or None)
    let image = saved.unwrap_or(e.image_url);
    cols.push(("image_url", if image.is_empty() { Sql::Null } else { s(&image) }));
    let id = orm::insert(&c.db, "entities", &cols)?;
    sync_access(&c.db, id, &e.players)?;
    if let Some(g) = &e.groups {
        apply_group_access(&c.db, id, world, g)?;
    }
    if !opt(&f, "save_and_return", "").is_empty() {
        return entity_save_return(c, &f);
    }
    if !opt(&f, "save_and_new", "").is_empty() {
        let q = |v: &str| utf8_percent_encode(v, QUOTE).to_string();
        let kind = required(&f, "kind")?;
        return redirect(&format!("/new?kind={}&folder={}&w={slug}", q(&kind), q(&strip(opt(&f, "folder", "")))));
    }
    redirect(&format!("/entity/{id}"))
}

pub(super) fn entity_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "image_file")?;
    let before = world_entity(c, ids[0])?;
    let e = entity_fields(&f)?;
    let uploaded = match &pick {
        Some(p) => save_picture(c, p, "", true)?,
        None => None,
    };
    let mut cols = e.cols;
    if let Some(u) = uploaded {
        cols.push(("image_url", s(&u)));
    } else if !e.image_url.is_empty() {
        cols.push(("image_url", s(&e.image_url)));
    } else if !opt(&f, "remove_image", "").is_empty() {
        cols.push(("image_url", Sql::Null));
    }
    // the Stats tab's values are not part of the editor's form: a save must not drop them
    if crate::edits::stats_tab::has_stats_tab(&required(&f, "kind")?) {
        let new = opt(&f, "custom_fields_json", "{}");
        if let Some(kept) = crate::edits::stats_tab::keep_stats(before.get("custom_fields_json").and_then(|v| v.as_str()), new) {
            if let Some(col) = cols.iter_mut().find(|c| c.0 == "custom_fields_json") {
                col.1 = s(&kept);
            }
        }
    }
    orm::update(&c.db, "entities", ids[0], &cols)?;
    sync_access(&c.db, ids[0], &e.players)?;
    if let Some(g) = &e.groups {
        let world = c.db.query_row("SELECT world_id FROM entities WHERE id = ?1", [ids[0]], |r| r.get::<_, i64>(0)).ok()?;
        apply_group_access(&c.db, ids[0], world, g)?;
    }
    if !opt(&f, "save_and_return", "").is_empty() {
        return entity_save_return(c, &f);
    }
    redirect(&format!("/entity/{}", ids[0]))
}

pub(super) fn entity_save_return(c: &Ctx, f: &Form) -> Option<Response<Body>> {
    let q = |v: &str| utf8_percent_encode(v, QUOTE).to_string();
    let kind = required(f, "kind")?;
    let folder = strip(opt(f, "folder", ""));
    let slug = c.p.world.as_ref()?.get("slug")?.as_str()?;
    redirect(&format!("/kind/{}?folder={}&w={}", q(&kind), q(&folder), q(slug)))
}

pub(super) fn entity_duplicate(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let src = world_entity(c, ids[0])?;
    let destination_folder = c.form()?.get("folder").map(|v| strip(v)).unwrap_or_else(|| {
        src.get("folder").and_then(|v| v.as_str()).unwrap_or("").to_string()
    });
    let v = |k: &str| -> Option<Sql> {
        Some(match src.get(k)? {
            Value::Null => Sql::Null,
            Value::String(t) => s(t),
            Value::Number(n) if n.is_i64() => Sql::Integer(n.as_i64()?),
            Value::Bool(b) => Sql::Integer(*b as i64),
            _ => return None,
        })
    };
    let name = format!("{} (copy)", src.get("name")?.as_str()?);
    let mut cols: Vec<(&str, Sql)> = vec![("name", s(&name))];
    for k in ["world_id", "kind", "subtype", "folder", "tags", "aliases", "image_url", "summary", "body", "visible_to_players", "template_id",
              "custom_fields_json"] {
        if k == "folder" && !destination_folder.is_empty() {
            cols.push(("folder", s(&destination_folder)));
        } else if k == "folder" && destination_folder.is_empty() {
            cols.push(("folder", Sql::Null));
        } else {
            cols.push((k, v(k)?));
        }
    }
    let id = orm::insert(&c.db, "entities", &cols)?;
    redirect(&format!("/entity/{id}"))
}

pub(super) fn entity_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    world_entity(c, ids[0])?;
    let id = ids[0];
    for sql in [
        "DELETE FROM entity_links WHERE source_id = ?1 OR target_id = ?1",
        "DELETE FROM entity_player_access WHERE entity_id = ?1",
        "DELETE FROM entity_notes WHERE entity_id = ?1",
        "DELETE FROM entity_voice_hints WHERE entity_id = ?1",
        "DELETE FROM entity_map_links WHERE entity_id = ?1",
        "DELETE FROM entity_relations WHERE source_id = ?1 OR target_id = ?1",
        "UPDATE audio_clips SET entity_id = NULL WHERE entity_id = ?1",
        "UPDATE video_clips SET entity_id = NULL WHERE entity_id = ?1",
        "DELETE FROM entities WHERE id = ?1",
    ] {
        c.db.execute(sql, [id]).ok()?;
    }
    redirect("/")
}

/// The ids of a JSON list as plain integers (None when one is anything else: Python's int() reads more, so that request is Python's)
pub(super) fn json_ids(v: Option<&Value>) -> Option<Vec<i64>> {
    match v {
        None | Some(Value::Null) => Some(vec![]),
        Some(Value::Array(a)) => a.iter().map(|v| v.as_i64()).collect(),
        Some(Value::Bool(false)) => Some(vec![]),
        _ => None,
    }
}

/// The ids among `ids` that are entities of `world`, each once (the `Entity.id.in_(ids)` query), in id order
pub(super) fn world_entity_ids(db: &Connection, world: i64, ids: &[i64], kind: Option<&str>) -> Vec<i64> {
    let mut hit: Vec<i64> = vec![];
    for id in ids {
        let row: Option<(i64, String)> = db.query_row("SELECT world_id, kind FROM entities WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).ok();
        if let Some((w, k)) = row {
            if w == world && kind.map_or(true, |kd| kd == k) && !hit.contains(id) {
                hit.push(*id);
            }
        }
    }
    hit.sort();
    hit
}

pub(super) fn bulk_visibility(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let world = c.world_id()?;
    let ids = json_ids(b.get("entity_ids"))?;
    let mode = strip(json_str(&b, "visibility_mode", Some(""))?);
    if !matches!(mode.as_str(), "everyone" | "gm" | "players" | "groups") {
        return None; // the 400: Python's
    }
    let players = if mode == "players" { json_ids(b.get("allowed_player_ids"))? } else { vec![] };
    let groups = if mode == "groups" { valid_group_ids(&c.db, world, &json_ids(b.get("group_ids"))?) } else { vec![] };
    let mut uniq: Vec<i64> = vec![];
    for p in players {
        if !uniq.contains(&p) {
            uniq.push(p);
        }
    }
    let hit = world_entity_ids(&c.db, world, &ids, None);
    for id in &hit {
        orm::update(&c.db, "entities", *id, &[("visible_to_players", Sql::Integer((mode == "everyone") as i64)), ("group_ids_json", s(""))])?;
    }
    for id in &hit {
        sync_access(&c.db, *id, &uniq)?;
        if mode == "groups" {
            apply_group_access(&c.db, *id, world, &groups)?;
        }
    }
    json_response(&json!({"updated": hit.len()}))
}

pub(super) fn entity_alias(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let alias = json_str(&b, "alias", None)?;
    if !c.p.is_gm {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    let alias = take_chars(&nd_render::text::py_split_join(&alias.replace(',', " ")), 64);
    let name = e.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if alias.chars().count() < 2 || alias.to_lowercase() == name.to_lowercase() {
        return None; // the 422s
    }
    let existing: Vec<String> = e.get("aliases").and_then(|v| v.as_str()).unwrap_or("").split(',').map(strip).filter(|a| !a.is_empty()).collect();
    if existing.iter().any(|a| a.to_lowercase() == alias.to_lowercase()) {
        return None;
    }
    let joined = existing.into_iter().chain([alias]).collect::<Vec<_>>().join(", ");
    let aliases = normalize_aliases(&joined)?;
    let v = aliases.as_ref().map_or(Sql::Null, |a| s(a));
    orm::update(&c.db, "entities", ids[0], &[("aliases", v)])?;
    json_response(&json!({"ok": true, "aliases": aliases}))
}

pub(super) fn bulk_delete(c: &mut Ctx, kind: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let world = c.world_id()?;
    let slug = c.p.world.as_ref()?.get("slug")?.as_str()?.to_string();
    let mut ids = vec![];
    for v in f.all("entity_ids") {
        match py_int(v) {
            Some(n) => ids.push(n),
            None if v.is_empty() => {}             // int("") fails: skipped
            None => return None,                    // " 5", "+5", "1_0"...: Python's
        }
    }
    let hit = world_entity_ids(&c.db, world, &ids, Some(kind));
    for id in &hit {
        // as Python's bulk delete: links, access, notes, relations, the entity (voice hints stay, unlike the single delete)
        for sql in [
            "DELETE FROM entity_links WHERE source_id = ?1 OR target_id = ?1",
            "DELETE FROM entity_player_access WHERE entity_id = ?1",
            "DELETE FROM entity_notes WHERE entity_id = ?1",
            "DELETE FROM entity_map_links WHERE entity_id = ?1",
            "DELETE FROM entity_relations WHERE source_id = ?1 OR target_id = ?1",
            "UPDATE audio_clips SET entity_id = NULL WHERE entity_id = ?1",
            "UPDATE video_clips SET entity_id = NULL WHERE entity_id = ?1",
            "DELETE FROM entities WHERE id = ?1",
        ] {
            c.db.execute(sql, [id]).ok()?;
        }
    }
    let q = |v: &str| utf8_percent_encode(v, QUOTE).to_string();
    let mut params = vec![];
    if let Some(folder) = f.get("folder") {
        params.push(format!("folder={}", q(folder)));
    }
    let query = f.get("q").unwrap_or("");
    if !query.is_empty() {
        params.push(format!("q={}", q(query)));
    }
    let mut url = format!("/kind/{kind}");
    if !params.is_empty() {
        url += &format!("?{}", params.join("&"));
    }
    url += if url.contains('?') { "&" } else { "?" };
    redirect(&format!("{url}w={slug}"))
}
