//! the home page's content (app/routers/home_content.py)
use super::*;
use crate::theme;

// ── the home page's content (app/routers/home_content.py) ────────────────────

pub(super) const HOME_LINK_TYPES: [&str; 8] = ["entity", "session", "quest", "board", "schematic", "map", "kind", "url"];

/// `str(raw.get(k, ""))` for text; anything else (str() of a number, a list...) is Python's
pub(super) fn text_of(m: &Map<String, Value>, k: &str) -> Option<String> {
    match m.get(k) {
        None => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

/// `_sanitize_link(raw, kinds)`: Some(None) = dropped; None = Python's
pub(super) fn home_link(raw: &Value, kinds: &[String]) -> Option<Option<Value>> {
    let Some(m) = raw.as_object() else { return Some(None) };
    let label = take_chars(&strip(&text_of(m, "label")?), 200);
    let tt = strip(&text_of(m, "target_type")?);
    let tr = strip(&text_of(m, "target_ref")?);
    if label.is_empty() || !HOME_LINK_TYPES.contains(&tt.as_str()) || tr.is_empty() {
        return Some(None);
    }
    if tt == "url" && !(tr.starts_with("http://") || tr.starts_with("https://") || tr.starts_with('/')) {
        return Some(None);
    }
    if tt == "kind" && !kinds.contains(&tr) {
        return Some(None);
    }
    Some(Some(json!({"label": label, "icon": take_chars(&strip(&text_of(m, "icon")?), 32), "target_type": tt, "target_ref": tr,
                     "visible_to_players": m.get("visible_to_players").map_or(true, |v| py_truthy(Some(v)))})))
}

/// `json.loads(raw or "[]")` for the sanitizers: bad JSON is [] there; text serde refuses but json.loads may take is Python's
pub(super) fn json_list_or_empty(raw: &str) -> Option<Vec<Value>> {
    let raw = if raw.is_empty() { "[]" } else { raw };
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => Some(a),
        Ok(_) => Some(vec![]),
        Err(_) => None,
    }
}

/// `_sanitize_sections(raw, kinds)`
pub(crate) fn home_sections(raw: &str, kinds: &[String]) -> Option<Vec<Value>> {
    let mut out = vec![];
    for sec in json_list_or_empty(raw)?.iter().take(20) {
        let Some(sm) = sec.as_object() else { continue };
        let name = take_chars(&strip(&text_of(sm, "name")?), 100);
        let links = match sm.get("links") {
            None | Some(Value::Null) => vec![],
            Some(v) if !py_truthy(Some(v)) => vec![],
            Some(Value::Array(a)) => a.clone(),
            Some(Value::String(_)) => vec![], // a string's characters are no links
            _ => return None,
        };
        let mut kept = vec![];
        for l in links.iter().take(50) {
            if let Some(v) = home_link(l, kinds)? {
                kept.push(v);
            }
        }
        out.push(json!({"name": if name.is_empty() { "Untitled".to_string() } else { name },
                        "visible_to_players": sm.get("visible_to_players").map_or(true, |v| py_truthy(Some(v))), "links": kept}));
    }
    Some(out)
}

/// `_sanitize_pinned_tiles(raw, kinds)`
pub(crate) fn home_tiles(raw: &str, kinds: &[String]) -> Option<Vec<Value>> {
    let mut out = vec![];
    for l in json_list_or_empty(raw)?.iter().take(24) {
        if let Some(v) = home_link(l, kinds)? {
            out.push(v);
        }
    }
    Some(out)
}

/// `_sanitize_hidden_kinds(raw, kinds)`
pub(crate) fn home_hidden(raw: &str, kinds: &[String]) -> Option<Vec<String>> {
    let mut seen: Vec<String> = vec![];
    for k in json_list_or_empty(raw)? {
        if let Some(k) = k.as_str() {
            if kinds.iter().any(|x| x == k) && !seen.iter().any(|x| x == k) {
                seen.push(k.to_string());
            }
        }
    }
    Some(seen)
}

/// The world of a home route: the active one (another world's: Python's) and its kinds
pub(super) fn home_world(c: &Ctx, id: i64) -> Option<(Map<String, Value>, Vec<String>)> {
    if Some(id) != c.world_id() {
        return None;
    }
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", id)?;
    let kinds = kinds_of(Some(&w))?;
    Some((w, kinds))
}

pub(super) fn world_text(w: &Map<String, Value>, k: &str) -> String {
    w.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

pub(super) fn home_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "home_background_file")?;
    let (world_now, kinds) = home_world(c, ids[0])?;
    let or_null = |v: String| if v.is_empty() { Sql::Null } else { s(&v) };
    let mut set: Vec<(&str, Sql)> = vec![
        ("home_welcome_md", or_null(strip(f.get("home_welcome_md").unwrap_or("")))),
        ("home_sections_json", s(&nd_render::py_dumps(&json!(home_sections(f.get("home_sections_json").unwrap_or("[]"), &kinds)?)))),
        ("home_pinned_tiles_json", s(&nd_render::py_dumps(&json!(home_tiles(f.get("home_pinned_tiles_json").unwrap_or("[]"), &kinds)?)))),
        ("home_hidden_kinds_json", s(&nd_render::py_dumps(&json!(home_hidden(f.get("home_hidden_kinds_json").unwrap_or("[]"), &kinds)?)))),
        ("home_title", or_null(take_chars(&strip(f.get("home_title").unwrap_or("")), 200))),
        ("home_subtitle", or_null(take_chars(&strip(f.get("home_subtitle").unwrap_or("")), 300))),
    ];
    let uploaded = match &pick {
        Some(p) => save_picture(c, p, "home", false)?,
        None => None,
    };
    if let Some(u) = uploaded {
        set.push(("home_background_url", s(&u)));
    } else if !strip(f.get("remove_home_background").unwrap_or("")).is_empty() {
        set.push(("home_background_url", Sql::Null));
    } else {
        let pasted = take_chars(&strip(f.get("home_background_url").unwrap_or("")), 512);
        // OD-3: a new picture on another site is not accepted (upload it); the one already saved stays. Same-site paths must be plain (`theme::css_url`).
        let unchanged = !pasted.is_empty() && world_text(&world_now, "home_background_url") == pasted;
        let same_site = pasted.starts_with('/') && crate::theme::css_url(&pasted).is_some();
        if unchanged || same_site {
            set.push(("home_background_url", s(&pasted)));
        }
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect("/")
}

/// The link a quick-link / pinned-tile request describes (`_sanitize_link` of its label, type and ref)
pub(super) fn posted_link(b: &Map<String, Value>, kinds: &[String]) -> Option<Option<Value>> {
    let mut m = Map::new();
    for k in ["label", "target_type", "target_ref"] {
        m.insert(k.into(), b.get(k).cloned().unwrap_or(json!("")));
    }
    m.insert("icon".into(), json!(""));
    m.insert("visible_to_players".into(), json!(true));
    home_link(&Value::Object(m), kinds)
}

pub(super) fn home_quick_link(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (w, kinds) = home_world(c, ids[0])?;
    let Some(link) = posted_link(&b, &kinds)? else { return Some(detail400("Invalid link")) };
    let mut sections = home_sections(&world_text(&w, "home_sections_json"), &kinds)?;
    let idx = match b.get("section_index").and_then(|v| v.as_i64()).filter(|_| !b.get("section_index").is_some_and(|v| v.is_boolean())) {
        Some(i) if (0..sections.len() as i64).contains(&i) => i as usize,
        _ => {
            if sections.is_empty() {
                sections.push(json!({"name": "Quick Links", "visible_to_players": true, "links": []}));
            }
            0
        }
    };
    if b.get("section_index").is_some_and(|v| v.is_boolean()) {
        return None; // True is section 1 to Python's isinstance(x, int)
    }
    let links = sections[idx].get_mut("links")?.as_array_mut()?;
    if links.len() >= 50 {
        return Some(detail400("Section is full"));
    }
    links.push(link);
    orm::update(&c.db, "worlds", ids[0], &[("home_sections_json", s(&nd_render::py_dumps(&json!(sections))))])?;
    json_response(&json!({"ok": true, "section_index": idx}))
}

pub(super) fn home_pin_tile(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (w, kinds) = home_world(c, ids[0])?;
    let Some(tile) = posted_link(&b, &kinds)? else { return Some(detail400("Invalid tile")) };
    let mut tiles = home_tiles(&world_text(&w, "home_pinned_tiles_json"), &kinds)?;
    if tiles.len() >= 24 {
        return Some(detail400("Dashboard is full"));
    }
    tiles.push(tile.clone());
    orm::update(&c.db, "worlds", ids[0], &[("home_pinned_tiles_json", s(&nd_render::py_dumps(&json!(tiles))))])?;
    json_response(&json!({"ok": true, "tile": tile}))
}

pub(super) fn home_unpin_tile(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (w, kinds) = home_world(c, ids[0])?;
    let index = b.get("index").filter(|v| !v.is_boolean())?.as_i64()?;
    let mut tiles = home_tiles(&world_text(&w, "home_pinned_tiles_json"), &kinds)?;
    if !(0..tiles.len() as i64).contains(&index) {
        return Some(detail400("No such tile"));
    }
    tiles.remove(index as usize);
    orm::update(&c.db, "worlds", ids[0], &[("home_pinned_tiles_json", s(&nd_render::py_dumps(&json!(tiles))))])?;
    json_response(&json!({"ok": true}))
}

pub(super) fn home_hide_kind(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (w, kinds) = home_world(c, ids[0])?;
    let Some(kind) = b.get("kind").and_then(|v| v.as_str()).map(str::to_string).filter(|k| kinds.contains(k)) else {
        return Some(detail400("Not a valid kind for this world"));
    };
    let mut hidden = home_hidden(&world_text(&w, "home_hidden_kinds_json"), &kinds)?;
    if !hidden.contains(&kind) {
        hidden.push(kind);
    }
    orm::update(&c.db, "worlds", ids[0], &[("home_hidden_kinds_json", s(&nd_render::py_dumps(&json!(hidden))))])?;
    json_response(&json!({"ok": true}))
}

// ── the account page (app/routers/account.py): the revokes (the name, tokens and two-step are auth.rs) ───────────────

/// Delete one of the viewer's own rows of `table` (another's, or none: nothing happens), then back to /account
pub(super) fn account_revoke(c: &mut Ctx, table: &str, id: i64) -> Option<Response<Body>> {
    c.db.execute(&format!("DELETE FROM {table} WHERE id = ?1 AND user_id = ?2"), [id, c.p.user_id]).ok()?;
    redirect("/account")
}

pub(super) fn account_token_revoke(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    account_revoke(c, "api_tokens", ids[0])
}

pub(super) fn account_device_revoke(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    account_revoke(c, "trusted_devices", ids[0])
}

// ── world settings (app/main.py world_edit_post) ─────────────────────────────

/// `text.strip().isdigit()` then int(): Some(n) / None (not digits); Err for text whose isdigit() is Python's
pub(super) fn digits_or_none(v: &str) -> Result<Option<i64>, ()> {
    digit_field(v)
}

pub(super) fn world_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", ids[0])?;
    let name = required(&f, "name")?;
    let flag = |k: &str| Sql::Integer(flag_param(&f, k));
    let wtext = |k: &str| w.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let mut set: Vec<(&str, Sql)> = vec![];
    let name = strip(&name);
    set.push(("name", if name.is_empty() { w.get("name").and_then(|v| v.as_str()).map_or(Sql::Null, s) } else { s(&name) }));
    set.push(("description", s(f.get("description").unwrap_or(""))));
    // _sanitize_accent: a #rgb / #rrggbb colour, else the saved one
    let accent = strip(opt(&f, "accent", "#00f0ff"));
    let b = accent.as_bytes();
    let hex = (b.len() == 4 || b.len() == 7) && b[0] == b'#' && b[1..].iter().all(|x| x.is_ascii_hexdigit());
    set.push(("accent", if hex { s(&accent) } else { wtext("accent").map_or(Sql::Null, |a| s(&a)) }));
    // _sanitize_font: "" clears it; a value outside [A-Za-z0-9 ,'-]{1,120} keeps the saved one
    let font = strip(f.get("font").unwrap_or(""));
    let font_ok = font.chars().count() <= 120 && font.bytes().all(|x| x.is_ascii_alphanumeric() || b" ,'-".contains(&x));
    set.push(("font", if font.is_empty() { Sql::Null } else if font_ok { s(&font) } else { wtext("font").map_or(Sql::Null, |v| s(&v)) }));
    // _sanitize_font_size: int() of the value, clamped to 75..150; not a number keeps the saved one (or 100)
    let saved_size = w.get("font_size").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(100);
    let size = match py_int_text(opt(&f, "font_size", "100")) {
        Ok(n) => n.clamp(75, 150),
        Err(PyErr::Value) => saved_size,
        Err(_) => return None,
    };
    set.push(("font_size", Sql::Integer(size)));
    set.push(("players_see_party", flag("players_see_party")));
    set.push(("text_spill", flag("text_spill")));
    if let Some(raw) = f.get("max_characters_per_player").filter(|v| !v.is_empty()) {
        let n = match digits_or_none(raw).ok()? {
            Some(n) => n.clamp(1, 20),
            None => 1,
        };
        set.push(("max_characters_per_player", Sql::Integer(n)));
    }
    for k in ["players_can_download_rules", "players_can_download_entities", "players_can_ask_ai", "players_can_use_ai_chat",
              "players_can_view_world_summary", "players_can_use_image_gen"] {
        set.push((k, flag(k)));
    }
    for k in ["ai_chat_rag_entity_limit", "ai_chat_rag_notes_limit"] {
        let v = digits_or_none(f.get(k).unwrap_or("")).ok()?;
        set.push((k, v.map_or(Sql::Null, Sql::Integer)));
    }
    let vault = strip(f.get("obsidian_vault_path").unwrap_or(""));
    set.push(("obsidian_vault_path", if vault.is_empty() { Sql::Null } else { s(&vault) }));
    let hero = opt(&f, "hero_style", "home");
    if ["off", "home", "everywhere"].contains(&hero) {
        set.push(("hero_style", s(hero)));
    }
    if let Some(p) = f.get("layout_preset").filter(|v| !v.is_empty()) {
        let presets = str_list(nd_render::app::data().get("view_presets"));
        set.push(("layout_preset", if presets.iter().any(|x| x == p) { s(p) } else { Sql::Null }));
    }
    for (k, col) in [("personal_images_max", "personal_images_max"), ("personal_audio_max", "personal_audio_max"), ("personal_video_max", "personal_video_max")] {
        if let Some(raw) = f.get(k).filter(|v| !v.is_empty()) {
            let v = match py_int_text(raw) {
                Ok(n) => Sql::Integer(n.clamp(0, 500)),
                Err(PyErr::Value) => Sql::Null,
                Err(_) => return None,
            };
            set.push((col, v));
        }
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect("/worlds")
}

// ── world invites and members (app/main.py) ──────────────────────────────────

pub(super) fn invite_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let days = digit_field(f.get("expires_days").unwrap_or("")).ok()?.filter(|d| *d > 0);
    let expires = match days {
        Some(d) if d > 2_900_000 => return None, // past year 9999: Python's OverflowError
        Some(d) => s(&orm::stamp_after(d * 86_400)),
        None => Sql::Null,
    };
    let max_uses = digit_field(f.get("max_uses").unwrap_or("")).ok()?.filter(|n| *n > 0);
    use base64::Engine;
    let code = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 9]>());
    orm::insert(
        &c.db,
        "invite_codes",
        &[("code", s(&code)), ("world_id", Sql::Integer(ids[0])), ("created_by_id", Sql::Integer(c.p.user_id)), ("expires_at", expires),
          ("max_uses", max_uses.map_or(Sql::Null, Sql::Integer))],
    )?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

