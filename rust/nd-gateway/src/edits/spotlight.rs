//! the spotlight (gallery.py image_spotlight_send / _clear, main.py api_spotlight)
use super::*;

// ── the spotlight (gallery.py image_spotlight_send / _clear, main.py api_spotlight) ──
// Python keeps a 2-second in-process cache of GET /api/spotlight that its own writes clear; with the gateway answering that GET as
// well, a spotlight the gateway writes is seen at once.

pub(super) fn spotlight_state(c: &mut Ctx, _: &str) -> Option<Response<Body>> {
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", c.world_id()?)?;
    let num = |k: &str| w.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    let val = |k: &str| w.get(k).cloned().unwrap_or(Value::Null);
    json_response(&json!({"version": num("spotlight_version"), "image_url": val("spotlight_image_url"), "label": val("spotlight_label"),
        "audio_version": num("now_playing_version"), "audio_url": val("now_playing_url"), "audio_label": val("now_playing_label"),
        "audio_loop": py_truthy(w.get("now_playing_loop"))}))
}

/// `live.signal_all("spot")`: open pages fetch the spotlight again
pub(super) fn signal_spot(c: &Ctx) -> Option<()> {
    c.db.execute("INSERT INTO shared_state (key, n) VALUES ('sigall:spot', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1", []).ok().map(|_| ())
}

pub(super) fn spotlight_send(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let b = c.json()?;
    let url = b.get("url").and_then(|u| u.as_str()).filter(|u| !u.is_empty())?.to_string();
    let entries = crate::gallery::all_world_image_urls(&c.db, wid)?;
    let Some((url, name)) = crate::gallery::resolve_sendable_image(&c.db, wid, &url, &entries)? else {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Image not found"));
    };
    // a picture known only by the name of an entry the players cannot see goes without a caption
    let hidden = c.db.query_row("SELECT 1 FROM entities WHERE world_id = ?1 AND COALESCE(visible_to_players, 0) = 0 AND ?2 IN (name, name || ' (media)', name || ' (note)') LIMIT 1",
        rusqlite::params![wid, name], |_| Ok(())).is_ok();
    let known = if hidden { String::new() } else { take_chars(&name, 256) };
    // what the GM typed to go with the picture is what the players read under it; else the name the gallery knows it by
    let typed = match b.get("label") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => py_strip_pub(t),
        _ => return None,
    };
    let label = if typed.is_empty() { known } else { take_chars(&typed, 600) };
    let w = row(&c.db, "SELECT spotlight_version FROM worlds WHERE id = ?1", wid)?;
    let version = w.get("spotlight_version").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
    orm::update(&c.db, "worlds", wid, &[("spotlight_image_url", s(&url)), ("spotlight_label", s(&label)), ("spotlight_version", Sql::Integer(version))])?;
    let last: Option<String> = c.db.query_row("SELECT url FROM world_handouts WHERE world_id = ?1 ORDER BY id DESC LIMIT 1", [wid], |r| r.get(0)).ok();
    if last.as_deref() != Some(url.as_str()) && !crate::gallery::is_video_url(&url) {
        orm::insert(&c.db, "world_handouts", &[("world_id", Sql::Integer(wid)), ("url", s(&url)), ("label", s(&take_chars(&label, 256)))])?;
    }
    signal_spot(c)?;
    json_response(&json!({"ok": true, "version": version}))
}

pub(super) fn spotlight_clear(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let w = row(&c.db, "SELECT spotlight_version FROM worlds WHERE id = ?1", wid)?;
    let version = w.get("spotlight_version").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
    orm::update(&c.db, "worlds", wid, &[("spotlight_image_url", Sql::Null), ("spotlight_label", Sql::Null), ("spotlight_version", Sql::Integer(version))])?;
    signal_spot(c)?;
    json_response(&json!({"ok": true, "version": version}))
}
