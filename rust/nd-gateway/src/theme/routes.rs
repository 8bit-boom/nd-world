//! `GET /worlds/{id}/theme.css` (TH-04): the compiled style sheet of a world's theme, for anyone who may use that world.
//! `GET /worlds/{id}/theme/export.json` (TH-05): the theme as a shareable file, pictures inline, for a theme manager only.
//! `GET /worlds/{id}/theme/export.ndtheme` (TH-09): the same as a bundle, pictures and fonts as files.
//! `GET /worlds/{id}/theme/palette.json` (TH-24): a palette from `seed`, `base` and `feel`, or three seed colours from a `picture` of this world (or from a `sample` of its pixels, TH-25; theme
//! manager only).
//! `GET /worlds/{id}/theme/editor.json` (TH-25): the draft (or the live theme) as the editor's document, with what it can choose from (theme manager only).

use super::{compile, limits::THEME_CACHE_ENTRIES, schema};
use crate::Config;
use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use serde_json::Value;
use std::sync::{Arc, Mutex, OnceLock};

fn world_of(path: &str) -> Option<i64> {
    let id = path.strip_prefix("/worlds/")?.strip_suffix("/theme.css")?;
    (!id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.parse().ok()).flatten()
}

/// The world of an export address, and whether it asks for the bundle.
fn export_world_of(path: &str) -> Option<(i64, bool)> {
    let rest = path.strip_prefix("/worlds/")?;
    let (id, bundle) = match rest.strip_suffix("/theme/export.json") {
        Some(id) => (id, false),
        None => (rest.strip_suffix("/theme/export.ndtheme")?, true),
    };
    (!id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.parse().ok()).flatten().map(|id| (id, bundle))
}

fn editor_world_of(path: &str) -> Option<i64> {
    let id = path.strip_prefix("/worlds/")?.strip_suffix("/theme/editor.json")?;
    (!id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.parse().ok()).flatten()
}

/// `(world, look)` of a ready-made look's download address.
fn gallery_of(path: &str) -> Option<(i64, &str)> {
    let (id, look) = path.strip_prefix("/worlds/")?.strip_suffix(".json")?.split_once("/theme/gallery/")?;
    (!id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.parse().ok()).flatten().map(|id| (id, look))
}

fn palette_world_of(path: &str) -> Option<i64> {
    let id = path.strip_prefix("/worlds/")?.strip_suffix("/theme/palette.json")?;
    (!id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.parse().ok()).flatten()
}

pub fn handles(method: &Method, path: &str) -> bool {
    (method == Method::GET || method == Method::HEAD) && (world_of(path).is_some() || export_world_of(path).is_some() || palette_world_of(path).is_some() || editor_world_of(path).is_some() || gallery_of(path).is_some())
}