pub(super) fn invite_revoke(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let inv = row(&c.db, "SELECT * FROM invite_codes WHERE id = ?1", ids[1])?;
    if inv.get("world_id")?.as_i64() != Some(ids[0]) {
        return None;
    }
    orm::update(&c.db, "invite_codes", ids[1], &[("revoked", Sql::Integer(1))])?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

pub(super) fn membership(c: &Ctx, world: i64, user: i64) -> Option<i64> {
    c.db.query_row("SELECT id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1", [world, user], |r| r.get(0)).ok()
}

pub(super) fn member_remove(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(m) = membership(c, ids[0], ids[1]) {
        c.db.execute("DELETE FROM world_memberships WHERE id = ?1", [m]).ok()?;
    }
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

pub(super) fn member_role(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let role = required(&f, "role")?;
    if !["player", "assistant", "owner"].contains(&role.as_str()) || (role == "owner" && !c.p.is_gm) {
        return None;
    }
    let m = membership(c, ids[0], ids[1])?;
    orm::update(&c.db, "world_memberships", m, &[("role", s(&role))])?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

pub(super) fn member_clear_2fa(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    membership(c, ids[0], ids[1])?;
    let user = row(&c.db, "SELECT * FROM users WHERE id = ?1", ids[1])?;
    let version = user.get("session_version")?.as_i64()?;
    orm::update(
        &c.db,
        "users",
        ids[1],
        &[("totp_enabled", Sql::Integer(0)), ("totp_secret", Sql::Null), ("totp_backup_codes_json", s("[]")), ("session_version", Sql::Integer(version + 1))],
    )?;
    c.db.execute("DELETE FROM trusted_devices WHERE user_id = ?1", [ids[1]]).ok()?;
    redirect(&format!("/worlds/{}/edit?twofa_cleared={}", ids[0], ids[1]))
}

// ── GM <-> player private notes, world themes (app/main.py) ──────────────────

pub(super) fn private_note_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let content = f.get("content").filter(|v| !v.is_empty())?.to_string();
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    row(&c.db, "SELECT id FROM users WHERE id = ?1", ids[1])?;
    orm::insert(
        &c.db,
        "private_notes",
        &[("world_id", Sql::Integer(ids[0])), ("player_user_id", Sql::Integer(ids[1])), ("author_id", Sql::Integer(c.p.user_id)),
          ("title", s(&strip(f.get("title").unwrap_or("")))), ("content", s(&content))],
    )?;
    redirect(&format!("/worlds/{}/notes/{}", ids[0], ids[1]))
}

pub(super) fn private_note_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    c.db.execute("DELETE FROM private_notes WHERE id = ?1 AND world_id = ?2 AND player_user_id = ?3", [ids[2], ids[0], ids[1]]).ok()?;
    redirect(&format!("/worlds/{}/notes/{}", ids[0], ids[1]))
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// `POST /worlds/{id}/mood` (TH-22), form `mood` (a mood's name; empty or `normal` for Normal): the site GM, the world's owner or its assistants.
pub(super) fn theme_mood(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wants_json = c.headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("application/json") && !a.contains("text/html"));
    let answer = |status: StatusCode, body: Value| Response::builder().status(status).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway").body(Body::from(nd_render::py_dumps_compact(&body))).ok();
    let role: Option<String> = c.db.query_row("SELECT role FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [ids[0], c.p.user_id], |r| r.get(0)).ok();
    if !c.p.is_gm && !matches!(role.as_deref(), Some("owner" | "assistant")) {
        return answer(StatusCode::FORBIDDEN, json!({"ok": false, "detail": "Only those who run the session may switch moods."}));
    }
    let f = c.form()?;
    let name = f.get("mood").map(str::trim).filter(|m| !m.is_empty() && *m != "normal").map(str::to_string);
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    if !theme::moods::set(&c.db, ids[0], name.as_deref())? {
        return answer(StatusCode::NOT_FOUND, json!({"ok": false, "detail": "This theme has no mood of that name."}));
    }
    if wants_json {
        return answer(StatusCode::OK, json!({"ok": true, "mood": name.unwrap_or_default()}));
    }
    redirect("/")
}

pub(super) fn theme_clear(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    theme::history::push(&c.db, ids[0], c.p.user_id, "clear", unix_now());
    theme::report::clear(&c.db, ids[0]);
    let mut set: Vec<(&str, Sql)> = vec![("theme_json", Sql::Null)];
    // the accent the world had before its first theme, when the history knows it
    if let Some(a) = theme::history::accent_before_themes(&c.db, ids[0]) {
        set.push(("accent", s(&a)));
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    theme::moods::reconcile(&c.db, ids[0]);
    redirect(&format!("/worlds/{}/theme", ids[0]))
}

/// `POST /worlds/{id}/theme/revert/{history id}`: puts a saved look back (the current one is saved first, so a revert can be reverted).
pub(super) fn theme_revert(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let not_found = || Response::builder().status(StatusCode::NOT_FOUND).header(header::CONTENT_TYPE, "text/plain; charset=utf-8").body(Body::from("No such saved look in this world.")).ok();
    let Some((theme_json, accent)) = theme::history::get(&c.db, ids[0], ids[1]) else { return not_found() };
    // every picture the saved look names must still exist
    let _ = crate::startup::ensure_theme_tables(&c.db);
    if let Some(t) = theme_json.as_deref().and_then(|t| serde_json::from_str::<Value>(t).ok()) {
        for a in t.get("assets").and_then(|a| a.as_object()).into_iter().flatten().map(|(_, v)| v) {
            let id = a.get("id").and_then(|v| v.as_i64()).unwrap_or(-1);
            let have: i64 = c.db.query_row("SELECT COUNT(*) FROM world_theme_assets WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, ids[0]], |r| r.get(0)).unwrap_or(0);
            if have == 0 {
                return Response::builder().status(StatusCode::CONFLICT).header(header::CONTENT_TYPE, "text/plain; charset=utf-8").body(Body::from("A picture of that saved look is gone, so it cannot be restored.")).ok();
            }
        }
    }
    theme::history::push(&c.db, ids[0], c.p.user_id, "revert", unix_now());
    theme::report::clear(&c.db, ids[0]);
    let mut set: Vec<(&str, Sql)> = vec![("theme_json", theme_json.as_deref().filter(|t| !t.is_empty()).map_or(Sql::Null, s))];
    if let Some(a) = &accent {
        set.push(("accent", s(a)));
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    theme::moods::reconcile(&c.db, ids[0]);
    let root = uploads_root(c)?;
    let unused = theme::assets::sweep(&c.db, &root, ids[0]);
    c.removals.extend(unused);
    redirect(&format!("/worlds/{}/theme", ids[0]))
}

/// The stored theme row and accent of a shipped preset, or `None` when there is no preset of that name.
fn preset_look(preset: &str) -> Option<(String, Option<String>)> {
    let pairs = nd_render::app::data().get("theme_presets_clean")?.as_array()?.iter().find(|p| p.get(0).and_then(|k| k.as_str()) == Some(preset))?.get(1)?.as_array()?;
    let mut theme = Map::new();
    let mut accent = None;
    for pair in pairs {
        let (k, v) = (pair.get(0)?.as_str()?, pair.get(1)?);
        if k == "accent" {
            accent = Some(v.as_str()?.to_string());
        } else {
            theme.insert(k.to_string(), v.clone());
        }
    }
    Some((nd_render::py_dumps(&Value::Object(theme)), accent))
}

pub(super) fn theme_preset(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let preset = required(&f, "preset")?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let (text, accent) = preset_look(&preset)?;
    let mut set: Vec<(&str, Sql)> = vec![("theme_json", s(&text))];
    if let Some(a) = &accent {
        set.push(("accent", s(a)));
    }
    theme::history::push(&c.db, ids[0], c.p.user_id, &format!("preset {preset}"), unix_now());
    theme::report::clear(&c.db, ids[0]);
    orm::update(&c.db, "worlds", ids[0], &set)?;
    theme::moods::reconcile(&c.db, ids[0]);
    let root = uploads_root(c)?;
    let unused = theme::assets::sweep(&c.db, &root, ids[0]);
    c.removals.extend(unused);
    redirect(&format!("/worlds/{}/theme", ids[0]))
}

/// `POST /worlds/{id}/theme/draft/preset` (TH-12): a shipped preset as this person's draft; players see no change.
pub(super) fn theme_draft_preset(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let preset = required(&f, "preset")?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let (text, accent) = preset_look(&preset)?;
    let summary = format!("Preset {preset}.");
    theme::draft::save(&c.db, ids[0], c.p.user_id, &text, accent.as_deref(), &summary, &[], unix_now()).ok()?;
    let root = uploads_root(c)?;
    let unused = theme::assets::sweep(&c.db, &root, ids[0]);
    c.removals.extend(unused);
    theme_answer(c, ids[0], StatusCode::OK, &summary, &[])
}

/// `POST /worlds/{id}/theme/draft/gallery` (TH-13): a ready-made look as this person's draft.
pub(super) fn theme_draft_gallery(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let look = required(&f, "look")?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let root = uploads_root(c)?;
    let Some(bytes) = theme::gallery::bytes(c.cfg, &look) else { return theme_answer(c, ids[0], StatusCode::NOT_FOUND, "There is no such look.", &[]) };
    match theme::intake::read(&bytes, false, &root.join("_gateway")).and_then(|read| theme::intake::store(&c.db, &root, ids[0], c.p.user_id, read, true, unix_now())) {
        Ok(done) => {
            c.created.extend(done.created);
            c.removals.extend(done.removals);
            theme_answer(c, ids[0], StatusCode::OK, &done.summary, &done.notes)
        }
        Err(r) => theme_answer(c, ids[0], StatusCode::BAD_REQUEST, &r.detail, &r.notes),
    }
}

/// `POST /worlds/{id}/theme/draft/discard`: forgets this person's draft and the pictures only it used.
pub(super) fn theme_draft_discard(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let _ = crate::startup::ensure_theme_tables(&c.db);
    theme::draft::delete(&c.db, ids[0], c.p.user_id);
    let root = uploads_root(c)?;
    let unused = theme::assets::sweep(&c.db, &root, ids[0]);
    c.removals.extend(unused);
    theme_answer(c, ids[0], StatusCode::OK, "Draft discarded.", &[])
}

/// `POST /worlds/{id}/theme/draft/apply`: the draft becomes the live look. 409 when the live look changed since the draft was made, unless `force=1`.
pub(super) fn theme_draft_apply(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let force = c.form().is_some_and(|f| f.get("force") == Some("1"));
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let _ = crate::startup::ensure_theme_tables(&c.db);
    let Some(d) = theme::draft::load(&c.db, ids[0], c.p.user_id) else {
        return theme_answer(c, ids[0], StatusCode::NOT_FOUND, "There is no draft to apply.", &[]);
    };
    if !force && d.base_hash != theme::draft::base_hash(&c.db, ids[0]) {
        return theme_conflict(c, ids[0]);
    }
    let now = unix_now();
    let mut set: Vec<(&str, Sql)> = vec![("theme_json", s(&d.theme_json))];
    if let Some(a) = &d.accent {
        set.push(("accent", s(a)));
    }
    theme::history::push(&c.db, ids[0], c.p.user_id, "apply draft", now);
    orm::update(&c.db, "worlds", ids[0], &set)?;
    theme::moods::reconcile(&c.db, ids[0]);
    let notes: Vec<theme::schema::Note> = theme::schema::notes_from_value(&d.notes);
    if notes.is_empty() {
        theme::report::clear(&c.db, ids[0]);
    } else {
        theme::report::save(&c.db, ids[0], c.p.user_id, true, &d.summary, &notes, now);
    }
    theme::draft::delete(&c.db, ids[0], c.p.user_id);
    let root = uploads_root(c)?;
    let unused = theme::assets::sweep(&c.db, &root, ids[0]);
    c.removals.extend(unused);
    theme_answer(c, ids[0], StatusCode::OK, "Applied.", &notes)
}

/// The answer to an Apply whose live look is no longer the one the draft was made from.
fn theme_conflict(c: &Ctx, world: i64) -> Option<Response<Body>> {
    let detail = "The live theme changed after this draft was made, so it was not applied.";
    let accept = c.headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).unwrap_or("");
    if accept.contains("application/json") && !accept.contains("text/html") {
        return theme_answer(c, world, StatusCode::CONFLICT, detail, &[]);
    }
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Theme changed</title><body style=\"font-family:system-ui,sans-serif;max-width:40rem;margin:2rem auto;padding:0 1rem;line-height:1.5\"><h1 style=\"font-size:1.3rem\">The theme changed meanwhile</h1><p>{detail}</p><form method=\"post\" action=\"/worlds/{world}/theme/draft/apply\"><input type=\"hidden\" name=\"force\" value=\"1\"><button type=\"submit\" style=\"min-height:2.75rem;padding:0 1rem\">Apply anyway</button></form><p><a href=\"/worlds/{world}/theme\">Look at the new one</a></p>"
    );
    Response::builder().status(StatusCode::CONFLICT).header(header::CONTENT_TYPE, "text/html; charset=utf-8").header("x-nd-served-by", "gateway").body(Body::from(html)).ok()
}

/// `str(v or "")` for a theme field: a string as is, a falsy value as "", anything else (Python's repr of it) is not ported
pub(super) fn theme_text(v: Option<&Value>) -> Result<String, ()> {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(String::new()),
        Some(Value::String(x)) => Ok(x.clone()),
        Some(Value::Array(a)) if a.is_empty() => Ok(String::new()),
        Some(Value::Object(o)) if o.is_empty() => Ok(String::new()),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Ok(String::new()),
        _ => Err(()),
    }
}

fn escape_html(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// The answer of a theme import: a JSON client gets `{ok, detail, notes}`; a browser gets a message page for a refusal and, after a success, goes back to the
/// settings page where the stored report is shown.
fn theme_answer(c: &Ctx, world: i64, status: StatusCode, detail: &str, notes: &[theme::schema::Note]) -> Option<Response<Body>> {
    let accept = c.headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let wants_json = accept.contains("application/json") && !accept.contains("text/html");
    let ok = status.is_success();
    if wants_json {
        let body = json!({"ok": ok, "detail": detail, "notes": theme::schema::notes_value(notes)});
        return Response::builder().status(status).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway").body(Body::from(nd_render::py_dumps_compact(&body))).ok();
    }
    if ok {
        return redirect(&format!("/worlds/{world}/theme"));
    }
    let mut html = format!("<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Theme not applied</title><body style=\"font-family:system-ui,sans-serif;max-width:40rem;margin:2rem auto;padding:0 1rem;line-height:1.5\"><h1 style=\"font-size:1.3rem\">Theme not applied</h1><p>{}</p>", escape_html(detail));
    if !notes.is_empty() {
        html.push_str("<ul>");
        for n in notes {
            html.push_str(&format!("<li>{}</li>", escape_html(&n.text)));
        }
        html.push_str("</ul>");
    }
    html.push_str(&format!("<p><a href=\"/worlds/{world}/theme\">Back to the theme page</a></p>"));
    Response::builder().status(status).header(header::CONTENT_TYPE, "text/html; charset=utf-8").header("x-nd-served-by", "gateway").body(Body::from(html)).ok()
}

pub(super) fn theme_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    import_theme(c, ids, false)
}

/// `POST /worlds/{id}/theme/draft/import` (TH-12): the same reading and checking, kept as this person's draft instead of applied.
pub(super) fn theme_draft_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    import_theme(c, ids, true)
}

fn import_theme(c: &mut Ctx, ids: &[i64], draft: bool) -> Option<Response<Body>> {
    if content_type(c.headers) != "multipart/form-data" {
        return None;
    }
    let (f, files) = parse_multipart(c.headers, c.body)?;
    if f.has("file") {
        return None;
    }
    // a chosen file, or the pasted answer (an empty file field is what a browser sends when no file was chosen)
    let file = files.iter().rev().find(|p| p.name == "file");
    let pasted = f.get("text").map(str::trim).filter(|t| !t.is_empty());
    let bytes: &[u8] = match (file, pasted) {
        (Some(file), _) if !file.data.is_empty() => &file.data,
        (_, Some(text)) => text.as_bytes(),
        (Some(file), None) => &file.data,
        (None, None) => return None,
    };
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let root = uploads_root(c)?;
    let refused = |c: &Ctx, r: theme::intake::Refused| theme_answer(c, ids[0], StatusCode::BAD_REQUEST, &r.detail, &r.notes);
    // the slow part (unpacking, cleaning, decoding, converting) holds no write lock: this request runs in a read transaction until here (TH-17 g)
    let read = match theme::intake::read(bytes, f.get("font_rights") == Some("1"), &root.join("_gateway")) {
        Ok(read) => read,
        Err(r) => return refused(c, r),
    };
    c.db.execute_batch("COMMIT; BEGIN IMMEDIATE").ok()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    match theme::intake::store(&c.db, &root, ids[0], c.p.user_id, read, draft, now) {
        Ok(done) => {
            c.created.extend(done.created);
            c.removals.extend(done.removals);
            theme_answer(c, ids[0], StatusCode::OK, &done.summary, &done.notes)
        }
        Err(r) => refused(c, r),
    }
}

/// `POST /worlds/{id}/theme/draft/save` (TH-25): the editor's document becomes this person's draft. JSON `{"theme": {…}, "font_rights": bool}`; a file new to
/// the world is inline in `assets`, one it has already is `{"type": …, "stored": true}`. The answer is JSON for the page.
pub(super) fn theme_draft_save(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if content_type(c.headers) != "application/json" {
        return None;
    }
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let root = uploads_root(c)?;
    let reply = |status: StatusCode, body: Value| Response::builder().status(status).header(header::CONTENT_TYPE, "application/json").header(header::CACHE_CONTROL, "no-store").header("x-nd-served-by", "gateway").body(Body::from(body.to_string())).ok();
    let refused = |detail: &str, notes: &[theme::schema::Note]| reply(StatusCode::BAD_REQUEST, json!({"ok": false, "detail": detail, "notes": theme::schema::notes_value(notes)}));
    let Some(body) = serde_json::from_slice::<Value>(c.body).ok() else { return refused("That is not JSON.", &[]) };
    let Some(document) = body.get("theme").and_then(Value::as_object) else { return refused("`theme` must be an object.", &[]) };
    if serde_json::to_string(document).map_or(true, |t| t.len() > theme::limits::THEME_BUNDLE_MAX_BYTES) {
        return refused("That theme is too large.", &[]);
    }
    let kept = theme::editor::kept(&c.db, &root, ids[0], c.p.user_id, document);
    // the slow part (cleaning, decoding, converting) holds no write lock: this request runs in a read transaction until here
    let read = match theme::intake::read_document(document, &kept, body.get("font_rights").and_then(Value::as_bool) == Some(true)) {
        Ok(read) => read,
        Err(r) => return refused(&r.detail, &r.notes),
    };
    c.db.execute_batch("COMMIT; BEGIN IMMEDIATE").ok()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    // a later save keeps the look the draft started from, so Apply still notices a change made meanwhile; the first one takes the look the editor loaded with
    let loaded = body.get("base").and_then(Value::as_str).filter(|b| b.len() == 32 && b.bytes().all(|x| x.is_ascii_hexdigit())).map(str::to_string);
    let base = theme::draft::load(&c.db, ids[0], c.p.user_id).map(|d| d.base_hash).or(loaded);
    match theme::intake::store(&c.db, &root, ids[0], c.p.user_id, read, true, unix_now()) {
        Ok(done) => {
            c.created.extend(done.created);
            c.removals.extend(done.removals);
            if let Some(base) = base {
                theme::draft::rebase(&c.db, ids[0], c.p.user_id, &base);
            }
            let mut answer = theme::editor::saved(&c.db, ids[0], c.p.user_id)?;
            answer["detail"] = json!(done.summary);
            answer["notes"] = theme::schema::notes_value(&done.notes);
            reply(StatusCode::OK, answer)
        }
        Err(r) => refused(&r.detail, &r.notes),
    }
}

/// `POST /worlds/{id}/theme/draft/copy` (TH-09): the look of another world the person manages, files and all, as this person's draft here.
pub(super) fn theme_draft_copy(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let from: i64 = required(&f, "from")?.parse().ok()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    // the same words whether the other world does not exist or is not theirs
    if from == ids[0] || !theme::draft::manages(&c.db, from, c.p.user_id, c.p.is_gm) {
        return theme_answer(c, ids[0], StatusCode::FORBIDDEN, "You can only copy the look of another world that you manage.", &[]);
    }
    let root = uploads_root(c)?;
    let done = theme::intake::from_world(&c.db, &root, from).and_then(|read| theme::intake::store(&c.db, &root, ids[0], c.p.user_id, read, true, unix_now()));
    match done {
        Ok(done) => {
            c.created.extend(done.created);
            c.removals.extend(done.removals);
            theme_answer(c, ids[0], StatusCode::OK, &done.summary, &done.notes)
        }
        Err(r) => theme_answer(c, ids[0], StatusCode::BAD_REQUEST, &r.detail, &r.notes),
    }
}

pub(super) fn api_world_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let name = body.get("name")?.as_str()?.to_string();
    if name.trim().is_empty() {
        return None;
    }
    let slug = world_slug_base(&name);
    if let Some(id) = c.db.query_row("SELECT id FROM worlds WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).ok() {
        return json_response(&json!({"id": id, "slug": slug, "created": false}));
    }
    let desc = match body.get("description") {
        None | Some(Value::Null) => Sql::Null,
        Some(Value::String(d)) => s(d),
        _ => return None,
    };
    let accent = match body.get("accent") {
        None | Some(Value::Null) => "#b44fff".to_string(),
        Some(Value::String(a)) => {
            let a = strip(a);
            let hex = regex::Regex::new(r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").ok()?;
            if hex.is_match(&a) { a } else { "#b44fff".to_string() }
        }
        _ => return None,
    };
    let wid = orm::insert(&c.db, "worlds", &[("name", s(&name)), ("slug", s(&slug)), ("description", desc), ("accent", s(&accent))])?;
    json_response(&json!({"id": wid, "slug": slug, "created": true}))
}

pub(super) fn world_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let wid = ids[0];
    let world = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", wid)
        .map_or_else(|| None, Some)?;
    let slug = world.get("slug").and_then(|v| v.as_str()).unwrap_or("");

    let mut entities = vec![];
    let mut st = c.db.prepare_cached("SELECT id FROM entities WHERE world_id = ?1").ok()?;
    entities = st.query_map([wid], |r| r.get::<_, i64>(0)).ok()?.filter_map(|r| r.ok()).collect();
    drop(st);
    for eid in &entities {
        c.db.execute("DELETE FROM entity_notes WHERE entity_id = ?1", [eid]).ok()?;
        c.db.execute("DELETE FROM entity_links WHERE source_id = ?1 OR target_id = ?2", rusqlite::params![eid, eid]).ok()?;
        c.db.execute("DELETE FROM entity_player_access WHERE entity_id = ?1", [eid]).ok()?;
    }

    let mut schematics = vec![];
    let mut st = c.db.prepare_cached("SELECT slug, html_file, elements_json, image_url FROM schematics WHERE world_id = ?1").ok()?;
    schematics = st.query_map([wid], |r| {
        Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(),
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            r.get::<_, Option<String>>(3)?.unwrap_or_default()))
    }).ok()?.filter_map(|r| r.ok()).collect();
    drop(st);
    let uploads = uploads_root(c)?;
    for (scslug, html_file, elements_raw, image_url) in schematics {
        if !html_file.is_empty() {
            c.removals.push(uploads.join("schematics").join(&html_file));
        }
        for ext in [".webp", ".jpg", ".jpeg", ".png", ".gif", ".avif"] {
            let path = uploads.join("schematics").join(format!("{scslug}{ext}"));
            if path.exists() {
                c.removals.push(path);
            }
        }
        if let Ok(Value::Array(elements)) = serde_json::from_str::<Value>(&elements_raw) {
            for el in elements {
                if let Some(href) = el.get("href").and_then(|v| v.as_str()).filter(|h| h.starts_with("/uploads/schematics/embeds/")) {
                    let name = href.rsplit('/').next().unwrap_or("");
                    if !name.is_empty() && name != ".." && name != "." {
                        c.removals.push(uploads.join("schematics").join("embeds").join(name));
                    }
                }
            }
        }
        if !image_url.is_empty() {
            remove_upload(c, &image_url);
        }
    }

    let mut st = c.db.prepare_cached("SELECT id FROM game_sessions WHERE world_id = ?1").ok()?;
    let session_ids: Vec<i64> = st.query_map([wid], |r| r.get(0)).ok()?.filter_map(|r| r.ok()).collect();
    drop(st);
    // TH-03: the theme's pictures and drawings
    let _ = c.db.execute("DELETE FROM world_theme_assets WHERE world_id = ?1", [wid]);
    let _ = c.db.execute("DELETE FROM world_theme_history WHERE world_id = ?1", [wid]);
    let _ = c.db.execute("DELETE FROM world_theme_drafts WHERE world_id = ?1", [wid]);
    let _ = c.db.execute("DELETE FROM world_theme_report WHERE world_id = ?1", [wid]);
    c.removals.push(theme::assets::theme_dir(&uploads, wid));
    for sid in session_ids {
        c.removals.push(uploads.join("live").join(sid.to_string()));
        c.removals.push(uploads.join("session_media").join(sid.to_string()));
    }

    for (table, col) in [
        ("audio_clips", "file_url"), ("video_clips", "file_url"), ("video_clips", "poster_url"),
        ("calendar_day_icons", "image_url"), ("page_docs", "file_url"), ("map_props", "file_url"),
    ] {
        let Ok(mut st) = c.db.prepare_cached(&format!("SELECT {col} FROM {table} WHERE world_id = ?1")) else { continue };
        let urls: Vec<String> = st.query_map([wid], |r| r.get::<_, Option<String>>(0)).ok()
            .map(|rows| rows.filter_map(|r| r.ok()).flatten().filter(|u| u.starts_with("/uploads/")).collect())
            .unwrap_or_default();
        drop(st);
        for url in urls {
            remove_upload(c, &url);
        }
    }

    let mut maps = vec![];
    let data_dir = c.cfg.db_path.parent()?.join("maps");
    if let Ok(entries) = std::fs::read_dir(&data_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(raw) = std::fs::read_to_string(&path).ok() else { continue };
            let Ok(data) = serde_json::from_str::<Value>(&raw) else { continue };
            if data.get("world_id").and_then(|v| v.as_i64()) == Some(wid) {
                if let Some(slug) = path.file_stem().and_then(|s| s.to_str()) {
                    maps.push(slug.to_string());
                }
            }
        }
    }
    let data_dir = c.cfg.db_path.parent()?.join("maps");
    let map_upload_dir = uploads.join("maps");
    for map_slug in maps {
        c.removals.push(data_dir.join(format!("{map_slug}.json")));
        c.db.execute("DELETE FROM map_overlays WHERE slug = ?1", [&map_slug]).ok()?;
        for ext in [".webp", ".jpg", ".jpeg", ".png", ".gif", ".avif"] {
            let path = map_upload_dir.join(format!("{map_slug}{ext}"));
            if path.exists() {
                c.removals.push(path);
            }
        }
    }

    let mut tables = vec![];
    let mut st = c.db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'").ok()?;
    let names: Vec<String> = st.query_map([], |r| r.get(0)).ok()?.filter_map(|r| r.ok()).collect();
    drop(st);
    for table in names {
        let mut qt = c.db.prepare_cached(&format!("PRAGMA table_info({table})")).ok()?;
        let has_world = qt.query_map([], |r| r.get::<_, String>(1)).ok()
            .map(|rows| rows.filter_map(|r| r.ok()).any(|c| c == "world_id"))
            .unwrap_or(false);
        drop(qt);
        if has_world {
            tables.push(table);
        }
    }
    // a file that outlives its world stays closed to other worlds (0 is no world's id); SQLite gives a deleted world's id to the next one
    let _ = c.db.execute("UPDATE upload_owners SET world_id = 0 WHERE world_id = ?1", [wid]);
    for table in tables {
        c.db.execute(&format!("DELETE FROM main.{table} WHERE world_id = ?1"), [wid]).ok()?;
    }

    c.db.execute("DELETE FROM main.worlds WHERE id = ?1", [wid]).ok()?;
    let mut r = redirect("/worlds")?;
    r.headers_mut().append(header::SET_COOKIE, "active_world=; Max-Age=0; Path=/; SameSite=lax".parse().ok()?);
    if slug.is_empty() {
        return Some(r);
    }
    Some(r)
}

