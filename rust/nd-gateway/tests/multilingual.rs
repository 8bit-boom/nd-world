//! World content in any language: Russian, Chinese, Japanese, Arabic ... names, aliases, bodies, slugs, search and links all work.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

struct Rig { app: axum::Router, gm: String, cfg: nd_gateway::Config, _dir: tempfile::TempDir }

async fn rig(name: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("ND_DECLINE_TRACE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join(format!("{name}.db")), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth", "mcp"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    Rig { app, gm, cfg, _dir: dir }
}

fn enc(s: &str) -> String { percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string() }

impl Rig {
    async fn form(&self, path: &str, fields: &[(&str, &str)]) -> (StatusCode, String, Option<String>) {
        let body = fields.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&");
        let req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").header(header::COOKIE, &self.gm).body(Body::from(body)).unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let loc = resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
        let status = resp.status();
        (status, String::from_utf8_lossy(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).to_string(), loc)
    }
    async fn multipart(&self, path: &str, fields: &[(&str, &str)]) -> (StatusCode, String, Option<String>) {
        let boundary = "----ndtestboundary";
        let mut body = String::new();
        for (k, v) in fields {
            body.push_str(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"));
        }
        // what a browser sends for an empty file input
        body.push_str(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"image_file\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n"));
        body.push_str(&format!("--{boundary}--\r\n"));
        let req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}")).header(header::COOKIE, &self.gm).body(Body::from(body)).unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let loc = resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
        let status = resp.status();
        (status, String::from_utf8_lossy(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).to_string(), loc)
    }
    async fn get(&self, path: &str) -> (StatusCode, String) {
        let req = Request::builder().method("GET").uri(path).header(header::COOKIE, &self.gm).body(Body::empty()).unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        (status, String::from_utf8_lossy(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).to_string())
    }
    fn db(&self) -> rusqlite::Connection { rusqlite::Connection::open(&self.cfg.db_path).unwrap() }
}

const SAMPLES: [(&str, &str, &str); 6] = [
    ("en", "Orlo the Smuggler", "Orlo carries glowstone past the harbour toll."),
    ("ru", "Орло Контрабандист", "Орло возит светящийся камень мимо портовой пошлины."),
    ("zh", "港口走私者", "奥罗把发光石偷偷运过港口关税。"),
    ("ja", "港の密輸業者", "オーロは光る石を港の関税をかいくぐって運ぶ。"),
    ("ar", "المهرب أورلو", "يهرب أورلو الحجر المتوهج عبر جمارك الميناء."),
    ("emoji", "Орло 🐉 龍", "Mixed Ünïcödé — Привет, 世界! 🐉"),
];

#[tokio::test]
async fn content_in_any_language_is_saved_and_found() {
    let r = rig("ml").await;
    for (lang, name, body) in SAMPLES {
        let (s, _, _) = r.form("/quests/new", &[("title", name), ("summary", body), ("body", body)]).await;
        assert_eq!(s, StatusCode::SEE_OTHER, "{lang}: quest");
        let (s, _, _) = r.form("/facts/new", &[("content", body)]).await;
        assert_eq!(s, StatusCode::SEE_OTHER, "{lang}: fact");
        let (s, b, _) = r.form("/tables/new", &[("name", name), ("category", "тест"), ("description", body), ("entries_json", "[]")]).await;
        assert_eq!(s, StatusCode::SEE_OTHER, "{lang}: random table: {}", b.chars().take(200).collect::<String>());
    }
    // every table got a unique ASCII slug whatever the script
    let db = r.db();
    let slugs: Vec<String> = db.prepare("SELECT slug FROM random_tables WHERE name IN ('Орло Контрабандист','港口走私者','港の密輸業者','المهرب أورلو','Орло 🐉 龍','Orlo the Smuggler') ORDER BY id").unwrap()
        .query_map([], |x| x.get(0)).unwrap().flatten().collect();
    assert_eq!(slugs.len(), 6, "{slugs:?}");
    assert!(slugs.iter().all(|s| s.is_ascii() && !s.is_empty()), "{slugs:?}");
    let mut dedup = slugs.clone();
    dedup.sort();
    dedup.dedup();
    assert_eq!(dedup.len(), slugs.len(), "unique: {slugs:?}");
    assert_eq!(slugs[0], "orlo-the-smuggler");
    assert_eq!(slugs[1], "orlo-kontrabandist", "Cyrillic is transliterated");
    // the pages show the text as written
    let (s, page) = r.get("/quests").await;
    assert_eq!(s, StatusCode::OK);
    for (_, name, _) in SAMPLES {
        assert!(page.contains(name), "quest list shows {name}");
    }
    let (_, search) = r.get(&format!("/search?q={}", enc("орло"))).await;
    assert!(search.contains("Орло"), "a lower-case Russian query finds the capitalised name");
    let (_, search) = r.get(&format!("/search?q={}", enc("走私"))).await;
    assert!(search.contains("港口走私者"), "a Chinese query finds the Chinese name");
}