fn json_reply(status: StatusCode, body: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header("x-nd-served-by", "gateway")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// Whether this address is a picture of this world: one its content shows (the gallery's list), its home background, or one of its theme's files.
fn picture_of_world(db: &rusqlite::Connection, world: i64, url: &str) -> bool {
    if url.strip_prefix("/uploads/themes/").is_some_and(|r| r.starts_with(&format!("{world}/"))) {
        return schema::is_stored_url(url);
    }
    let home: Option<String> = db.query_row("SELECT home_background_url FROM worlds WHERE id = ?1", [world], |r| r.get(0)).ok().flatten();
    home.as_deref() == Some(url) || crate::gallery::discover(db, world).is_some_and(|all| all.iter().any(|i| i.get("url").and_then(Value::as_str) == Some(url)))
}

/// TH-25: what the editor on the theme page starts from (theme manager only).
fn editor(cfg: &Config, wanted: i64, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, method: &str) -> Response<Body> {
    let refuse = |status: StatusCode, detail: &str| json_reply(status, &serde_json::json!({"ok": false, "detail": detail}));
    let Some(db) = crate::writes::open(cfg) else { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable") };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let Some(p) = crate::layout::build(&db, cfg, method, uri, headers, now) else { return refuse(StatusCode::FORBIDDEN, "Only the site GM or the world's owner may use this.") };
    if !super::draft::manages(&db, wanted, p.user_id, p.is_gm) {
        return refuse(StatusCode::FORBIDDEN, "Only the site GM or the world's owner may use this.");
    }
    match super::editor::data(cfg, &db, wanted, p.user_id) {
        Some(d) => json_reply(StatusCode::OK, &d),
        None => refuse(StatusCode::NOT_FOUND, "No such world."),
    }
}

/// TH-13: a ready-made look as a file (theme manager only).
fn gallery(cfg: &Config, wanted: i64, look: &str, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, method: &str) -> Response<Body> {
    let Some(db) = crate::writes::open(cfg) else { return plain(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable") };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let allowed = crate::layout::build(&db, cfg, method, uri, headers, now).is_some_and(|p| super::draft::manages(&db, wanted, p.user_id, p.is_gm));
    if !allowed {
        return plain(StatusCode::FORBIDDEN, "Only the site GM or the world's owner may use this.");
    }
    if db.query_row("SELECT 1 FROM worlds WHERE id = ?1", [wanted], |_| Ok(())).is_err() {
        return plain(StatusCode::NOT_FOUND, "No such world.");
    }
    match super::gallery::bytes(cfg, look) {
        Some(bytes) => download("application/json; charset=utf-8", &format!("{look}.json"), Body::from(bytes)),
        None => plain(StatusCode::NOT_FOUND, "No such look."),
    }
}

/// TH-24: a palette from one colour, or seed colours from a picture of this world.
fn palette(cfg: &Config, wanted: i64, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, method: &str) -> Response<Body> {
    let refuse = |status: StatusCode, detail: &str| json_reply(status, &serde_json::json!({"ok": false, "detail": detail}));
    let Some(db) = crate::writes::open(cfg) else { return refuse(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable") };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let Some(p) = crate::layout::build(&db, cfg, method, uri, headers, now) else { return refuse(StatusCode::FORBIDDEN, "Only the site GM or the world's owner may use this.") };
    if !super::draft::manages(&db, wanted, p.user_id, p.is_gm) {
        return refuse(StatusCode::FORBIDDEN, "Only the site GM or the world's owner may use this.");
    }
    if db.query_row("SELECT 1 FROM worlds WHERE id = ?1", [wanted], |_| Ok(())).is_err() {
        return refuse(StatusCode::NOT_FOUND, "No such world.");
    }
    let q = |k: &str| crate::pages::query_param(uri, k).filter(|v| !v.is_empty());
    if let Some(url) = q("picture") {
        if !picture_of_world(&db, wanted, &url) {
            return refuse(StatusCode::NOT_FOUND, "That is not a picture of this world.");
        }
        let uploads = cfg.db_path.parent().map(|d| d.join("uploads")).unwrap_or_default();
        let file = url.strip_prefix("/uploads/").filter(|r| !r.contains("..")).map(|r| uploads.join(r));
        let bytes = file.filter(|f| f.metadata().is_ok_and(|m| m.is_file() && m.len() <= super::limits::PALETTE_PICTURE_MAX_BYTES)).and_then(|f| std::fs::read(f).ok());
        let Some(seeds) = bytes.and_then(|b| super::palette::seeds_from_picture(&b)) else { return refuse(StatusCode::UNPROCESSABLE_ENTITY, "That picture could not be read.") };
        return json_reply(StatusCode::OK, &serde_json::json!({"ok": true, "seeds": seeds}));
    }
    if let Some(sample) = q("sample") {
        let Some(seeds) = super::palette::seeds_from_sample(&sample) else { return refuse(StatusCode::BAD_REQUEST, "`sample` is pixels as rrggbb, at most 64 by 64.") };
        return json_reply(StatusCode::OK, &serde_json::json!({"ok": true, "seeds": seeds}));
    }
    let Some(seed) = q("seed").and_then(|s| super::contrast::parse_hex(&s)) else { return refuse(StatusCode::BAD_REQUEST, "Give `seed` (a colour such as #c43a2e) or `picture`.") };
    let base = q("base").unwrap_or_else(|| "dark".into());
    let feel = q("feel");
    if !super::palette::BASES.contains(&base.as_str()) || feel.as_deref().is_some_and(|f| !super::palette::FEELS.contains(&f)) {
        return refuse(StatusCode::BAD_REQUEST, "`base` is dark or light; `feel` is muted, vivid, warm, cold or mono.");
    }
    let made = super::palette::make(seed, base == "light", feel.as_deref().and_then(super::palette::Feel::from_word));
    let colours: serde_json::Map<String, Value> = made.into_iter().map(|(k, v)| (k.to_string(), Value::String(v))).collect();
    json_reply(StatusCode::OK, &serde_json::json!({"ok": true, "palette": colours}))
}

fn cache() -> &'static Mutex<Vec<(String, String)>> {
    static C: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn reply(status: StatusCode, css: String, cache_control: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/css; charset=utf-8")
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header("x-nd-served-by", "gateway")
        .body(Body::from(css))
        .unwrap()
}

/// The style sheet text and its hash for a stored theme row (cached by world and hash).
pub fn sheet(world_id: i64, stored_text: &str, accent: &str, gm_side: bool) -> Option<(String, String)> {
    let Value::Object(stored) = serde_json::from_str::<Value>(stored_text).ok()? else { return None };
    let hash = compile::hash_of(&nd_render::py_dumps(&Value::Object(stored.clone())), accent, gm_side);
    let key = format!("{world_id}:{hash}:{}", if gm_side { "g" } else { "p" });
    if let Some((_, css)) = cache().lock().ok()?.iter().find(|(k, _)| *k == key) {
        return Some((hash, css.clone()));
    }
    let css = compiled(&stored, accent, gm_side);
    let mut c = cache().lock().ok()?;
    // one sheet per side and world: an older version of either goes
    c.retain(|(k, _)| !k.starts_with(&format!("{world_id}:")) || k.ends_with(if gm_side { ":p" } else { ":g" }));
    c.push((key, css.clone()));
    while c.len() > THEME_CACHE_ENTRIES {
        c.remove(0);
    }
    Some((hash, css))
}

fn compiled(stored: &serde_json::Map<String, Value>, accent: &str, gm_side: bool) -> String {
    let (theme, _) = schema::parse(stored, schema::Source::Stored);
    let mut css = compile::compile_for(&theme, accent, gm_side);
    // TH-22: while a mood is on, the page's colours ride in the sheet too
    if stored.contains_key(super::moods::MOOD_ON) {
        css.push_str(&super::moods::colour_css(stored, accent));
    }
    css
}

/// The sheet of this person's own draft (TH-12), for a theme manager only; never cached, so it cannot push the live sheet out of the cache.
fn draft_sheet(cfg: &Config, wanted: i64, p: &crate::layout::PageCtx, live_accent: &str) -> Option<String> {
    let db = crate::writes::open(cfg)?;
    if !super::draft::manages(&db, wanted, p.user_id, p.is_gm) {
        return None;
    }
    let d = super::draft::load(&db, wanted, p.user_id)?;
    let Value::Object(stored) = serde_json::from_str::<Value>(&d.theme_json).ok()? else { return None };
    Some(compiled(&stored, d.accent.as_deref().unwrap_or(live_accent), true))
}

fn plain(status: StatusCode, text: &str) -> Response<Body> {
    Response::builder().status(status).header(header::CONTENT_TYPE, "text/plain; charset=utf-8").header(header::CACHE_CONTROL, "no-store").body(Body::from(text.to_string())).unwrap()
}

/// The export file of a world's theme (theme manager only: the site GM, or that world's owner).
fn export(cfg: &Config, wanted: i64, as_bundle: bool, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, method: &str) -> Response<Body> {
    let Some(db) = crate::writes::open(cfg) else { return plain(StatusCode::INTERNAL_SERVER_ERROR, "database unavailable") };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let Some(p) = crate::layout::build(&db, cfg, method, uri, headers, now) else { return plain(StatusCode::FORBIDDEN, "Only the site GM or the world's owner may export its theme.") };
    let is_owner = db.query_row("SELECT role FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", rusqlite::params![wanted, p.user_id], |r| r.get::<_, String>(0)).is_ok_and(|r| r == "owner");
    if !(p.is_gm || is_owner) {
        return plain(StatusCode::FORBIDDEN, "Only the site GM or the world's owner may export its theme.");
    }
    let row: Option<(Option<String>, Option<String>, String)> = db.query_row("SELECT theme_json, accent, slug FROM worlds WHERE id = ?1", [wanted], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default()))).ok();
    let Some((Some(text), accent, slug)) = row.filter(|(t, _, _)| t.as_deref().is_some_and(|t| !t.trim().is_empty())) else { return plain(StatusCode::NOT_FOUND, "This world has no theme to export.") };
    let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(&text) else { return plain(StatusCode::NOT_FOUND, "This world has no theme to export.") };
    let (theme, _) = schema::parse(&stored, schema::Source::Stored);
    let uploads = cfg.db_path.parent().map(|d| d.join("uploads")).unwrap_or_default();
    let name: String = slug.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(60).collect();
    let name = if name.is_empty() { "world".to_string() } else { name };
    if as_bundle {
        return match super::bundle::of_stored(&stored, accent.as_deref(), &uploads, now) {
            Ok(bytes) => download("application/zip", &format!("{name}.ndtheme"), Body::from(bytes)),
            Err(why) => plain(StatusCode::PAYLOAD_TOO_LARGE, &why),
        };
    }
    let inline = |src: &schema::AssetSrc| -> Option<Value> {
        let schema::AssetSrc::Stored { kind, url, .. } = src else { return None };
        let file = uploads.join(url.strip_prefix("/uploads/")?);
        let bytes = std::fs::read(file).ok()?;
        if kind == "svg" {
            Some(serde_json::json!({"type": "svg", "svg": String::from_utf8(bytes).ok()?}))
        } else {
            use base64::Engine;
            Some(serde_json::json!({"type": if kind == "font" { "font" } else { "image" }, "data": base64::engine::general_purpose::STANDARD.encode(bytes)}))
        }
    };
    let file = theme.to_file(accent.as_deref(), &inline);
    let body = serde_json::to_string_pretty(&Value::Object(file)).unwrap_or_default() + "\n";
    if body.len() > super::limits::THEME_JSON_MAX_BYTES {
        return plain(StatusCode::PAYLOAD_TOO_LARGE, "This theme is too big to export as one JSON file. Use the bundle (.ndtheme) instead.");
    }
    download("application/json; charset=utf-8", &format!("{name}-theme.json"), Body::from(body))
}

fn download(content_type: &str, file_name: &str, body: Body) -> Response<Body> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file_name}\""))
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header("x-nd-served-by", "gateway")
        .body(body)
        .unwrap()
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let (uri, headers, method) = (req.uri().clone(), req.headers().clone(), req.method().clone());
    if let Some((wanted, as_bundle)) = export_world_of(uri.path()) {
        let m = method.as_str().to_string();
        return tokio::task::spawn_blocking(move || export(&cfg, wanted, as_bundle, &uri, &headers, &m)).await.ok();
    }
    if let Some((wanted, look)) = gallery_of(uri.path()) {
        let (look, m) = (look.to_string(), method.as_str().to_string());
        return tokio::task::spawn_blocking(move || gallery(&cfg, wanted, &look, &uri, &headers, &m)).await.ok();
    }
    if let Some(wanted) = editor_world_of(uri.path()) {
        let m = method.as_str().to_string();
        return tokio::task::spawn_blocking(move || editor(&cfg, wanted, &uri, &headers, &m)).await.ok();
    }
    if let Some(wanted) = palette_world_of(uri.path()) {
        let m = method.as_str().to_string();
        return tokio::task::spawn_blocking(move || palette(&cfg, wanted, &uri, &headers, &m)).await.ok();
    }
    let wanted = world_of(uri.path())?;
    let asked = crate::pages::query_param(&uri, "v").unwrap_or_default();
    let draft = crate::pages::query_param(&uri, "draft").as_deref() == Some("1");
    let surface = crate::pages::query_param(&uri, "surface").and_then(|s| super::display::SHEETS.iter().copied().find(|x| *x == s));
    let answer = tokio::task::spawn_blocking(move || {
        let db = crate::writes::open(&cfg)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &cfg, method.as_str(), &uri, &headers, now);
        let Some(p) = p else { return Some((StatusCode::UNAUTHORIZED, String::new(), "no-store".to_string())) };
        let worlds = p.ctx.get("worlds").and_then(Value::as_array).cloned().unwrap_or_default();
        let row = worlds.iter().find(|w| w.get("id").and_then(Value::as_i64) == Some(wanted));
        if draft {
            let accent = row.and_then(|w| w.get("accent")).and_then(Value::as_str).unwrap_or("");
            if let Some(css) = row.and_then(|_| draft_sheet(&cfg, wanted, &p, accent)) {
                return Some((StatusCode::OK, css, "no-store".to_string()));
            }
        }
        let text = row.and_then(|w| w.get("theme_json")).and_then(Value::as_str).filter(|t| !t.is_empty());
        let Some(text) = text else { return Some((StatusCode::NOT_FOUND, String::new(), "no-store".to_string())) };
        // TH-22: the mood that is on (laid over by `layout`) has its own accent
        let accent = row.and_then(|w| w.get("theme_accent").or_else(|| w.get("accent"))).and_then(Value::as_str).unwrap_or("");
        // TH-10: a player's sheet leaves the GM's surface out
        let role: Option<String> = crate::writes::open(&cfg).and_then(|db| db.query_row("SELECT role FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", rusqlite::params![wanted, p.user_id], |r| r.get(0)).ok());
        let gm_side = p.is_gm || matches!(role.as_deref(), Some("assistant" | "owner"));
        // TH-23: the second screen's and the handouts' own sheets, for the GM's side
        if let Some(which) = surface {
            let Value::Object(stored) = serde_json::from_str::<Value>(text).ok()? else { return Some((StatusCode::NOT_FOUND, String::new(), "no-store".to_string())) };
            let theme = schema::parse(&stored, schema::Source::Stored).0;
            let Some(css) = super::display::css(&theme, accent, which).filter(|_| gm_side) else { return Some((StatusCode::NOT_FOUND, String::new(), "no-store".to_string())) };
            let hash = compile::hash_of(&nd_render::py_dumps(&Value::Object(stored)), accent, true);
            let cc = if asked == hash { "private, max-age=31536000, immutable" } else { "no-cache" };
            return Some((StatusCode::OK, css, cc.to_string()));
        }
        let Some((hash, css)) = sheet(wanted, text, accent, gm_side) else { return Some((StatusCode::NOT_FOUND, String::new(), "no-store".to_string())) };
        let cc = if asked == hash { "private, max-age=31536000, immutable" } else { "no-cache" };
        Some((StatusCode::OK, css, cc.to_string()))
    })
    .await
    .ok()??;
    Some(reply(answer.0, answer.1, &answer.2))
}