/// A world's slug from its name, ASCII only: "My World" -> "my-world", "Мой мир" -> "moy-mir", a name with no ASCII form (CJK, Arabic) -> "world-<code>"
/// where the code is stable for that name (the same name always gets the same slug).
pub(super) fn world_slug_base(name: &str) -> String {
    let slug: String = crate::textfold::ascii_fold(name).split_whitespace().collect::<Vec<_>>().join("-").replace('&', "and").chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-').collect();
    let slug = slug.trim_matches('-').to_string();
    if !slug.is_empty() {
        return slug;
    }
    // FNV-1a: stable across runs (std's hasher is not)
    let mut h: u32 = 0x811c9dc5;
    for b in name.trim().bytes() {
        h = (h ^ b as u32).wrapping_mul(0x01000193);
    }
    format!("world-{:06x}", h & 0xff_ffff)
}

/// `world_slug_base`, made unique among the worlds ("-2", "-3" ...).
pub(super) fn world_slug(db: &Connection, name: &str) -> String {
    let base = world_slug_base(name);
    let (mut slug, mut n) = (base.clone(), 2);
    while db.query_row("SELECT COUNT(*) FROM worlds WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0 {
        slug = format!("{base}-{n}");
        n += 1;
    }
    slug
}

pub(super) fn world_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let name = f.get("name")?.to_string();
    if name.trim().is_empty() {
        return None;
    }
    // the slug is ASCII (it goes in URLs and a cookie): a name in another script is transliterated, or gets a short stable code
    let slug = world_slug(&c.db, &name);
    let description = f.get("description").unwrap_or("");
    let accent = strip(f.get("accent").unwrap_or("#00f0ff"));
    let hex = regex::Regex::new(r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").ok()?;
    let accent = if hex.is_match(&accent) { accent } else { "#00f0ff".to_string() };
    let desc = if description.is_empty() { Sql::Null } else { s(description) };
    let wid = orm::insert(&c.db, "worlds", &[("name", s(&name)), ("slug", s(&slug)), ("description", desc), ("accent", s(&accent))])?;
    let preset = f.get("calendar_preset").unwrap_or("");
    if let Some(cfg) = nd_render::app::data().get("calendar_presets_world")?.as_array()?.iter().find(|p| p.get(0).and_then(|k| k.as_str()) == Some(preset)) {
        orm::insert(&c.db, "world_calendars", &[("world_id", Sql::Integer(wid)), ("config_json", s(cfg.get(1)?.as_str()?))])?;
    }
    let mut r = redirect("/worlds")?;
    r.headers_mut().insert(header::SET_COOKIE, format!("active_world={slug}; Max-Age=31536000; Path=/; SameSite=lax").parse().ok()?);
    Some(r)
}

