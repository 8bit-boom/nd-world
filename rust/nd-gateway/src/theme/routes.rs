//! `GET /worlds/{id}/theme.css` (TH-04): the compiled style sheet of a world's theme, for anyone who may use that world.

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

pub fn handles(method: &Method, path: &str) -> bool {
    (method == Method::GET || method == Method::HEAD) && world_of(path).is_some()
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
pub fn sheet(world_id: i64, stored_text: &str) -> Option<(String, String)> {
    let Value::Object(stored) = serde_json::from_str::<Value>(stored_text).ok()? else { return None };
    let hash = compile::hash_of(&nd_render::py_dumps(&Value::Object(stored.clone())));
    let key = format!("{world_id}:{hash}");
    if let Some((_, css)) = cache().lock().ok()?.iter().find(|(k, _)| *k == key) {
        return Some((hash, css.clone()));
    }
    let (theme, _) = schema::parse(&stored, schema::Source::Stored);
    let css = compile::compile(&theme);
    let mut c = cache().lock().ok()?;
    c.retain(|(k, _)| !k.starts_with(&format!("{world_id}:")));
    c.push((key, css.clone()));
    while c.len() > THEME_CACHE_ENTRIES {
        c.remove(0);
    }
    Some((hash, css))
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let (uri, headers, method) = (req.uri().clone(), req.headers().clone(), req.method().clone());
    let wanted = world_of(uri.path())?;
    let asked = crate::pages::query_param(&uri, "v").unwrap_or_default();
    let answer = tokio::task::spawn_blocking(move || {
        let db = crate::writes::open(&cfg)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &cfg, method.as_str(), &uri, &headers, now);
        let Some(p) = p else { return Some((StatusCode::UNAUTHORIZED, String::new(), "no-store".to_string())) };
        let worlds = p.ctx.get("worlds").and_then(Value::as_array).cloned().unwrap_or_default();
        let row = worlds.iter().find(|w| w.get("id").and_then(Value::as_i64) == Some(wanted));
        let text = row.and_then(|w| w.get("theme_json")).and_then(Value::as_str).filter(|t| !t.is_empty());
        let Some(text) = text else { return Some((StatusCode::NOT_FOUND, String::new(), "no-store".to_string())) };
        let Some((hash, css)) = sheet(wanted, text) else { return Some((StatusCode::NOT_FOUND, String::new(), "no-store".to_string())) };
        let cc = if asked == hash { "private, max-age=31536000, immutable" } else { "no-cache" };
        Some((StatusCode::OK, css, cc.to_string()))
    })
    .await
    .ok()??;
    Some(reply(answer.0, answer.1, &answer.2))
}
