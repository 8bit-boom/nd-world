//! The text styles tool's server side (docs/TEXT_STYLES.md): its stand-alone page, and the fonts a GM adds to a world to use with
//! `[font=Name]`. A font is checked to be a real font, kept under `uploads/themes/<world>/textfonts/` (so only that world's people may
//! read it, and backups carry it) and handed out by name to members of the world. Removing one renames the file aside.
//!
//! * `GET  /text-styles`              the tool on its own page (any signed-in person)
//! * `GET  /api/text/fonts`           the fonts of the world being viewed
//! * `GET  /text/fonts.css`           `@font-face` rules for them (`ndf-<name>`)
//! * `GET  /text/fonts/<name>`        one font
//! * `GET|POST /worlds/<id>/fonts`    GM: the list; add one (multipart `file`, optional `name`)
//! * `POST /worlds/<id>/fonts/delete` GM: `name`
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, Method, Response, StatusCode, Uri};
use serde_json::json;

use crate::config::Config;
use crate::pages::Pages;

/// A font file at most
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_FONTS: usize = 24;
const EXTS: [&str; 4] = ["woff2", "woff", "ttf", "otf"];

#[derive(Debug, PartialEq)]
pub enum Route {
    Page,
    List,
    Css,
    File(String),
    World(i64),
    Delete(i64),
}

pub fn parse(method: &Method, path: &str) -> Option<Route> {
    let get = method == Method::GET || method == Method::HEAD;
    let post = method == Method::POST;
    match path {
        "/text-styles" if get => return Some(Route::Page),
        "/api/text/fonts" if get => return Some(Route::List),
        "/text/fonts.css" if get => return Some(Route::Css),
        _ => {}
    }
    if let Some(name) = path.strip_prefix("/text/fonts/").filter(|_| get) {
        let name = percent_encoding::percent_decode_str(name).decode_utf8().ok()?.into_owned();
        return nd_render::md::safe_font_name(&name).then_some(Route::File(name));
    }
    let rest = path.strip_prefix("/worlds/")?;
    let (id, tail) = rest.split_once('/')?;
    let id: i64 = id.parse().ok().filter(|n| *n > 0)?;
    match tail {
        "fonts" if get || post => Some(Route::World(id)),
        "fonts/delete" if post => Some(Route::Delete(id)),
        _ => None,
    }
}

/// What kind of font these bytes are (its extension), when they are one: the header and the table directory must hold together.
pub fn sniff(d: &[u8]) -> Option<&'static str> {
    let be16 = |at: usize| d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize);
    let be32 = |at: usize| d.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let tables_ok = |n: usize| (1..=128).contains(&n);
    match d.get(..4)? {
        b"wOF2" => (be32(8)? == d.len() && tables_ok(be16(12)?) && be32(16)? <= 32 * MAX_BYTES && d.len() > 48).then_some("woff2"),
        b"wOFF" => {
            let n = be16(12)?;
            if be32(8)? != d.len() || !tables_ok(n) {
                return None;
            }
            for i in 0..n {
                let e = 44 + 20 * i;
                if be32(e + 4)?.checked_add(be32(e + 8)?)? > d.len() {
                    return None;
                }
            }
            Some("woff")
        }
        magic @ (b"\0\x01\0\0" | b"true" | b"OTTO") => {
            let n = be16(4)?;
            if !tables_ok(n) {
                return None;
            }
            let (mut cmap, mut head) = (false, false);
            for i in 0..n {
                let e = 12 + 16 * i;
                let tag = d.get(e..e + 4)?;
                cmap |= tag == b"cmap";
                head |= tag == b"head";
                if be32(e + 8)?.checked_add(be32(e + 12)?)? > d.len() {
                    return None;
                }
            }
            (cmap && head).then_some(if magic == b"OTTO" { "otf" } else { "ttf" })
        }
        _ => None,
    }
}

fn dir(cfg: &Config, wid: i64) -> Option<PathBuf> {
    Some(cfg.db_path.parent()?.join("uploads").join("themes").join(wid.to_string()).join("textfonts"))
}