/// A parsed overlay whose every `order` is an integer (a float is written by Python's repr: Python's)
pub(super) fn overlay_plain(v: &Value) -> bool {
    v.get("sections").and_then(|x| x.as_object()).is_none_or(|m| m.values().all(|e| e.get("order").is_none_or(|o| o.is_i64())))
}

/// `POST /worlds/<id>/rules/overlay/suggest` (app/main.py `world_rules_overlay_suggest`): a starting tabs overlay from the rules text in the
/// editor (not the stored one) - one tab per top-level heading with every heading beneath it
pub(super) fn rules_overlay_suggest(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use nd_render::rules;
    let f = c.form()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let md = nd_render::text::strip_legacy_anchors(&rules::strict_unescape(f.get("rules_md").unwrap_or(""))?);
    if strip(&md).is_empty() {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Markdown is empty — nothing to build tabs from"));
    }
    let sections = rules::split_sections_h23(&rules::render_rules_content(&md, true));
    let body: Vec<&Value> = sections.iter().filter(|s| s.get("id").and_then(|v| v.as_str()).is_some_and(|x| !x.is_empty())).collect();
    if body.is_empty() {
        return json_response(&json!({"tabs": []}));
    }
    let top = body.iter().filter_map(|s| s["level"].as_i64()).min()?;
    let mut tabs: Vec<Value> = vec![];
    for s in body {
        let id = s["id"].as_str()?;
        if tabs.is_empty() || s["level"].as_i64()? <= top {
            let title = s["title"].as_str().unwrap_or("");
            tabs.push(json!({"label": if title.is_empty() { id } else { title }, "sections": [id]}));
        } else {
            tabs.last_mut()?["sections"].as_array_mut()?.push(json!(id));
        }
    }
    json_response(&json!({"tabs": tabs}))
}


