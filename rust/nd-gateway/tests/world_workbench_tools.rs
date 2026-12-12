//! Workbench work tools: create_file in every format (and that the result opens), the sandboxed script and dice tools, reading files back, the agent using them,
//! the GM-only gate, size / disk guards and name sanitising. Temp DB and a mock Studio only.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Request, StatusCode};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

struct Rig {
    t: common::TestApp,
}

async fn rig(name: &str) -> Rig {
    let t = common::start(name).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t }
}

impl Rig {
    async fn raw(&self, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut b = Request::builder().method(method).uri(path);
        if !cookie.is_empty() { b = b.header(header::COOKIE, cookie); }
        let req = match body {
            Some(v) => b.header(header::CONTENT_TYPE, "application/json").body(Body::from(serde_json::to_vec(&v).unwrap())).unwrap(),
            None => b.body(Body::empty()).unwrap(),
        };
        let r = self.t.app.clone().oneshot(req).await.unwrap();
        let (p, body) = r.into_parts();
        (p.status, p.headers, to_bytes(body, 32 << 20).await.unwrap().to_vec())
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, b) = self.raw(&self.t.gm, method, path, body).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::String(String::from_utf8_lossy(&b).to_string())))
    }
    async fn make(&self, spec: Value) -> Value {
        let (s, v) = self.call("POST", "/api/ai/projects/11/files", Some(spec)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["file"].clone()
    }
    async fn download(&self, f: &Value) -> Vec<u8> {
        let (s, h, b) = self.raw(&self.t.gm, "GET", f["download_url"].as_str().unwrap(), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
        assert!(h.get(header::CONTENT_DISPOSITION).unwrap().to_str().unwrap().starts_with("attachment"));
        assert_eq!(b.len() as i64, f["size"].as_i64().unwrap());
        // a copy for looking at by hand: ND_DUMP_DIR=/some/dir cargo test ...
        if let Ok(d) = std::env::var("ND_DUMP_DIR") { let _ = std::fs::write(std::path::Path::new(&d).join(f["name"].as_str().unwrap()), &b); }
        b
    }
}

fn zip_entries(bytes: &[u8]) -> Vec<(String, String)> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("a zip");
    (0..z.len()).map(|i| { let mut f = z.by_index(i).unwrap(); let mut s = String::new(); let _ = f.read_to_string(&mut s); (f.name().to_string(), s) }).collect()
}

const MD: &str = "# Лагерь гоблинов\n\nГоблины **охраняют** вход. Code: `x`.\n\n- один\n- два\n\n1. first\n2. second\n\n| Имя | HP |\n|---|---|\n| Гоблин | 7 |\n| Вожак | 21 |\n\n> quote\n\n```\nlet a = 1;\n```\n";