/// `(name, extension, modified)` of a world's fonts, by name
fn fonts(dir: &Path) -> Vec<(String, String, u64)> {
    let mut out: Vec<(String, String, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let (name, ext) = (p.file_stem()?.to_str()?, p.extension()?.to_str()?);
            let at = e.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
            (EXTS.contains(&ext) && nd_render::md::safe_font_name(name)).then(|| (name.to_string(), ext.to_string(), at))
        })
        .collect();
    out.sort();
    out
}

fn answer(status: StatusCode, kind: &str, body: impl Into<Body>) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, kind)
        .header(header::CACHE_CONTROL, "private, max-age=60")
        .header("x-content-type-options", "nosniff")
        .header("x-nd-served-by", "gateway")
        .body(body.into())
        .expect("fixed headers")
}

fn json_reply(status: StatusCode, v: serde_json::Value) -> Response<Body> {
    answer(status, "application/json", v.to_string())
}

fn refuse(status: StatusCode, why: &str) -> Response<Body> {
    json_reply(status, json!({"ok": false, "detail": why}))
}

fn listing(cfg: &Config, wid: i64) -> serde_json::Value {
    let list = dir(cfg, wid).map(|d| fonts(&d)).unwrap_or_default();
    json!({"fonts": list.iter().map(|(n, e, _)| json!({"name": n, "format": e})).collect::<Vec<_>>()})
}

fn css(cfg: &Config, wid: i64) -> String {
    let list = dir(cfg, wid).map(|d| fonts(&d)).unwrap_or_default();
    list.iter()
        .map(|(name, ext, at)| {
            let format = match ext.as_str() { "ttf" => "truetype", "otf" => "opentype", other => other };
            let url = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
            format!("@font-face{{font-family:'ndf-{name}';src:url(\"/text/fonts/{url}?v={at}\") format(\"{format}\");font-display:swap}}\n")
        })
        .collect()
}

/// Every route here: the person comes from the session, the world from their own choice of worlds (a player has only their own).
pub async fn serve(cfg: std::sync::Arc<Config>, pages: std::sync::Arc<Pages>, route: Route, req: Request) -> Option<Response<Body>> {
    let (parts, body) = req.into_parts();
    let (method, uri, headers): (Method, Uri, HeaderMap) = (parts.method, parts.uri, parts.headers);
    let upload = if method == Method::POST {
        match axum::body::to_bytes(body, MAX_BYTES + 64 * 1024).await {
            Ok(b) => Some(b),
            Err(_) => return Some(refuse(StatusCode::PAYLOAD_TOO_LARGE, "A font file may be at most 2 MB")),
        }
    } else {
        None
    };
    tokio::task::spawn_blocking(move || handle(&cfg, &pages, route, &uri, &headers, upload.as_deref())).await.ok()?
}