pub(super) const OLLAMA_UNSLOTH: &str = "Upload-from-PC needs the Ollama backend. With Unsloth, add the GGUF via Studio's Model Hub instead.";

/// The Ollama upload routes on the Unsloth backend (app/ai.py `import_local_gguf_model`): the file is taken and dropped again, and the import the
/// page polls ends in Studio's advice - Ollama's blob push has no equivalent there. Anything else (a real Ollama) is Python's.
/// Where the gateway can put image LoRAs for Unsloth Studio: Studio's `loras/diffusion` folder as the gateway sees it (`UNSLOTH_LORA_DIR`, a shared mount of it).
pub(crate) fn lora_dir() -> Option<std::path::PathBuf> {
    let d = std::env::var("UNSLOTH_LORA_DIR").ok().map(|d| d.trim().to_string()).filter(|d| !d.is_empty())?;
    let p = std::path::PathBuf::from(d);
    (std::fs::create_dir_all(&p).is_ok() && p.is_dir()).then_some(p)
}

pub(super) const LORA_NO_DIR: &str = "Uploading LoRAs needs the folder Unsloth Studio reads them from. Share Studio's loras/diffusion folder with this container and set UNSLOTH_LORA_DIR to where it is mounted here (for example /studio-loras). Or add a LoRA by its Hugging Face id instead.";