#[tokio::test]
async fn text_formats_are_made_and_downloaded_with_safe_headers() {
    let r = rig("tf").await;
    let f = r.make(json!({"name": "../../etc/Notes", "format": "md", "content": "# Hi"})).await;
    assert_eq!(f["name"], "Notes.md");
    assert_eq!(r.download(&f).await, b"# Hi");
    let csv = r.make(json!({"name": "loot", "format": "csv", "rows": [["item", "gp"], ["=cmd|' /C calc'!A0", 5], ["sword, long", 15.5]]})).await;
    let text = String::from_utf8(r.download(&csv).await).unwrap();
    assert!(text.starts_with("item,gp\r\n'=cmd"), "{text}");
    assert!(text.contains("\"sword, long\",15.5"));
    let j = r.make(json!({"name": "data", "format": "json", "data": {"a": [1, 2]}})).await;
    assert_eq!(serde_json::from_slice::<Value>(&r.download(&j).await).unwrap(), json!({"a": [1, 2]}));
    let (s, v) = r.call("POST", "/api/ai/projects/11/files", Some(json!({"name": "bad", "format": "json", "content": "{nope"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = r.call("POST", "/api/ai/projects/11/files", Some(json!({"name": "x", "format": "exe", "content": "x"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn html_is_escaped_sandboxed_and_viewable() {
    let r = rig("html").await;
    let f = r.make(json!({"name": "page", "format": "html", "title": "<b>T</b>", "content": "<script>alert(1)</script> [a](javascript:alert(1)) ![x](http://evil/x.png)"})).await;
    let html = String::from_utf8(r.download(&f).await).unwrap();
    assert!(!html.contains("<script>alert") && !html.contains("href=\"javascript") && !html.contains("<img") && html.contains("&lt;script&gt;"), "{html}");
    let g = r.make(json!({"name": "links", "format": "html", "content": "[a](javascript:alert(1)) and [b](https://example.org) ![x](http://evil/x.png)"})).await;
    let html = String::from_utf8(r.download(&g).await).unwrap();
    assert!(!html.contains("javascript:") && !html.contains("<img") && html.contains("href=\"https://example.org\""), "{html}");
    let (s, h, _) = r.raw(&r.t.gm, "GET", f["view_url"].as_str().unwrap(), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(h.get(header::CONTENT_DISPOSITION).unwrap().to_str().unwrap().starts_with("inline"));
    let csp = h.get("content-security-policy").unwrap().to_str().unwrap();
    assert!(csp.contains("default-src 'none'") && csp.contains("sandbox"));
}

#[tokio::test]
async fn pdf_with_cyrillic_opens_and_has_its_text() {
    let r = rig("pdf").await;
    let f = r.make(json!({"name": "camp", "format": "pdf", "title": "Лагерь", "content": MD})).await;
    let bytes = r.download(&f).await;
    assert!(bytes.starts_with(b"%PDF-"));
    let doc = lopdf::Document::load_mem(&bytes).expect("the pdf parses");
    assert_eq!(doc.get_pages().len(), 1);
    assert!(bytes.len() < 60_000, "{}", bytes.len());
    // a long document runs over pages
    let long: String = (0..150).map(|i| format!("Line {i} of a long handout with enough words to wrap around the page.\n\n")).collect();
    let f2 = r.make(json!({"name": "long", "format": "pdf", "content": long})).await;
    assert!(lopdf::Document::load_mem(&r.download(&f2).await).unwrap().get_pages().len() >= 3);
}

#[tokio::test]
async fn docx_and_xlsx_reparse() {
    let r = rig("office").await;
    let d = r.make(json!({"name": "handout", "format": "docx", "title": "T", "content": MD})).await;
    let entries = zip_entries(&r.download(&d).await);
    for (n, x) in entries.iter().filter(|(n, _)| n.ends_with(".xml") || n.ends_with(".rels")) {
        roxmltree::Document::parse(x).unwrap_or_else(|e| panic!("{n}: {e}"));
    }
    let doc = &entries.iter().find(|(n, _)| n == "word/document.xml").unwrap().1;
    assert!(doc.contains("Лагерь гоблинов") && doc.contains("<w:tbl>") && doc.contains("Heading1"));
    assert!(entries.iter().any(|(n, _)| n == "[Content_Types].xml"));

    let x = r.make(json!({"name": "monsters", "format": "xlsx", "sheets": [
        {"name": "Bestiary", "rows": [["Name", "HP", "Total"], ["Гоблин", 7, {"f": "B2*2"}], ["Orc", 15, {"f": "HYPERLINK(\"http://x\")"}]]},
        {"name": "Bestiary", "rows": [["a"], [true]]}]})).await;
    let entries = zip_entries(&r.download(&x).await);
    for (n, s) in entries.iter().filter(|(n, _)| n.ends_with(".xml") || n.ends_with(".rels")) {
        roxmltree::Document::parse(s).unwrap_or_else(|e| panic!("{n}: {e}"));
    }
    let wb = &entries.iter().find(|(n, _)| n == "xl/workbook.xml").unwrap().1;
    assert!(wb.contains("name=\"Bestiary\"") && wb.contains("name=\"Bestiary 2\""));
    let s1 = &entries.iter().find(|(n, _)| n == "xl/worksheets/sheet1.xml").unwrap().1;
    assert!(s1.contains("Гоблин") && s1.contains("<v>7</v>") && s1.contains("<f>B2*2</f>") && !s1.contains("HYPERLINK"), "{s1}");
    // and it reads back through read_file
    let (_, back) = r.call("POST", "/api/ai/projects/11/tools/read_file/run", Some(json!({"id": x["id"]}))).await;
    assert!(back["text"].as_str().unwrap().contains("Гоблин\t7\t=B2*2"), "{back}");
    let (s, _) = r.call("POST", "/api/ai/projects/11/files", Some(json!({"name": "e", "format": "xlsx", "rows": []}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn zip_bundles_earlier_files_and_entries() {
    let r = rig("zip").await;
    let a = r.make(json!({"name": "one", "format": "md", "content": "first"})).await;
    let z = r.make(json!({"name": "bundle", "format": "zip", "include": [a["id"], "one.md"], "entries": [{"name": "../notes/readme.txt", "content": "hello"}]})).await;
    let e = zip_entries(&r.download(&z).await);
    let names: Vec<&str> = e.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, vec!["one.md", "one-2.md", "readme.txt"]);
    assert_eq!(e[0].1, "first");
    let (s, _) = r.call("POST", "/api/ai/projects/11/files", Some(json!({"name": "b", "format": "zip", "include": [9999]}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn files_show_in_reports_and_go_with_their_report() {
    let r = rig("reports").await;
    let f = r.make(json!({"name": "keep", "format": "txt", "content": "x"})).await;
    let (_, arts) = r.call("GET", "/api/ai/projects/11/artifacts", None).await;
    let a = arts["artifacts"].as_array().unwrap().iter().find(|a| a["kind"] == "file").unwrap().clone();
    assert_eq!(a["file"]["id"], f["id"]);
    assert_eq!(a["file"]["download_url"], f["download_url"]);
    let (_, listed) = r.call("GET", "/api/ai/projects/11/files", None).await;
    assert_eq!(listed["files"].as_array().unwrap().len(), 1);
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/artifacts/{}/delete", a["id"]), None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = r.raw(&r.t.gm, "GET", f["download_url"].as_str().unwrap(), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // deleting the file takes the report
    let g = r.make(json!({"name": "two", "format": "txt", "content": "y"})).await;
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/files/{}/delete", g["id"]), None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, arts) = r.call("GET", "/api/ai/projects/11/artifacts", None).await;
    assert!(arts["artifacts"].as_array().unwrap().iter().all(|a| a["kind"] != "file"));
}

#[tokio::test]
async fn only_the_gm_reaches_the_files_and_tools() {
    let r = rig("gate").await;
    let f = r.make(json!({"name": "secret", "format": "txt", "content": "the traitor is the mayor"})).await;
    common::add_user(&r.t, 7, "p@example.test", "player");
    let cookie = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    assert!(!cookie.is_empty());
    for (m, p, b) in [
        ("GET", "/api/ai/projects/11/files".to_string(), None),
        ("GET", f["download_url"].as_str().unwrap().to_string(), None),
        ("GET", f["view_url"].as_str().unwrap().to_string(), None),
        ("POST", "/api/ai/projects/11/files".to_string(), Some(json!({"name": "x", "format": "txt", "content": "x"}))),
        ("POST", "/api/ai/projects/11/tools/run_script/run".to_string(), Some(json!({"code": "1+1"}))),
        ("POST", "/api/ai/projects/11/tools/read_file/run".to_string(), Some(json!({"id": f["id"]}))),
    ] {
        let (s, _, body) = r.raw(&cookie, m, &p, b).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {p}");
        assert!(!String::from_utf8_lossy(&body).contains("traitor"));
    }
    let (s, _, _) = r.raw("", "GET", f["download_url"].as_str().unwrap(), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // the pages players can open never list the made files
    let (_, _, page) = r.raw(&cookie, "GET", "/api/ai/projects/11/artifacts", None).await;
    assert!(!String::from_utf8_lossy(&page).contains("secret.txt"));
}

#[tokio::test]
async fn size_and_count_limits_refuse_cleanly() {
    let r = rig("limits").await;
    let (s, v) = r.call("POST", "/api/ai/projects/11/files", Some(json!({"name": "big", "format": "txt", "content": "x".repeat(1_600_000)}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_made_files (world_id,project_id,name,format,mime,size,data,created_at) VALUES (1,11,'f.txt','txt','text/plain',209715000,x'00',0)", []).unwrap();
    let (s, v) = r.call("POST", "/api/ai/projects/11/files", Some(json!({"name": "more", "format": "txt", "content": "y".repeat(5000)}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("already holds"));
}

#[tokio::test]
async fn script_and_dice_tools_run_in_a_sandbox() {
    let r = rig("script").await;
    let (_, v) = r.call("POST", "/api/ai/projects/11/tools/run_script/run", Some(json!({"code": "let t = 0; for x in DATA.hp { t += x }; print(`sum ${t}`); t * 2", "data": {"hp": [3, 4, 5]}}))).await;
    assert_eq!((v["ok"].clone(), v["output"].clone(), v["value"].clone()), (json!(true), json!("sum 12\n"), json!(24)), "{v}");
    let (_, v) = r.call("POST", "/api/ai/projects/11/tools/run_script/run", Some(json!({"code": "loop {}"}))).await;
    assert_eq!(v["ok"], json!(false));
    assert!(v["error"].as_str().unwrap().contains("operations") || v["error"].as_str().unwrap().contains("longer"), "{v}");
    let (_, v) = r.call("POST", "/api/ai/projects/11/tools/run_script/run", Some(json!({"code": "import \"x\" as y;"}))).await;
    assert_eq!(v["ok"], json!(false));
    let (_, a) = r.call("POST", "/api/ai/projects/11/tools/roll_dice/run", Some(json!({"notation": "3d6+2", "seed": 42, "times": 3, "target": 10}))).await;
    let (_, b) = r.call("POST", "/api/ai/projects/11/tools/roll_dice/run", Some(json!({"notation": "3d6+2", "seed": 42, "times": 3, "target": 10}))).await;
    assert_eq!(a, b);
    assert_eq!(a["totals"].as_array().unwrap().len(), 3);
    assert_eq!(a["chance_at_least_target"], json!(0.838)); // P(3d6 >= 8) = 181/216
    let (_, tools) = r.call("GET", "/api/ai/projects/11/tools", None).await;
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["create_file", "run_script", "roll_dice", "read_file", "list_artifacts"] { assert!(names.contains(&n), "{n}"); }
}

#[tokio::test]
async fn files_can_be_read_back_and_revised() {
    let r = rig("revise").await;
    let a = r.make(json!({"name": "plan", "format": "md", "content": "v1"})).await;
    let (_, read) = r.call("POST", "/api/ai/projects/11/tools/read_file/run", Some(json!({"name": "plan.md"}))).await;
    assert_eq!(read["text"], "v1");
    let b = r.make(json!({"name": "plan", "format": "md", "content": "v2", "replaces": a["id"]})).await;
    assert_eq!(b["replaces"], a["id"]);
    let (_, read) = r.call("POST", "/api/ai/projects/11/tools/read_file/run", Some(json!({"name": "plan.md"}))).await;
    assert_eq!(read["text"], "v2", "a name finds the newest file");
    let (_, all) = r.call("POST", "/api/ai/projects/11/tools/list_artifacts/run", Some(json!({}))).await;
    assert_eq!(all["made_files"].as_array().unwrap().len(), 2);
    let (_, none) = r.call("POST", "/api/ai/projects/11/tools/read_file/run", Some(json!({"id": 99999}))).await;
    assert_eq!(none["ok"], json!(false));
}

async fn as_source(r: &Rig, f: &Value) -> (StatusCode, Value) {
    r.call("POST", &format!("/api/ai/projects/11/files/{}/source", f["id"]), None).await
}

fn made_sources(v: &Value) -> Vec<Value> {
    v["sources"].as_array().unwrap().iter().filter(|s| s["kind"] == "made_file").cloned().collect()
}

async fn evidence(r: &Rig, q: &str) -> Value {
    let (_, v) = r.call("POST", "/api/ai/projects/11/evidence", Some(json!({"query": q, "limit": 10}))).await;
    json!({"matches": v["matches"], "citations": v["citations"]})
}

#[tokio::test]
async fn a_made_file_becomes_a_source_that_is_searched_and_follows_its_revisions() {
    let r = rig("assrc").await;
    let f = r.make(json!({"name": "Harbor notes", "format": "md", "content": "# Harbor\n\nThe smuggler Quillfeather hides amber in barrels."})).await;
    let (s, v) = as_source(&r, &f).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ms = made_sources(&v);
    assert_eq!(ms.len(), 1);
    assert_eq!(ms[0]["title"], "Harbor notes.md");
    assert_eq!(ms[0]["ref"], f["id"].to_string());
    assert!(ms[0]["full_text"].as_str().unwrap().contains("Quillfeather"));
    // twice is one source
    let (_, v) = as_source(&r, &f).await;
    assert_eq!(made_sources(&v).len(), 1);
    let ev = evidence(&r, "Quillfeather amber").await;
    assert!(ev["matches"].as_array().unwrap().iter().any(|m| m.to_string().contains("Quillfeather")), "{ev}");
    // a revision refreshes the source text (and the old text stops matching)
    let g = r.make(json!({"name": "Harbor notes", "format": "md", "content": "# Harbor\n\nThe fence Zorblax buys the amber now.", "replaces": f["id"]})).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/sources", None).await;
    let ms = made_sources(&v);
    assert_eq!(ms.len(), 1);
    assert_eq!(ms[0]["ref"], g["id"].to_string());
    assert!(ms[0]["full_text"].as_str().unwrap().contains("Zorblax") && !ms[0]["full_text"].as_str().unwrap().contains("Quillfeather"));
    assert!(evidence(&r, "Zorblax").await["matches"].as_array().unwrap().iter().any(|m| m.to_string().contains("Zorblax")));
    assert!(!evidence(&r, "Quillfeather").await.to_string().contains("Quillfeather"));
    // deleting the file removes the source and its chunks
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/files/{}/delete", g["id"]), None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = r.call("GET", "/api/ai/projects/11/sources", None).await;
    assert!(made_sources(&v).is_empty());
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    let chunks: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_source_chunks WHERE project_id=11 AND source_id NOT IN (SELECT id FROM ai_project_sources)", [], |r| r.get(0)).unwrap();
    assert_eq!(chunks, 0);
    // deleting the report takes the source too
    let h = r.make(json!({"name": "again", "format": "txt", "content": "Snorkelwick lives here"})).await;
    as_source(&r, &h).await;
    let (_, arts) = r.call("GET", "/api/ai/projects/11/artifacts", None).await;
    let aid = arts["artifacts"].as_array().unwrap().iter().find(|a| a["kind"] == "file").unwrap()["id"].clone();
    r.call("POST", &format!("/api/ai/projects/11/artifacts/{aid}/delete"), None).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/sources", None).await;
    assert!(made_sources(&v).is_empty());
}

#[tokio::test]
async fn office_and_html_files_are_read_as_text_and_a_zip_is_refused() {
    let r = rig("assrc2").await;
    for (name, fmt, extra) in [("memo", "docx", json!({"content": "# Memo\n\nThe Gloamwatch guards the pass."})), ("page", "html", json!({"content": "The Gloamwatch sells maps."})),
        ("sheet", "xlsx", json!({"rows": [["who", "what"], ["Gloamwatch", "pass"]]})), ("pdf1", "pdf", json!({"content": "The Gloamwatch writes reports."})), ("t", "csv", json!({"rows": [["a"], ["Gloamwatch"]]})), ("j", "json", json!({"data": {"k": "Gloamwatch"}}))] {
        let mut spec = json!({"name": name, "format": fmt});
        for (k, v) in extra.as_object().unwrap() { spec[k] = v.clone(); }
        let f = r.make(spec).await;
        let (s, v) = as_source(&r, &f).await;
        assert_eq!(s, StatusCode::OK, "{fmt}: {v}");
        assert!(made_sources(&v).last().unwrap()["full_text"].as_str().unwrap().contains("Gloamwatch"), "{fmt}");
    }
    let z = r.make(json!({"name": "pack", "format": "zip", "entries": [{"name": "a.txt", "content": "x"}]})).await;
    let (s, _) = as_source(&r, &z).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = r.call("POST", "/api/ai/projects/11/files/99999/source", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn made_file_sources_honour_the_policy_stay_gm_only_and_out_of_player_previews() {
    let r = rig("assrc3").await;
    let f = r.make(json!({"name": "secret", "format": "txt", "content": "The Vexmoor traitor is the mayor"})).await;
    // the world-only policy leaves project files out
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("UPDATE ai_projects SET instructions_json=?1 WHERE id=11", [json!({"source_policy": "world_only"}).to_string()]).unwrap();
    let (s, _) = as_source(&r, &f).await;
    assert_eq!(s, StatusCode::CONFLICT);
    db.execute("UPDATE ai_projects SET instructions_json='{}' WHERE id=11", []).unwrap();
    let (s, _) = as_source(&r, &f).await;
    assert_eq!(s, StatusCode::OK);
    // switched to world-only later: the source is not searched
    assert!(evidence(&r, "Vexmoor traitor").await.to_string().contains("Vexmoor"));
    db.execute("UPDATE ai_projects SET instructions_json=?1 WHERE id=11", [json!({"source_policy": "world_only"}).to_string()]).unwrap();
    assert!(!evidence(&r, "Vexmoor traitor").await.to_string().contains("Vexmoor"));
    db.execute("UPDATE ai_projects SET instructions_json=?1 WHERE id=11", [json!({"source_policy": "explicit_sources"}).to_string()]).unwrap();
    assert!(evidence(&r, "Vexmoor traitor").await.to_string().contains("Vexmoor"), "an explicit source is the GM's own choice");
    // a player cannot add it, read the sources, or see it in a preview
    common::add_user(&r.t, 7, "p@example.test", "player");
    let cookie = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    for (m, p, b) in [("POST", format!("/api/ai/projects/11/files/{}/source", f["id"]), None), ("GET", "/api/ai/projects/11/sources".to_string(), None),
        ("POST", "/api/ai/projects/11/evidence".to_string(), Some(json!({"query": "Vexmoor"})))] {
        let (s, _, body) = r.raw(&cookie, m, &p, b).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{p}");
        assert!(!String::from_utf8_lossy(&body).contains("Vexmoor"));
    }
    db.execute("INSERT OR IGNORE INTO world_memberships (world_id, user_id, role) VALUES (1, 7, 'player')", []).ok();
    let (s, _, body) = r.raw(&r.t.gm, "POST", "/api/ai/projects/11/player-evidence-preview", Some(json!({"player_id": 7, "query": "Vexmoor traitor mayor"}))).await;
    assert!(s == StatusCode::OK || s == StatusCode::NOT_FOUND);
    let pv: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    assert!(!json!({"m": pv["matches"], "c": pv["citations"]}).to_string().contains("Vexmoor"), "player preview must not carry a made file: {pv}");
}

#[tokio::test]
async fn add_to_project_at_creation_on_the_route_and_the_tool() {
    let r = rig("addflag").await;
    // default off
    let f = r.make(json!({"name": "plain", "format": "md", "content": "Nothing special"})).await;
    assert_eq!(f["in_project"], json!(false));
    assert!(made_sources(&r.call("GET", "/api/ai/projects/11/sources", None).await.1).is_empty());
    // POST .../files
    let g = r.make(json!({"name": "Vault", "format": "md", "content": "The Zindel vault holds cobalt.", "add_to_project": true})).await;
    assert_eq!((g["in_project"].clone(), g.get("source_error").cloned()), (json!(true), None), "{g}");
    // the tool route
    let (_, t) = r.call("POST", "/api/ai/projects/11/tools/create_file/run", Some(json!({"name": "T", "format": "txt", "content": "Frostmere tolls", "add_to_project": true}))).await;
    assert_eq!(t["file"]["in_project"], json!(true), "{t}");
    let (_, v) = r.call("GET", "/api/ai/projects/11/sources", None).await;
    assert_eq!(made_sources(&v).len(), 2);
    assert!(evidence(&r, "Zindel cobalt").await["matches"].to_string().contains("Zindel"));
    // the chip's toggle: take it out, the file stays, put it back
    let (s, v) = r.call("POST", &format!("/api/ai/projects/11/files/{}/unsource", g["id"]), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(made_sources(&v).len(), 1);
    let (_, listed) = r.call("GET", "/api/ai/projects/11/files", None).await;
    let row = listed["files"].as_array().unwrap().iter().find(|x| x["id"] == g["id"]).unwrap();
    assert_eq!(row["in_project"], json!(false));
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/files/{}/unsource", 99999), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    as_source(&r, &g).await;
    // a revision made with the flag refreshes the same source (one source, new text)
    let h = r.make(json!({"name": "Vault", "format": "md", "content": "The Zindel vault now holds mercury.", "replaces": g["id"], "add_to_project": true})).await;
    assert_eq!(h["in_project"], json!(true));
    let (_, v) = r.call("GET", "/api/ai/projects/11/sources", None).await;
    let vault: Vec<Value> = made_sources(&v).into_iter().filter(|s| s["title"] == "Vault.md").collect();
    assert_eq!(vault.len(), 1);
    assert!(vault[0]["full_text"].as_str().unwrap().contains("mercury"));
    // the list says which files are in the project
    let (_, listed) = r.call("GET", "/api/ai/projects/11/files", None).await;
    assert_eq!(listed["files"].as_array().unwrap().iter().filter(|x| x["in_project"] == json!(true)).count(), 3 - 1 /* plain is out, old Vault revision follows its source */ );
}

#[tokio::test]
async fn a_refused_source_keeps_the_file_and_says_why() {
    let r = rig("addrefuse").await;
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("UPDATE ai_projects SET instructions_json=?1 WHERE id=11", [json!({"source_policy": "world_only"}).to_string()]).unwrap();
    let f = r.make(json!({"name": "kept", "format": "md", "content": "Still here", "add_to_project": true})).await;
    assert_eq!(f["in_project"], json!(false));
    assert!(f["source_error"].as_str().unwrap().contains("source policy"), "{f}");
    assert_eq!(r.download(&f).await, b"Still here");
    // a zip has no text: the file is made, the reason is reported
    let z = r.make(json!({"name": "pack", "format": "zip", "entries": [{"name": "a.txt", "content": "x"}], "add_to_project": true})).await;
    assert!(z["source_error"].as_str().is_some() && z["in_project"] == json!(false), "{z}");
}

/// A mock Studio that answers each model request with the next scripted reply.
async fn mock(replies: Vec<String>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(replies)));
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let (q2, s2) = (queue.clone(), seen.clone());
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (q, s) = (q2.clone(), s2.clone());
        async move {
            if req.uri().path().ends_with("/models") {
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"data": [{"id": "test-model"}]}).to_string())).unwrap();
            }
            if req.uri().path() == "/api/inference/status" {
                return axum::response::Response::builder().status(404).body(Body::empty()).unwrap();
            }
            let body = to_bytes(req.into_body(), 8 << 20).await.unwrap();
            s.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let next = q.lock().unwrap().pop_front().unwrap_or_else(|| "{\"action\":\"finish\",\"args\":{\"answer\":\"(script ran out)\"}}".to_string());
            axum::response::Response::builder().header("content-type", "application/json").body(Body::from(json!({"choices": [{"message": {"role": "assistant", "content": next}}]}).to_string())).unwrap()
        }
    }));
    (common::mock_studio(router).await, seen)
}

#[tokio::test]
async fn the_agent_computes_writes_and_reads_a_file_and_logs_every_step() {
    let r = rig("agent").await;
    let (url, seen) = mock(vec![
        json!({"action": "run_script", "args": {"code": "print(6 * 7); 6 * 7"}}).to_string(),
        json!({"action": "create_file", "args": {"name": "answer", "format": "pdf", "content": "# Answer\n\nIt is 42."}}).to_string(),
        json!({"action": "list_artifacts", "args": {}}).to_string(),
        json!({"action": "create_file", "args": {"name": "bad", "format": "nope", "content": "x"}}).to_string(),
        json!({"action": "finish", "args": {"answer": "Made answer.pdf"}}).to_string(),
    ]).await;
    common::point_ai_at(&r.t, &url);
    let (s, v) = r.call("POST", "/api/ai/projects/11/agent", Some(json!({"goal": "compute and write a pdf", "max_steps": 8}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let jid = v["job_id"].as_i64().or_else(|| v["job"]["id"].as_i64()).expect("a job id");
    let mut job = Value::Null;
    for _ in 0..200 {
        let (_, jobs) = r.call("GET", "/api/ai/projects/11/jobs", None).await;
        if let Some(j) = jobs["jobs"].as_array().and_then(|a| a.iter().find(|j| j["id"] == jid)) {
            if j["status"] != "running" { job = j.clone(); break; }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(job["status"], "completed", "{job}");
    let log = job["result"]["log"].as_array().unwrap();
    let script = log.iter().find(|l| l["action"] == "run_script").unwrap();
    assert_eq!(script["script"]["output"], "42");
    let made = log.iter().find(|l| l["action"] == "create_file" && l["file"].is_object()).unwrap();
    assert_eq!(made["file"]["name"], "answer.pdf");
    assert!(log.iter().any(|l| l["action"] == "create_file" && l["summary"].as_str().unwrap().starts_with("Refused")));
    assert_eq!(job["result"]["files"].as_array().unwrap().len(), 1);
    let (_, files) = r.call("GET", "/api/ai/projects/11/files", None).await;
    let f = &files["files"][0];
    assert_eq!(f["source"], "agent");
    let (_, _, bytes) = r.raw(&r.t.gm, "GET", f["download_url"].as_str().unwrap(), None).await;
    assert_eq!(lopdf::Document::load_mem(&bytes).unwrap().get_pages().len(), 1);
    // the model was told about the tools and saw the script's result
    let first = seen.lock().unwrap()[0].to_string();
    assert!(first.contains("create_file") && first.contains("run_script"));
    assert!(seen.lock().unwrap()[1].to_string().contains("42"));
}

#[tokio::test]
async fn the_agent_can_add_its_file_to_the_sources() {
    let r = rig("agentsrc").await;
    let (url, _seen) = mock(vec![
        json!({"action": "create_file", "args": {"name": "kept", "format": "md", "content": "The Ormwick ferry runs at dawn.", "add_to_project": true}}).to_string(),
        json!({"action": "create_file", "args": {"name": "loose", "format": "md", "content": "Not a source."}}).to_string(),
        json!({"action": "finish", "args": {"answer": "done"}}).to_string(),
    ]).await;
    common::point_ai_at(&r.t, &url);
    let (_, v) = r.call("POST", "/api/ai/projects/11/agent", Some(json!({"goal": "write", "max_steps": 5}))).await;
    let jid = v["job_id"].as_i64().or_else(|| v["job"]["id"].as_i64()).unwrap();
    for _ in 0..200 {
        let (_, jobs) = r.call("GET", "/api/ai/projects/11/jobs", None).await;
        if jobs["jobs"].as_array().and_then(|a| a.iter().find(|j| j["id"] == jid)).is_some_and(|j| j["status"] != "running") { break; }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (_, v) = r.call("GET", "/api/ai/projects/11/sources", None).await;
    let ms = made_sources(&v);
    assert_eq!(ms.len(), 1);
    assert_eq!(ms[0]["title"], "kept.md");
}

#[tokio::test]
async fn the_full_backup_carries_the_made_files_readable_with_identical_bytes() {
    let r = rig("backupfiles").await;
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("UPDATE ai_projects SET name='Ghost / Harbor: 1' WHERE id=11", []).unwrap();
    let a = r.make(json!({"name": "plan", "format": "md", "content": "# v1 Привет"})).await;
    let b = r.make(json!({"name": "plan", "format": "md", "content": "# v2", "replaces": a["id"]})).await;
    let pdf = r.make(json!({"name": "../../evil", "format": "pdf", "content": "# Hello\n\nWorld."})).await;
    let xlsx = r.make(json!({"name": "sheet", "format": "xlsx", "rows": [["a", 1], ["b", 2]]})).await;
    let (status, headers, body) = r.raw(&r.t.gm, "GET", "/admin/backup.zip", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "application/zip");
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(body)).expect("a zip");
    let names: Vec<String> = z.file_names().map(String::from).collect();
    assert!(names.contains(&"world.db".to_string()) && names.contains(&"manifest.json".to_string()), "{names:?}");
    let mut read = |n: &str| { let mut v = Vec::new(); z.by_name(n).unwrap_or_else(|_| panic!("{n} in {names:?}")).read_to_end(&mut v).unwrap(); v };
    let manifest: Value = serde_json::from_slice(&read("made-files/manifest.json")).unwrap();
    let list = manifest["files"].as_array().unwrap();
    assert_eq!(list.len(), 4);
    for f in [&a, &b, &pdf, &xlsx] {
        let e = list.iter().find(|m| m["id"] == f["id"]).expect("listed");
        let path = e["path"].as_str().unwrap();
        assert!(path.starts_with("made-files/11-Ghost  Harbor 1/") && !path.contains(".."), "{path}");
        assert_eq!(read(path), r.download(f).await, "{path}: identical bytes");
        assert_eq!((e["format"].clone(), e["size"].clone(), e["project_id"].clone()), (f["format"].clone(), f["size"].clone(), json!(11)));
    }
    let eb = list.iter().find(|m| m["id"] == b["id"]).unwrap();
    assert_eq!(eb["replaces"], a["id"]);
    assert_ne!(eb["path"], list.iter().find(|m| m["id"] == a["id"]).unwrap()["path"], "a revision with the same name does not overwrite the first");
    // the database snapshot in the zip carries the same rows (what a restore uses)
    let snap = read("world.db");
    let tmp = r.t.dir.path().join("snap.db");
    std::fs::write(&tmp, snap).unwrap();
    let n: i64 = rusqlite::Connection::open(&tmp).unwrap().query_row("SELECT COUNT(*) FROM ai_made_files", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 4);
    // only the GM gets it
    common::add_user(&r.t, 7, "p@example.test", "player");
    let cookie = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    let (s, _, body) = r.raw(&cookie, "GET", "/admin/backup.zip", None).await;
    assert_ne!(s, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&body).contains("world.db"));
}

#[tokio::test]
async fn a_backup_without_made_files_has_no_made_files_folder() {
    let r = rig("backupnone").await;
    let (_, _, body) = r.raw(&r.t.gm, "GET", "/admin/backup.zip", None).await;
    let z = zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap();
    assert!(!z.file_names().any(|n| n.starts_with("made-files/")));
}

// ── svg: charts as files ──────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_chart_spec_becomes_an_svg_file_served_with_safe_headers() {
    let r = rig("svgchart").await;
    let spec = json!({"type": "bar", "title": "Goblins <b>per</b> camp", "x": {"label": "Camp", "values": ["North", "East", "<script>x</script>"]}, "series": [{"name": "Count", "values": [12, 7, 3]}, {"name": "Seen", "values": [5, 6, "n/a"]}], "unit": "gp"});
    let f = r.make(json!({"name": "Goblins", "format": "svg", "content": spec.to_string()})).await;
    assert_eq!((f["format"].as_str(), f["name"].as_str(), f["mime"].as_str()), (Some("svg"), Some("Goblins.svg"), Some("image/svg+xml")));
    let bytes = r.download(&f).await;
    let svg = String::from_utf8(bytes).unwrap();
    assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
    assert!(roxmltree::Document::parse(&svg).is_ok(), "well-formed XML");
    for bad in ["<script", "<b>", "javascript:", "onload", "foreignObject", "NaN"] { assert!(!svg.contains(bad), "{bad} in the svg"); }
    assert!(svg.contains("Goblins &lt;b&gt;per&lt;/b&gt; camp") && svg.contains("North: 12 gp"));
    // the same file by the tool route, from an object in `chart`, and a pie
    let (s, v) = r.call("POST", "/api/ai/projects/11/tools/create_file/run", Some(json!({"name": "pie", "format": "svg", "chart": {"type": "donut", "labels": ["a", "b"], "series": [{"values": [1, 3]}]}}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], json!(true), "{v}");
    // read back as text: what the chart says
    let (_, read) = r.call("POST", "/api/ai/projects/11/tools/read_file/run", Some(json!({"name": "Goblins.svg"}))).await;
    assert!(read["text"].as_str().unwrap().contains("Count: North 12"), "{read}");
    // inline view: sandboxed, nosniff, an image type, never a script
    let (s, h, _) = r.raw(&r.t.gm, "GET", f["view_url"].as_str().unwrap(), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "image/svg+xml");
    assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
    let csp = h.get("content-security-policy").unwrap().to_str().unwrap();
    assert!(csp.contains("default-src 'none'") && csp.contains("sandbox") && !csp.contains("script-src"), "{csp}");
    assert_eq!(h.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
    assert!(h.get(header::CONTENT_DISPOSITION).unwrap().to_str().unwrap().starts_with("inline"), "{h:?}");
    // the default Reports / files list offers it with a preview link (svg is a previewable format, not only a download)
    let (_, listed) = r.call("GET", "/api/ai/projects/11/files", None).await;
    let entry = listed["files"].as_array().unwrap().iter().find(|x| x["id"] == f["id"]).expect("the svg is listed");
    assert_eq!(entry["format"], "svg");
    assert_eq!(entry["view_url"], f["view_url"], "{entry}");
    assert!(entry["download_url"].as_str().unwrap().ends_with("/download"), "{entry}");
}

#[tokio::test]
async fn a_bad_chart_or_an_unsafe_svg_is_refused_and_a_clean_one_is_kept() {
    let r = rig("svgbad").await;
    for (content, why) in [
        ("{\"type\":\"wat\",\"series\":[{\"values\":[1]}]}".to_string(), "Unknown chart type"),
        ("{\"type\":\"bar\",\"series\":[]}".to_string(), "no series"),
        ("not a chart".to_string(), "needs a chart spec"),
        ("<svg viewBox=\"0 0 10 10\"><script>alert(1)</script></svg>".to_string(), "not allowed"),
        ("<svg viewBox=\"0 0 10 10\" onload=\"alert(1)\"><rect width=\"5\" height=\"5\"/></svg>".to_string(), "not allowed"),
        ("<svg viewBox=\"0 0 10 10\"><foreignObject><div>x</div></foreignObject></svg>".to_string(), "not allowed"),
        ("<svg viewBox=\"0 0 10 10\"><a href=\"javascript:alert(1)\"><rect width=\"5\" height=\"5\"/></a></svg>".to_string(), "not allowed"),
        ("<svg viewBox=\"0 0 10 10\"><image href=\"https://evil.example/x.png\"/></svg>".to_string(), "not allowed"),
        ("<!DOCTYPE svg [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><svg viewBox=\"0 0 10 10\"><text>&x;</text></svg>".to_string(), "entities"),
    ] {
        let (s, v) = r.call("POST", "/api/ai/projects/11/files", Some(json!({"name": "x", "format": "svg", "content": content}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{content}");
        assert!(v["detail"].as_str().unwrap().contains(why), "{content} -> {v}");
    }
    let f = r.make(json!({"name": "mark", "format": "svg", "content": "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><rect x=\"1\" y=\"1\" width=\"5\" height=\"5\" fill=\"#2563eb\"/></svg>"})).await;
    let svg = String::from_utf8(r.download(&f).await).unwrap();
    assert!(svg.contains("<rect") && !svg.contains("<script"));
    // too many numbers are capped, not refused
    let vals: Vec<i64> = (0..20_000).collect();
    let big = r.make(json!({"name": "big", "format": "svg", "chart": {"type": "line", "labels": vals, "series": [{"name": "s", "values": vals}]}})).await;
    assert!(big["size"].as_i64().unwrap() < 400_000);
}

#[tokio::test]
async fn svg_files_are_gm_only() {
    let r = rig("svggate").await;
    let f = r.make(json!({"name": "c", "format": "svg", "chart": {"type": "pie", "title": "Secret hoard", "labels": ["a", "b"], "series": [{"values": [1, 2]}]}})).await;
    common::add_user(&r.t, 7, "p@example.test", "player");
    let cookie = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    for p in [f["download_url"].as_str().unwrap(), f["view_url"].as_str().unwrap()] {
        let (s, _, body) = r.raw(&cookie, "GET", p, None).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        assert!(!String::from_utf8_lossy(&body).contains("Secret hoard"));
    }
    let (s, _, _) = r.raw(&cookie, "POST", "/api/ai/projects/11/files", Some(json!({"name": "x", "format": "svg", "chart": {"type": "bar", "series": [{"values": [1]}]}}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}