fn handle(cfg: &Config, pages: &Pages, route: Route, uri: &Uri, headers: &HeaderMap, upload: Option<&[u8]>) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "GET", uri, headers, now)?;
    let here = p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64());
    Some(match route {
        Route::Page => return crate::pages::render_with(pages, "text_styles.html", p.ctx, headers),
        Route::List => json_reply(StatusCode::OK, here.map_or(json!({"fonts": []}), |w| listing(cfg, w))),
        Route::Css => answer(StatusCode::OK, "text/css; charset=utf-8", here.map(|w| css(cfg, w)).unwrap_or_default()),
        Route::File(name) => {
            let found = here.and_then(|w| dir(cfg, w)).and_then(|d| fonts(&d).into_iter().find(|f| f.0 == name).map(|f| (d.join(format!("{}.{}", f.0, f.1)), f.1)));
            match found.and_then(|(path, ext)| std::fs::read(path).ok().map(|bytes| (bytes, ext))) {
                Some((bytes, ext)) => answer(StatusCode::OK, &format!("font/{ext}"), bytes),
                None => refuse(StatusCode::NOT_FOUND, "No such font in this world"),
            }
        }
        Route::World(wid) | Route::Delete(wid) => {
            if !p.is_gm {
                return Some(refuse(StatusCode::FORBIDDEN, "Only the GM may manage fonts"));
            }
            if db.query_row("SELECT 1 FROM worlds WHERE id = ?1", [wid], |_| Ok(())).is_err() {
                return Some(refuse(StatusCode::NOT_FOUND, "No such world"));
            }
            let dir = dir(cfg, wid)?;
            match (upload, matches!(route, Route::Delete(_))) {
                (None, _) => json_reply(StatusCode::OK, listing(cfg, wid)),
                (Some(raw), false) => add(cfg, wid, &dir, headers, raw),
                (Some(raw), true) => {
                    let name = crate::form::Form::parse(raw).and_then(|f| f.get("name").map(str::to_string)).unwrap_or_default();
                    match fonts(&dir).into_iter().find(|f| f.0 == name) {
                        Some((n, ext, _)) => {
                            // set aside, never deleted
                            let from = dir.join(format!("{n}.{ext}"));
                            match std::fs::rename(&from, dir.join(format!("{n}.{ext}.removed-{now}"))) {
                                Ok(()) => json_reply(StatusCode::OK, listing(cfg, wid)),
                                Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "The font could not be removed"),
                            }
                        }
                        None => refuse(StatusCode::NOT_FOUND, "No such font in this world"),
                    }
                }
            }
        }
    })
}

fn add(cfg: &Config, wid: i64, dir: &Path, headers: &HeaderMap, raw: &[u8]) -> Response<Body> {
    let Some((form, files)) = crate::form::parse_multipart(headers, raw) else { return refuse(StatusCode::BAD_REQUEST, "The upload could not be read (give the file a plain ASCII name)") };
    let Some(file) = files.iter().find(|f| f.name == "file" && !f.data.is_empty()) else { return refuse(StatusCode::BAD_REQUEST, "Choose a font file") };
    if file.data.len() > MAX_BYTES {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "A font file may be at most 2 MB");
    }
    let Some(ext) = sniff(&file.data) else { return refuse(StatusCode::BAD_REQUEST, "That is not a WOFF2, WOFF, TrueType or OpenType font") };
    let stem = Path::new(&file.filename).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let name = form.get("name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(stem).to_string();
    if !nd_render::md::safe_font_name(&name) {
        return refuse(StatusCode::BAD_REQUEST, "A font name is letters, digits, spaces, _ and -, at most 40");
    }
    let have = fonts(dir);
    if have.iter().any(|f| f.0.eq_ignore_ascii_case(&name)) {
        return refuse(StatusCode::CONFLICT, "This world already has a font of that name");
    }
    if have.len() >= MAX_FONTS {
        return refuse(StatusCode::BAD_REQUEST, "This world has as many fonts as it can hold (24)");
    }
    if std::fs::create_dir_all(dir).and_then(|_| std::fs::write(dir.join(format!("{name}.{ext}")), &file.data)).is_err() {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "The font could not be stored");
    }
    json_reply(StatusCode::OK, listing(cfg, wid))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_fonts_pass() {
        let bundled = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/fonts/noto/runic.woff2")).unwrap();
        assert_eq!(sniff(&bundled), Some("woff2"));
        assert_eq!(sniff(&bundled[..bundled.len() - 1]), None, "a cut file");
        assert_eq!(sniff(b"<html><script>alert(1)</script></html>"), None);
        assert_eq!(sniff(b"\0\x01\0\0\0\x01 nothing"), None);
        assert_eq!(parse(&Method::GET, "/text/fonts/..%2Fworld.db"), None);
        assert_eq!(parse(&Method::GET, "/text/fonts/My%20Elvish"), Some(Route::File("My Elvish".into())));
        assert_eq!(parse(&Method::POST, "/worlds/3/fonts"), Some(Route::World(3)));
        assert_eq!(parse(&Method::GET, "/worlds/3/edit"), None);
    }
}