/// A file name Studio will list: letters, digits and . _ - only, .safetensors or .gguf; None = refused
pub(super) fn lora_file_name(filename: &str) -> Option<String> {
    let base = filename.rsplit(['/', '\\']).next()?.trim();
    let (stem, ext) = base.rsplit_once('.')?;
    let ext = ext.to_lowercase();
    if ext != "safetensors" && ext != "gguf" {
        return None;
    }
    let clean: String = stem.chars().map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') { ch } else { '_' }).collect::<String>().trim_matches('.').chars().take(80).collect();
    (!clean.is_empty()).then(|| format!("{clean}.{ext}"))
}

/// The LoRA is in place: refuse a name that is taken, write the optional sidecar (family and default strength, so Studio can filter and preset it), answer with the id.
pub(super) fn lora_place(dir: &std::path::Path, name: &str, family: &str, weight: &str, make: impl FnOnce(&std::path::Path) -> Option<()>) -> Option<Response<Body>> {
    let dest = dir.join(name);
    if dest.exists() {
        return Some(bad400("A LoRA with that name is already in Studio's folder: rename the file or remove the old one"));
    }
    make(&dest)?;
    let fam: String = family.trim().chars().filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')).take(40).collect();
    let w: f64 = weight.trim().parse().ok().filter(|w: &f64| (0.0..=2.0).contains(w)).unwrap_or(1.0);
    let stem = name.rsplit_once('.').map(|x| x.0).unwrap_or(name);
    if !fam.is_empty() && name.ends_with(".safetensors") {
        let _ = std::fs::write(dir.join(format!("{stem}.json")), json!({"kind": "diffusion-lora", "family": fam, "weight_default": w}).to_string());
    }
    json_response(&json!({"ok": true, "id": stem, "file": name, "family": fam, "weight_default": w}))
}

pub(super) fn lora_direct(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let Some(dir) = lora_dir() else { return Some(bad400(LORA_NO_DIR)) };
    let up = c.upload.as_ref()?;
    if up.files.len() != 1 || up.files[0].name != "file" {
        return None;
    }
    let Some(name) = lora_file_name(&up.files[0].filename) else { return Some(bad400("Only .safetensors or .gguf LoRA files are supported")) };
    if up.files[0].len as i64 > env_bytes("MAX_LORA_UPLOAD_BYTES", 4 * 1024 * 1024 * 1024)? {
        return Some(bad400("That LoRA file is larger than this server accepts"));
    }
    let (family, weight) = (up.form.get("family").unwrap_or("").to_string(), up.form.get("weight_default").unwrap_or("").to_string());
    let part = up.files[0].clone();
    lora_place(&dir, &name, &family, &weight, |dest| c.upload.as_ref()?.copy_part(&part, dest))
}

pub(super) fn lora_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    if lora_dir().is_none() {
        return Some(bad400(LORA_NO_DIR));
    }
    let cap = env_bytes("MAX_LORA_UPLOAD_BYTES", 4 * 1024 * 1024 * 1024)?;
    save_chunk_in(c, "lora_uploads", cap)
}

pub(super) fn lora_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let Some(dir) = lora_dir() else { return Some(bad400(LORA_NO_DIR)) };
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename")?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let (family, weight) = (f.get("family").unwrap_or("").to_string(), f.get("weight_default").unwrap_or("").to_string());
    let Some(name) = lora_file_name(&filename) else { return Some(bad400("Only .safetensors or .gguf LoRA files are supported")) };
    let (cdir, parts, size) = chunk_parts(c, "lora_uploads", &id, total)?;
    if size as i64 > env_bytes("MAX_LORA_UPLOAD_BYTES", 4 * 1024 * 1024 * 1024)? {
        return Some(bad400("That LoRA file is larger than this server accepts"));
    }
    let resp = lora_place(&dir, &name, &family, &weight, |dest| reassemble(&parts, dest));
    c.removals.push(cdir);
    resp
}

pub(super) fn ollama_gate(c: &Ctx) -> Option<()> {
    (c.p.is_gm).then_some(())
}

pub(super) fn ollama_import_start(cfg: &Config, gguf: std::path::PathBuf, name: String) -> Option<Response<Body>> {
    if py_strip_pub(&name).is_empty() {
        let id: String = (0..16).map(|_| format!("{:02x}", rand::random::<u8>())).collect();
        crate::knowledge::imports().lock().ok()?.insert(id.clone(), json!({"error": "No model name given"}));
        return json_response(&json!({"import_id": id, "status": "queued"}));
    }
    let key = std::env::var("UNSLOTH_API_KEY").unwrap_or_default();
    let has_key = !key.is_empty() || {
        let db = crate::writes::open(cfg)?;
        db.query_row("SELECT llm_api_key FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get::<_, Option<String>>(0)).ok().flatten().is_some_and(|k| !k.trim().is_empty())
    };
    if has_key {
        let id: String = (0..16).map(|_| format!("{:02x}", rand::random::<u8>())).collect();
        crate::knowledge::imports().lock().ok()?.insert(id.clone(), json!({"error": OLLAMA_UNSLOTH}));
        return json_response(&json!({"import_id": id, "status": "queued"}));
    }
    let id = crate::knowledge::start_ollama_gguf_import(std::sync::Arc::new(cfg.clone()), gguf, name);
    json_response(&json!({"import_id": id, "status": "queued"}))
}

pub(super) fn ollama_direct(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let up = c.upload.as_ref()?;
    if up.form.0.iter().any(|(k, _)| k != "model_name") || !up.form.has("model_name") || up.files.len() != 1 || up.files[0].name != "file" {
        return None;
    }
    let name = up.form.get("model_name").unwrap_or("").to_string();
    let file = up.files[0].filename.clone();
    if py_suffix_lower(&file)? != ".gguf" {
        return Some(bad400("Only .gguf files are supported"));
    }
    if up.files[0].len as i64 > env_bytes("MAX_MODEL_UPLOAD_BYTES", 80 * 1024 * 1024 * 1024)? {
        return None;
    }
    let target = uploads_root(c)?.join("ollama_models");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(format!("{}.gguf", rand::random::<u64>()));
    c.upload.as_ref()?.copy_part(&up.files[0], &dest)?;
    ollama_import_start(c.cfg, dest, name)
}

pub(super) fn ollama_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let cap = env_bytes("MAX_MODEL_UPLOAD_BYTES", 80 * 1024 * 1024 * 1024)?;
    save_chunk_in(c, "ollama_models", cap)
}