#[tokio::test]
async fn a_world_can_be_named_in_any_script() {
    let r = rig("ml_world").await;
    for (lang, name, _) in [("ru", "Мой мир", ""), ("zh", "龙与霓虹", ""), ("ja", "ネオンとドラゴン", ""), ("ru2", "Мой мир!", "")] {
        let (s, b, loc) = r.form("/worlds/new", &[("name", name), ("description", "описание 说明")]).await;
        assert_eq!(s, StatusCode::SEE_OTHER, "{lang}: {}", b.chars().take(150).collect::<String>());
        assert_eq!(loc.as_deref(), Some("/worlds"));
    }
    let db = r.db();
    let rows: Vec<(String, String)> = db.prepare("SELECT name, slug FROM worlds ORDER BY id").unwrap().query_map([], |x| Ok((x.get(0)?, x.get(1)?))).unwrap().flatten().collect();
    for (name, slug) in &rows {
        assert!(slug.is_ascii() && !slug.is_empty(), "{name} -> {slug}");
    }
    let slugs: Vec<&String> = rows.iter().map(|r| &r.1).collect();
    assert!(slugs.iter().any(|s| s.as_str() == "moy-mir"), "{rows:?}");
    let mut d: Vec<&&String> = slugs.iter().collect();
    d.sort();
    d.dedup();
    assert_eq!(d.len(), slugs.len(), "unique slugs {rows:?}");
}

#[tokio::test]
async fn the_workbench_finds_text_in_any_script() {
    let r = rig("ml_wb").await;
    let db = r.db();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-03 10:00:00', '2026-12-03 10:00:00')", []).unwrap();
    for (id, (_, name, body)) in SAMPLES.iter().enumerate() {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'character', ?2, '', ?3, 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", rusqlite::params![700 + id as i64, name, body]).unwrap();
    }
    drop(db);
    let ask = |q: &'static str| {
        let r = &r;
        async move {
            let req = Request::builder().method("POST").uri("/api/ai/projects/11/evidence").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &r.gm)
                .body(Body::from(json!({"query": q, "limit": 5}).to_string())).unwrap();
            let resp = r.app.clone().oneshot(req).await.unwrap();
            let v: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).unwrap();
            v["citations"].as_array().unwrap().iter().map(|c| c["title"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        }
    };
    assert!(ask("Кто такой орло контрабандист?").await.iter().any(|t| t.starts_with("Орло Контрабандист")), "Russian, lower-case question");
    assert!(ask("奥罗把发光石运过港口").await.iter().any(|t| t.contains("港口走私者")), "Chinese sentence with no spaces");
    assert!(ask("光る石を運ぶのは誰").await.iter().any(|t| t.contains("港の密輸業者")), "Japanese sentence with no spaces");
    assert!(ask("جمارك الميناء").await.iter().any(|t| t.contains("المهرب")), "Arabic");
    // the agent's lookup tool is case-insensitive in every script too
    let req = Request::builder().method("POST").uri("/api/ai/projects/11/tools/search_entities/run").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &r.gm)
        .body(Body::from(json!({"query": "орло"}).to_string())).unwrap();
    let resp = r.app.clone().oneshot(req).await.unwrap();
    let v: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).unwrap();
    assert!(v["entities"].as_array().unwrap().iter().any(|e| e["name"].as_str().unwrap().starts_with("Орло")), "{v}");
}