pub(super) fn ollama_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename")?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let model = f.get("model_name")?.to_string();
    if py_suffix_lower(&filename)? != ".gguf" {
        return Some(bad400("Only .gguf files are supported"));
    }
    // Python validates missing/incomplete chunks before backend-specific handling.
    let (dir, parts, size) = chunk_parts(c, "ollama_models", &id, total)?;
    if size as i64 > env_bytes("MAX_MODEL_UPLOAD_BYTES", 80 * 1024 * 1024 * 1024)? {
        return None;
    }
    let key = std::env::var("UNSLOTH_API_KEY").unwrap_or_default();
    let has_key = !key.is_empty() || {
        let db = crate::writes::open(c.cfg)?;
        db.query_row("SELECT llm_api_key FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get::<_, Option<String>>(0)).ok().flatten().is_some_and(|k| !k.trim().is_empty())
    };
    if has_key {
        let id: String = (0..16).map(|_| format!("{:02x}", rand::random::<u8>())).collect();
        crate::knowledge::imports().lock().ok()?.insert(id.clone(), json!({"error": OLLAMA_UNSLOTH}));
        c.removals.clear();
        return json_response(&json!({"import_id": id, "status": "queued"}));
    }
    let target = uploads_root(c)?.join("ollama_models");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(format!("{}.gguf", rand::random::<u64>()));
    let id = crate::knowledge::start_ollama_gguf_reassembly(
        std::sync::Arc::new(c.cfg.clone()),
        parts,
        dest,
        model,
    );
    c.removals.push(dir);
    json_response(&json!({"import_id": id, "status": "queued"}))
}

pub(super) fn rules_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let raw = strip(f.get("rules_json").unwrap_or(""));
    let rules_json = if raw.is_empty() {
        Sql::Null
    } else {
        // an overlay that does not validate is a 400 carrying the exact fault, so the GM sees the mistake while saving
        match nd_render::rules::overlay_error(Some(&raw), crate::config::python_free()) {
            Ok(None) => {}
            Ok(Some(why)) => return Some(bad400(&format!("rules_json: {why}"))),
            Err(()) => return None,
        }
        nd_render::rules::parse_overlay(Some(&raw)).ok()??;
        s(&raw)
    };
    let md = strip(f.get("rules_md").unwrap_or(""));
    orm::update(&c.db, "worlds", ids[0], &[("rules_json", rules_json), ("rules_md", if md.is_empty() { Sql::Null } else { s(&md) })])?;
    redirect("/rules")
}

pub(super) fn rules_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if content_type(c.headers) != "multipart/form-data" {
        return None;
    }
    let (f, files) = parse_multipart(c.headers, c.body)?;
    if f.has("file") {
        return None;
    }
    let file = files.iter().rev().find(|p| p.name == "file")?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    if file.data.len() as i64 > env_bytes("MAX_UPLOAD_BYTES", 20 * 1024 * 1024)? {
        return None;
    }
    let text = std::str::from_utf8(&file.data).ok().filter(|t| !t.starts_with('\u{feff}'))?;
    let Value::Object(payload) = serde_json::from_str::<Value>(text).ok()? else { return None };
    let md = strip(&theme_text(payload.get("rules_md")).ok()?);
    let overlay = if payload.contains_key("sections") || payload.contains_key("tabs") {
        Some(Value::Object(payload.clone()))
    } else {
        payload.get("rules_json").filter(|v| v.is_object()).cloned()
    };
    if md.is_empty() && overlay.is_none() {
        return None;
    }
    let mut set: Vec<(&str, Sql)> = vec![];
    if !md.is_empty() {
        set.push(("rules_md", s(&md)));
    }
    if let Some(o) = overlay {
        let parsed = nd_render::rules::parse_overlay(Some(&o.to_string())).ok()??;
        if !overlay_plain(&parsed) {
            return None;
        }
        set.push(("rules_json", s(&nd_render::py_dumps(&parsed))));
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect("/rules")
}

// ── custom kinds and nav menus (app/routers/kinds_admin.py, nav_menus_admin.py) ──

/// `re.sub(r"[^a-z0-9]+", "_", label.strip().lower()).strip("_")`, `or fallback`, first 24 characters
pub(super) fn underscore_slug(label: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for ch in strip(label).to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            gap = false;
        } else if !gap {
            out.push('_');
            gap = true;
        }
    }
    let t = out.trim_matches('_');
    take_chars(if t.is_empty() { fallback } else { t }, 24)
}

/// `datetime.now(timezone.utc).isoformat()`
pub(super) fn utc_isoformat() -> String {
    let st = orm::now_stamp().replacen(' ', "T", 1);
    let st = st.strip_suffix(".000000").map(str::to_string).unwrap_or(st);
    format!("{st}+00:00")
}

/// A form field read with `str(form.get(name, default))`
pub(super) fn form_str<'a>(f: &'a Form, name: &str, default: &'a str) -> &'a str {
    f.get(name).unwrap_or(default)
}

pub(super) fn world_row(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    row(&c.db, "SELECT * FROM worlds WHERE id = ?1", id)
}

pub(super) fn kinds_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let w = world_row(c, ids[0])?;
    let label = take_chars(&strip(form_str(&f, "label", "")), 40);
    let mut kinds = crate::idpages::load_custom_kinds(&w);
    if label.is_empty() || kinds.len() >= 25 {
        return None; // Python's 400
    }
    let base = format!("custom_{}", underscore_slug(&label, "kind"));
    let taken = |id: &str| kinds.iter().any(|k| k.get("id").and_then(|v| v.as_str()) == Some(id));
    let mut kid = base.clone();
    let mut n = 2;
    while taken(&kid) {
        kid = format!("{base}_{n}");
        n += 1;
    }
    let icon = take_chars(&strip(form_str(&f, "icon", "")), 8);
    let icon = if icon.is_empty() { "🏷".to_string() } else { icon };
    let mut subtypes: Vec<String> = vec![];
    let raw = form_str(&f, "subtypes", "");
    if !raw.is_empty() {
        for part in raw.split(',') {
            let part = take_chars(&strip(part), 40);
            if !part.is_empty() && !subtypes.contains(&part) {
                subtypes.push(part);
            }
            if subtypes.len() >= 20 {
                break;
            }
        }
    }
    kinds.push(json!({"id": kid, "label": label, "icon": icon, "subtypes": subtypes, "created_at": utc_isoformat()}));
    orm::update(&c.db, "worlds", ids[0], &[("custom_kinds_json", s(&nd_render::py_dumps(&Value::Array(kinds))))])?;
    redirect(&format!("/worlds/{}/kinds/edit", ids[0]))
}

/// `str(v)` of a posted kind field: a string, or the default when missing; anything else (Python's repr) is not ported
pub(super) fn posted_str(item: &Map<String, Value>, key: &str) -> Option<String> {
    match item.get(key) {
        None => Some(String::new()),
        Some(Value::String(t)) => Some(t.clone()),
        Some(_) => None,
    }
}

pub(super) fn kinds_save(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let w = world_row(c, ids[0])?;
    let raw = form_str(&f, "custom_kinds_json", "[]");
    let raw = if raw.is_empty() { "[]" } else { raw };
    let posted = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        Ok(_) => vec![],
        // text serde refuses may be JSON to Python (NaN, Infinity): Python's
        Err(_) => return None,
    };
    let stored = crate::idpages::load_custom_kinds(&w);
    let mut out = vec![];
    let mut seen: Vec<String> = vec![];
    for item in posted.iter().take(25) {
        let Some(item) = item.as_object() else { continue };
        let kid = match item.get("id") {
            Some(Value::String(k)) => k.clone(),
            Some(Value::Array(_)) | Some(Value::Object(_)) => return None, // unhashable: Python's 500
            _ => continue,
        };
        let Some(original) = stored.iter().find(|k| k.get("id").and_then(|v| v.as_str()) == Some(kid.as_str())) else { continue };
        if seen.contains(&kid) {
            continue;
        }
        seen.push(kid.clone());
        let label = take_chars(&strip(&posted_str(item, "label")?), 40);
        let label = if label.is_empty() { original.get("label")?.clone() } else { Value::String(label) };
        let icon = take_chars(&strip(&posted_str(item, "icon")?), 8);
        let icon = if icon.is_empty() { "🏷".to_string() } else { icon };
        let subtypes = match item.get("subtypes") {
            Some(Value::Array(a)) => {
                let mut v = vec![];
                for x in a {
                    let t = strip(x.as_str()?);
                    if !t.is_empty() {
                        v.push(Value::String(take_chars(&t, 40)));
                    }
                }
                v.truncate(20);
                Value::Array(v)
            }
            _ => original.get("subtypes")?.clone(),
        };
        out.push(json!({"id": kid, "label": label, "icon": icon, "subtypes": subtypes, "created_at": original.get("created_at")?}));
    }
    orm::update(&c.db, "worlds", ids[0], &[("custom_kinds_json", s(&nd_render::py_dumps(&Value::Array(out))))])?;
    redirect(&format!("/worlds/{}/kinds/edit?saved=1", ids[0]))
}

pub(super) fn kinds_delete(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (wid, kid) = key.split_once('/')?;
    let wid: i64 = wid.parse().ok()?;
    let w = world_row(c, wid)?;
    let kinds = crate::idpages::load_custom_kinds(&w);
    if !kinds.iter().any(|k| k.get("id").and_then(|v| v.as_str()) == Some(kid)) {
        return None;
    }
    let in_use: i64 = c.db.query_row("SELECT COUNT(*) FROM entities WHERE world_id = ?1 AND kind = ?2", rusqlite::params![wid, kid], |r| r.get(0)).ok()?;
    if in_use > 0 {
        return None;
    }
    let rest: Vec<Value> = kinds.into_iter().filter(|k| k.get("id").and_then(|v| v.as_str()) != Some(kid)).collect();
    orm::update(&c.db, "worlds", wid, &[("custom_kinds_json", s(&nd_render::py_dumps(&Value::Array(rest))))])?;
    redirect(&format!("/worlds/{wid}/kinds/edit"))
}

/// `deps.sanitize_section_access`: every section id of the world with both roles' levels (Python walks a set: its key order varies
/// from one process to the next, so the order here is the sorted one)
pub(super) fn sanitize_section_access(raw: &str, w: &Map<String, Value>) -> Option<String> {
    let data = if raw.is_empty() {
        Map::new()
    } else {
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(o)) => o,
            Ok(_) => Map::new(),
            Err(_) => return None,
        }
    };
    let kinds = nd_perm::sections::effective_kinds(w.get("custom_kinds_json").and_then(|v| v.as_str()))?;
    let mut sids: Vec<String> = nd_perm::sections::SECTION_PERMISSION_IDS.iter().map(|x| x.to_string()).collect();
    sids.extend(kinds.iter().map(|k| format!("kind_{k}")));
    sids.sort();
    sids.dedup();
    let mut out = Map::new();
    for sid in sids {
        let entry = data.get(&sid).and_then(|e| e.as_object());
        let mut levels = Map::new();
        for role in ["player", "assistant"] {
            let val = match entry.and_then(|e| e.get(role)).and_then(|v| v.as_str()) {
                Some("read") => "read",
                Some("edit") => "edit",
                _ => "none",
            };
            levels.insert(role.into(), json!(nd_perm::sections::floor(&sid, role, val)));
        }
        out.insert(sid, Value::Object(levels));
    }
    Some(nd_render::py_dumps(&Value::Object(out)))
}

pub(super) fn nav_menus_save(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let w = world_row(c, ids[0])?;
    let catalog = nd_render::app::build_catalog(Some(&w))?;
    let known = |id: &str| catalog.iter().any(|it| it.get("id").and_then(|v| v.as_str()) == Some(id));
    let raw = form_str(&f, "nav_menus_json", "[]");
    let raw = if raw.is_empty() { "[]" } else { raw };
    let data = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        Ok(_) => vec![],
        Err(_) => return None,
    };
    let mut out = vec![];
    let mut seen_ids: Vec<String> = vec![];
    let mut seen_items: Vec<String> = vec![];
    for m in data.iter().take(12) {
        let Some(m) = m.as_object() else { continue };
        let label = take_chars(&strip(&posted_str(m, "label")?), 40);
        if label.is_empty() {
            continue;
        }
        let icon = take_chars(&strip(&posted_str(m, "icon")?), 8);
        let icon = if icon.is_empty() { "🗂".to_string() } else { icon };
        let mid = match m.get("id") {
            Some(Value::String(x)) if !x.is_empty() && !seen_ids.contains(x) => x.clone(),
            _ => {
                let base = format!("menu_{}", underscore_slug(&label, "menu"));
                let (mut mid, mut n) = (base.clone(), 2);
                while seen_ids.contains(&mid) {
                    mid = format!("{base}_{n}");
                    n += 1;
                }
                mid
            }
        };
        seen_ids.push(mid.clone());
        let mut items = vec![];
        if let Some(Value::Array(raw_items)) = m.get("item_ids") {
            for iid in raw_items {
                if let Value::String(iid) = iid {
                    if known(iid) && !seen_items.contains(iid) {
                        items.push(json!(iid));
                        seen_items.push(iid.clone());
                    }
                }
            }
        }
        out.push(json!({"id": mid, "label": label, "icon": icon, "item_ids": items}));
    }
    let mut set: Vec<(&str, Sql)> = vec![("nav_menus_json", s(&nd_render::py_dumps(&Value::Array(out))))];
    if f.has("section_access_json") {
        set.push(("section_access_json", s(&sanitize_section_access(form_str(&f, "section_access_json", "{}"), &w)?)));
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect("/settings?tab=navigation")
}

// ── AI instructions (app/routers/ai_instructions.py): stored settings, no AI call ──

pub(super) fn ai_instruction_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if content_type(c.headers) != "multipart/form-data" {
        return None;
    }
    let (f, files) = parse_multipart(c.headers, c.body)?;
    if f.has("file") || c.world_id()? != ids[0] {
        return None;
    }
    let file = files.iter().rev().find(|p| p.name == "file")?;
    let ext = py_suffix_lower(&file.filename)?;
    if ![".md", ".markdown", ".txt"].contains(&ext.as_str()) || file.data.len() > 200 * 1024 {
        return None; // Python's 400 / 413
    }
    let content = strip(&String::from_utf8_lossy(&file.data));
    if !content.is_empty() {
        let title = strip(f.get("title").unwrap_or(""));
        let title = if !title.is_empty() {
            title
        } else {
            let (stem, _) = py_path_parts(&file.filename)?;
            if stem.is_empty() { "Untitled".to_string() } else { stem }
        };
        orm::insert(&c.db, "ai_instructions", &[("world_id", Sql::Integer(ids[0])), ("title", s(&title)), ("content", s(&content)),
            ("enabled", Sql::Integer(1)), ("applies_to_players", Sql::Integer(flag_param(&f, "applies_to_players")))])?;
    }
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

pub(super) fn ai_instruction_flip(c: &mut Ctx, ids: &[i64], col: &str) -> Option<Response<Body>> {
    if let Some(r) = row(&c.db, "SELECT * FROM ai_instructions WHERE id = ?1", ids[1]) {
        if r.get("world_id").and_then(|v| v.as_i64()) == Some(ids[0]) {
            let on = py_truthy(r.get(col));
            orm::update(&c.db, "ai_instructions", ids[1], &[(col, Sql::Integer(!on as i64))])?;
        }
    }
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

pub(super) fn ai_instruction_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    ai_instruction_flip(c, ids, "enabled")
}

pub(super) fn ai_instruction_toggle_players(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    ai_instruction_flip(c, ids, "applies_to_players")
}

pub(super) fn ai_instruction_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    c.db.execute("DELETE FROM ai_instructions WHERE id = ?1 AND world_id = ?2", [ids[1], ids[0]]).ok()?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

// ── the bundled race / profession catalogs (app/routers/races.py, professions.py `*_add_builtin`) ──

pub(super) fn builtin(kind: &str) -> Option<&'static Vec<Value>> {
    nd_render::app::data().get(if kind == "race" { "builtin_races" } else { "builtin_professions" })?.as_array()
}

pub(super) fn or_null(v: Option<&Value>) -> Sql {
    match v.and_then(|x| x.as_str()) {
        Some(t) if !t.is_empty() => s(t),
        _ => Sql::Null,
    }
}

/// The world's entity of this kind named like the catalog entry, adding it when missing: (entity id, added)
pub(super) fn builtin_entity(c: &Ctx, wid: i64, kind: &str, e: &Value) -> Option<(i64, bool)> {
    let name = e.get("name")?.as_str()?;
    let found: Option<i64> = c.db.query_row("SELECT id FROM entities WHERE world_id = ?1 AND kind = ?2 AND name = ?3 ORDER BY id LIMIT 1",
        rusqlite::params![wid, kind, name], |r| r.get(0)).ok();
    if let Some(id) = found {
        return Some((id, false));
    }
    let id = orm::insert(&c.db, "entities", &[("world_id", Sql::Integer(wid)), ("kind", s(kind)), ("subtype", s(e.get("tier")?.as_str()?)),
        ("name", s(name)), ("summary", or_null(e.get("summary"))), ("body", or_null(e.get("raw"))), ("image_url", or_null(e.get("image_url")))])?;
    Some((id, true))
}

pub(super) fn add_builtin(c: &mut Ctx, kind: &str) -> Option<Response<Body>> {
    let wid = c.world_id()?;
    let payload = c.json()?;
    let (slug, tier) = (payload.get("slug").and_then(|v| v.as_str())?, payload.get("tier").and_then(|v| v.as_str())?);
    let e = builtin(kind)?.iter().find(|e| e.get("slug").and_then(|v| v.as_str()) == Some(slug) && e.get("tier").and_then(|v| v.as_str()) == Some(tier))?;
    let (id, _) = builtin_entity(c, wid, kind, e)?;
    if kind != "race" {
        return json_response(&json!({"ok": true}));
    }
    let ent = row(&c.db, "SELECT * FROM entities WHERE id = ?1", id)?;
    let text = |k: &str| ent.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let tier = Some(text("subtype")).filter(|t| !t.is_empty()).unwrap_or_else(|| "standard".into());
    let body = text("body");
    // markdown2's HTML for the catalog text (scripts/gen_rust_data.py); a body edited since: Python's
    let body_html = if body.is_empty() { "" } else if Some(body.as_str()) == e.get("raw").and_then(|v| v.as_str()) { e.get("raw_html")?.as_str()? } else { return None };
    json_response(&json!({"ok": true, "entity": {"id": id, "name": text("name"), "tier": tier, "image_url": text("image_url"), "summary": text("summary"),
        "body_html": body_html}}))
}

pub(super) fn add_all_builtin(c: &mut Ctx, kind: &str, back: &str) -> Option<Response<Body>> {
    let wid = c.world_id()?;
    let mut added = 0;
    for e in builtin(kind)? {
        added += builtin_entity(c, wid, kind, e)?.1 as i64;
    }
    redirect(&format!("{back}?added={added}"))
}

pub(super) fn race_add_builtin(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    add_builtin(c, "race")
}

pub(super) fn profession_add_builtin(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    add_builtin(c, "profession")
}

pub(super) fn race_add_all_builtin(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    add_all_builtin(c, "race", "/races")
}

pub(super) fn profession_add_all_builtin(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    add_all_builtin(c, "profession", "/professions")
}
