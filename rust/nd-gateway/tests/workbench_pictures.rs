//! (LM-21) Pictures against a mock Studio: a model loaded without pictures is sent none and the GM is told, pictures are scaled, and the agent's `look`
//! finds them by id only.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::StatusCode;
use base64::Engine;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct Rig {
    t: common::TestApp,
    seen: Arc<Mutex<Vec<Value>>>,
}

/// `model`: a name of its own for each test (what Studio reports is remembered per name). `vision`: what the status says, None = nothing about it.
async fn rig(name: &str, model: &'static str, vision: Option<bool>, replies: Vec<String>) -> Rig {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(replies)));
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    let (q2, s2) = (queue.clone(), seen.clone());
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (q, s) = (q2.clone(), s2.clone());
        async move {
            let reply = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                let mut st = json!({"active_model": model, "context_length": 32768});
                if let Some(v) = vision {
                    st["is_vision"] = json!(v);
                }
                return reply(st);
            }
            if path.ends_with("/models") {
                return reply(json!({"data": [{"id": model}]}));
            }
            let body: Value = serde_json::from_slice(&to_bytes(req.into_body(), 32 << 20).await.unwrap()).unwrap_or(Value::Null);
            s.lock().unwrap().push(body.clone());
            if model.contains("slow") && body["messages"][0]["content"].as_str().is_some_and(|s| s.starts_with("You describe pictures")) {
                tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            }
            // a description request: it carries a picture and no schema
            let text = if body["response_format"].is_null() && picture(&body).is_some() && body["messages"][0]["content"].as_str().is_some_and(|s| s.starts_with("You describe pictures")) {
                "A red door with the word HARBOUR.".to_string()
            } else {
                q.lock().unwrap().pop_front().unwrap_or_else(|| finish("(script ran out)"))
            };
            if body["stream"] == true {
                let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}}]}));
                return axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from(data)).unwrap();
            }
            reply(json!({"choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}]}))
        }
    }));
    let url = common::mock_studio(mock).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE app_settings SET llm_model = ?1", [model]).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, seen }
}

fn call(action: &str, args: Value) -> String {
    json!({"reasoning": "r", "action": action, "args": args}).to_string()
}
fn finish(answer: &str) -> String {
    call("finish", json!({"answer": answer}))
}

/// The first picture of a request: (mime, width, height)
fn picture(body: &Value) -> Option<(String, u32, u32)> {
    let url = body["messages"].as_array()?.iter().filter_map(|m| m["content"].as_array()).flatten().find_map(|p| p["image_url"]["url"].as_str())?;
    let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    Some((mime.to_string(), w, h))
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    fn png(&self, rel: &str, w: u32, h: u32) -> String {
        let path = self.t.dir.path().join("uploads").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::RgbImage::from_pixel(w, h, image::Rgb([200, 20, 20])).save(path).unwrap();
        format!("/uploads/{rel}")
    }
    fn entity(&self, id: i64, world: i64, name: &str, image: Option<&str>) {
        self.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, image_url, visible_to_players, created_at, updated_at) VALUES (?1, ?2, 'note', ?3, 's', '', ?4, 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", rusqlite::params![id, world, name, image]).unwrap();
    }
    /// A map file of a world with its picture
    fn map(&self, slug: &str, world: i64, name: &str, w: u32, h: u32) {
        let dir = self.t.dir.path().join("maps");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{slug}.json")), json!({"name": name, "world_id": world}).to_string()).unwrap();
        self.png(&format!("maps/{slug}.png"), w, h);
    }
    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {text}");
        serde_json::from_str(&text).unwrap()
    }
    async fn agent(&self, light: &str) -> Value {
        let jid = self.send("POST", "/api/ai/projects/11/agent", Some(json!({"goal": "What is on the pictures?", "light": light, "max_steps": 9}))).await["job_id"].as_i64().unwrap();
        // up to 60 s: a debug build scaling pictures on a busy CI machine is slow
        for _ in 0..2000 {
            let jobs = self.send("GET", "/api/ai/projects/11/jobs", None).await;
            if let Some(j) = jobs["jobs"].as_array().unwrap().iter().find(|j| j["id"] == jid && j["status"] != "running") {
                return j.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        panic!("job never finished");
    }
    /// One chat turn with a picture attached: (the model request, the saved message's details)
    async fn turn(&self, url: &str) -> (Value, String) {
        let body = json!({"text": "What is on it?", "think": "off", "tier": "off", "window": 32768, "ask_mode": "never", "light": "off",
            "system_template": "You answer.\n\nEVIDENCE:\n{{EVIDENCE}}", "attachments": [{"kind": "image", "url": url, "name": "door.png", "text": ""}]});
        let tid = self.send("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..400 {
            let v = self.send("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                let kept: String = self.db().query_row("SELECT messages_json FROM ai_project_chats ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
                return (self.seen.lock().unwrap().last().unwrap().clone(), kept);
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        panic!("the turn never finished");
    }
}

#[tokio::test]
async fn a_chat_picture_is_scaled_to_1600_and_a_map_to_2048() {
    let r = rig("pictures_scaled", "seeing-27b", Some(true), vec!["A door.".into(), "A map.".into(), "Small.".into()]).await;
    let (sent, _) = r.turn(&r.png("chat/big.png", 3200, 1000)).await;
    assert_eq!(picture(&sent), Some(("image/jpeg".into(), 1600, 500)));
    let (sent, _) = r.turn(&r.png("maps/city.png", 4096, 4096)).await;
    assert_eq!(picture(&sent), Some(("image/jpeg".into(), 2048, 2048)));
    // a small one goes as it is
    let (sent, _) = r.turn(&r.png("chat/small.png", 80, 40)).await;
    assert_eq!(picture(&sent), Some(("image/png".into(), 80, 40)));
}

#[tokio::test]
async fn a_model_without_pictures_is_sent_none_and_the_gm_is_told() {
    let r = rig("pictures_blind", "blind-27b", Some(false), vec!["I cannot see it.".into()]).await;
    let url = r.png("chat/door.png", 300, 200);
    r.db().execute("INSERT INTO ai_media_reads (world_id,url,kind,size,mtime,text,model,created_at) VALUES (1,?1,'image',1,1,'A green hatch','m',1)", [&url]).unwrap();
    let meta = std::fs::metadata(r.t.dir.path().join("uploads/chat/door.png")).unwrap();
    let mtime = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    r.db().execute("UPDATE ai_media_reads SET size=?1, mtime=?2", rusqlite::params![meta.len() as i64, mtime]).unwrap();
    let (sent, kept) = r.turn(&url).await;
    assert!(picture(&sent).is_none(), "{sent}");
    let last = sent["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
    assert!(last.contains("loaded without pictures") && last.contains("A stored description of it: A green hatch") && last.contains("door.png (a picture, not sent)"), "{last}");
    assert!(kept.contains("The loaded model cannot read pictures, so 1 attached picture was not sent."), "{kept}");
}

#[tokio::test]
async fn an_unknown_answer_about_pictures_sends_them_as_before() {
    let r = rig("pictures_unknown", "quiet-27b", None, vec!["A door.".into()]).await;
    let (sent, _) = r.turn(&r.png("chat/door.png", 300, 200)).await;
    assert_eq!(picture(&sent).map(|p| (p.1, p.2)), Some((300, 200)));
}

#[tokio::test]
async fn the_agent_looks_at_entities_and_maps_of_this_world_by_id() {
    let look = |a: Value| call("look", a);
    let r = rig("pictures_look", "looking-27b", Some(true), vec![
        look(json!({})), look(json!({"entity_id": 902})), look(json!({"map": "other"})), look(json!({"map": "../../app"})),
        look(json!({"entity_id": 901})), look(json!({"map": "harbour", "question": "Where is the gate?"})), finish("A red door."),
    ]).await;
    r.db().execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).unwrap();
    let portrait = r.png("portraits/a.png", 2000, 2000);
    r.entity(901, 1, "Door", Some(&portrait));
    r.entity(902, 2, "Theirs", Some(&portrait));
    r.map("harbour", 1, "Harbour", 3000, 1500);
    r.map("other", 2, "Elsewhere", 100, 100);
    let job = r.agent("off").await;
    assert_eq!(job["status"], "completed", "{job}");
    let sent = r.seen.lock().unwrap().clone();
    let pictures: Vec<(u32, u32, i64, String)> = sent.iter().filter_map(|b| picture(b).map(|p| (p.1, p.2, b["max_tokens"].as_i64().unwrap_or(0), b["messages"][1]["content"][0]["text"].as_str().unwrap().to_string()))).collect();
    assert_eq!(pictures.len(), 2, "only the two that are this world's: {pictures:?}");
    assert_eq!((pictures[0].0, pictures[0].1, pictures[0].2), (1600, 1600, 500));
    assert_eq!((pictures[1].0, pictures[1].1, pictures[1].2), (2048, 1024, 1200));
    assert!(pictures[1].3.contains("Answer this too: Where is the gate?"), "{}", pictures[1].3);
    let told: Vec<String> = sent.iter().filter(|b| !b["response_format"].is_null()).map(|b| b["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string()).collect();
    assert!(told[1].contains("harbour = Harbour") && !told[1].contains("Elsewhere"), "{}", told[1]);
    assert!(told[2].contains("There is no entity #902 in this world"), "{}", told[2]);
    assert!(told[3].contains("There is no map with the id “other”"), "{}", told[3]);
    assert!(told[4].contains("There is no map with the id"), "{}", told[4]);
    assert!(told[5].contains("A red door with the word HARBOUR."), "{}", told[5]);
    // the manual names the tool and its limit
    let system = sent[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("\"look\"") && system.contains("6 a run"), "{system}");
}

#[tokio::test]
async fn a_compact_model_gets_two_looks_and_a_small_one_none() {
    let look = |q: &str| call("look", json!({"entity_id": 901, "question": q}));
    let r = rig("pictures_limit", "limited-27b", Some(true), vec![look("a"), look("b"), look("c"), finish("done"), finish("done")]).await;
    r.entity(901, 1, "Door", Some(&r.png("p/a.png", 100, 100)));
    let job = r.agent("compact").await;
    assert_eq!(job["status"], "completed", "{job}");
    let sent = r.seen.lock().unwrap().clone();
    assert_eq!(sent.iter().filter(|b| picture(b).is_some()).count(), 2);
    assert!(sent.iter().any(|b| b.to_string().contains("All 2 looks of this run are used")));
    r.seen.lock().unwrap().clear();
    r.agent("on").await;
    assert!(!r.seen.lock().unwrap()[0].to_string().contains("\\\"look\\\""), "not offered to a small model");
}

#[tokio::test]
async fn a_model_without_pictures_is_told_so_by_look() {
    let r = rig("pictures_look_blind", "sightless-27b", Some(false), vec![call("look", json!({"entity_id": 901})), finish("I cannot see it.")]).await;
    r.entity(901, 1, "Door", Some(&r.png("p/a.png", 100, 100)));
    let job = r.agent("off").await;
    assert_eq!(job["status"], "completed", "{job}");
    let sent = r.seen.lock().unwrap().clone();
    assert!(sent.iter().all(|b| picture(b).is_none()));
    assert!(sent[1].to_string().contains("loaded without pictures, so nothing was sent"));
}

/// Pass 2c: the pictures of tagged and named entries (docs/WORKBENCH_PRIMARY.md)
impl Rig {
    /// One chat turn about the entries: (every model request of it, the turn as the page reads it)
    async fn read(&self, extra: Value) -> (Vec<Value>, Value) {
        self.seen.lock().unwrap().clear();
        let mut body = json!({"text": "Who is at the door?", "think": "off", "tier": "off", "window": 32768, "ask_mode": "never", "light": "off",
            "system_template": "You answer.\n\nEVIDENCE:\n{{EVIDENCE}}"});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let tid = self.send("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..400 {
            let v = self.send("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                return (self.seen.lock().unwrap().clone(), v);
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        panic!("the turn never finished");
    }
}

fn described(sent: &[Value]) -> usize {
    sent.iter().filter(|b| b["messages"][0]["content"].as_str().is_some_and(|s| s.starts_with("You describe pictures"))).count()
}

fn states(view: &Value) -> Vec<String> {
    view["message"]["pictures"].as_array().map(|a| a.iter().map(|p| p["state"].as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

fn all_text(sent: &[Value]) -> String {
    sent.iter().map(|b| format!("{}{}", common::prompt_of(b), b)).collect::<Vec<_>>().join("\n")
}

fn kept(list: &[(&str, bool)]) -> String {
    json!(list.iter().enumerate().map(|(i, (url, visible))| json!({"uid": format!("k{i}"), "url": url, "caption": "", "visible": visible})).collect::<Vec<_>>()).to_string()
}

#[tokio::test]
async fn an_avif_portrait_is_looked_at_like_any_other() {
    let r = rig("entries_avif", "seeing-entries-27b", Some(true), vec!["One.".into()]).await;
    let url = r.png("portraits/mara.avif", 64, 48);
    r.entity(901, 1, "Mara Voss", Some(&url));
    let (sent, view) = r.read(json!({"primary": [901]})).await;
    assert_eq!((described(&sent), states(&view)), (1, vec!["looked".to_string()]), "{view}");
    // without ffmpeg (which the image ships) the file goes as it is
    if std::process::Command::new("ffmpeg").arg("-version").output().is_ok() {
        assert_eq!(picture(&sent[0]), Some(("image/png".into(), 64, 48)), "sent in a kind the model reads");
    }
}

#[tokio::test]
async fn a_tagged_portrait_is_looked_at_once_sent_smaller_and_left_as_it_is() {
    let r = rig("entries_portrait", "seeing-entries-27b", Some(true), vec!["One.".into(), "Two.".into(), "Three.".into()]).await;
    let url = r.png("portraits/mara.png", 3000, 1500);
    r.entity(901, 1, "Mara Voss", Some(&url));
    let file = r.t.dir.path().join("uploads/portraits/mara.png");
    let before = std::fs::read(&file).unwrap();
    let (sent, view) = r.read(json!({"primary": [901]})).await;
    assert_eq!(described(&sent), 1);
    assert_eq!(picture(&sent[0]), Some(("image/jpeg".into(), 1600, 800)));
    assert_eq!(states(&view), ["looked"], "{view}");
    assert_eq!(view["message"]["pictures"][0]["label"], "portrait of Mara Voss");
    assert_eq!(view["message"]["pictures"][0]["scaled"], true);
    let answer = sent.last().unwrap();
    assert!(answer.to_string().contains("A red door with the word HARBOUR."), "{answer}");
    assert_eq!(picture(answer).map(|p| p.1), Some(1600), "a large model is shown it as well");
    assert!(answer.to_string().contains("PICTURES SENT WITH THIS MESSAGE"), "{answer}");
    assert_eq!(std::fs::read(&file).unwrap(), before, "the stored file is not touched");

    let chat = view["chat_id"].as_i64().unwrap();
    let (sent, view) = r.read(json!({"chat_id": chat})).await;
    assert_eq!((described(&sent), states(&view)), (0, vec!["known".to_string()]), "not looked at again");
    r.png("portraits/mara.png", 100, 100);
    let (sent, view) = r.read(json!({"chat_id": chat})).await;
    assert_eq!((described(&sent), states(&view)), (1, vec!["looked".to_string()]), "a changed file is");
    // "Look at pictures": off lists none
    let (sent, view) = r.read(json!({"chat_id": chat, "look": "off"})).await;
    assert_eq!((described(&sent), states(&view).len()), (0, 0));
    assert!(picture(sent.last().unwrap()).is_none());
    assert_eq!(common::send(&r.t.app, "POST", "/api/ai/projects/11/turns", &r.t.gm, Some(json!({"text": "x", "look": "all"})), &[]).await.0.as_u16(), 422);
}

#[tokio::test]
async fn a_smaller_model_looks_at_fewer_and_tagged_only_leaves_named_entries_alone() {
    let r = rig("entries_limits", "seeing-limits-9b", Some(true), vec!["One.".into(), "Two.".into()]).await;
    let urls: Vec<String> = (0..3).map(|i| r.png(&format!("k/{i}.png"), 40 + i, 40)).collect();
    r.entity(901, 1, "Harbour", Some(&urls[0]));
    r.db().execute("UPDATE entities SET media_images_json=?1 WHERE id=901", [kept(&[(&urls[1], true), (&urls[2], true)])]).unwrap();
    r.entity(902, 1, "Lighthouse", Some(&r.png("p/light.png", 50, 50)));
    let (sent, view) = r.read(json!({"primary": [901], "light": "compact", "window": 16000, "text": "And the Lighthouse?"})).await;
    assert_eq!(described(&sent), 2);
    assert_eq!(states(&view), ["looked", "looked", "limit", "limit"], "{view}");
    let order: Vec<&str> = view["message"]["pictures"].as_array().unwrap().iter().map(|p| p["entity"].as_str().unwrap()).collect();
    assert_eq!(order, ["Harbour", "Lighthouse", "Harbour", "Harbour"], "every entry gets one before any gets a second");
    assert!(picture(sent.last().unwrap()).is_none(), "a small window gets descriptions only");

    let (_, view) = r.read(json!({"primary": [], "text": "And the Lighthouse?", "look": "tagged", "chat_id": view["chat_id"]})).await;
    assert_eq!(states(&view), ["known"], "{view}");
}

#[tokio::test]
async fn a_blind_model_is_sent_no_picture_and_says_so() {
    let r = rig("entries_blind", "blind-entries-27b", Some(false), vec!["No.".into()]).await;
    r.entity(901, 1, "Mara Voss", Some(&r.png("p/a.png", 40, 40)));
    let (sent, view) = r.read(json!({"primary": [901]})).await;
    assert!(sent.iter().all(|b| picture(b).is_none()));
    assert_eq!(states(&view), ["blind"], "{view}");
    assert!(view["message"]["model_tier"].as_str().unwrap().contains("This model was loaded without its vision part"), "{view}");
    assert!(all_text(&sent).contains("do not guess what is in them"), "{}", all_text(&sent));
}

#[tokio::test]
async fn a_hidden_picture_never_reaches_an_image_prompt() {
    let r = rig("entries_hidden", "seeing-hidden-27b", Some(true), vec!["One.".into(), "Two.".into(), "Three.".into()]).await;
    let (open, secret) = (r.png("k/open.png", 40, 40), r.png("k/secret.png", 41, 41));
    r.entity(901, 1, "Vault", Some(&open));
    r.db().execute("UPDATE entities SET visible_to_players=1, media_images_json=?1 WHERE id=901", [kept(&[(&secret, false)])]).unwrap();
    let (sent, view) = r.read(json!({"primary": [901]})).await;
    assert_eq!(states(&view), ["looked", "looked"], "{view}");
    assert!(all_text(&sent).contains("GM-only"), "the GM's own answer may use it, marked");
    r.db().execute("UPDATE ai_media_reads SET text='A SECRETALTAR behind the wall.' WHERE url=?1", [&secret]).unwrap();
    // tagged, and found by the search
    for primary in [json!([901]), json!([])] {
        let (sent, view) = r.read(json!({"primary": primary, "text": "krea 2 portrait prompt of the Vault", "image_mode": true})).await;
        let text = all_text(&sent);
        assert!(!text.contains("SECRETALTAR") && !text.contains("secret.png"), "{text}");
        assert!(sent.iter().all(|b| b.to_string().matches("data:image").count() <= 1));
        assert!(!view["message"]["pictures"].to_string().contains("secret.png"), "{view}");
    }
}

#[tokio::test]
async fn a_large_picture_works_a_broken_one_does_not_break_the_answer_and_other_worlds_are_refused() {
    let r = rig("entries_files", "seeing-files-27b", Some(true), vec!["Fine.".into()]).await;
    let big = r.t.dir.path().join("uploads/big.png");
    std::fs::create_dir_all(big.parent().unwrap()).unwrap();
    let mut x = 7u32;
    image::RgbImage::from_fn(2400, 1800, |_, _| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        image::Rgb([(x >> 8) as u8, (x >> 16) as u8, (x >> 24) as u8])
    }).save(&big).unwrap();
    assert!(std::fs::metadata(&big).unwrap().len() > 12 * 1024 * 1024);
    std::fs::write(r.t.dir.path().join("uploads/bad.png"), b"not a picture").unwrap();
    r.entity(901, 1, "Big", Some("/uploads/big.png"));
    r.entity(902, 1, "Bad", Some("/uploads/bad.png"));
    let (sent, view) = r.read(json!({"primary": [901, 902]})).await;
    assert_eq!((view["status"].as_str(), states(&view)), (Some("done"), vec!["looked".to_string(), "failed".to_string()]), "{view}");
    assert_eq!(picture(&sent[0]).map(|p| p.1), Some(1600));

    // "Look again" replaces the description; only a picture of an entry of this world, only for the GM
    let route = "/api/ai/projects/11/pictures/look";
    let again = r.send("POST", route, Some(json!({"entity_id": 901, "url": "/uploads/big.png", "again": true}))).await;
    assert_eq!(again["description"], "A red door with the word HARBOUR.");
    r.db().execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).unwrap();
    r.entity(903, 2, "Theirs", Some(&r.png("p/theirs.png", 40, 40)));
    common::add_user(&r.t, 50, "p@example.test", "player");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    for (cookie, body, status) in [
        (&r.t.gm, json!({"entity_id": 903, "url": "/uploads/p/theirs.png"}), 404),
        (&r.t.gm, json!({"entity_id": 901, "url": "/uploads/p/theirs.png"}), 404),
        (&player, json!({"entity_id": 901, "url": "/uploads/big.png"}), 403),
    ] {
        assert_eq!(common::send(&r.t.app, "POST", route, cookie, Some(body.clone()), &[]).await.0.as_u16(), status, "{body}");
    }
}

#[tokio::test]
async fn looking_can_be_skipped() {
    let r = rig("entries_skip", "seeing-slow-27b", Some(true), vec!["Fine.".into()]).await;
    r.entity(901, 1, "Mara Voss", Some(&r.png("p/a.png", 40, 40)));
    let started = std::time::Instant::now();
    let body = json!({"text": "Who?", "think": "off", "tier": "off", "window": 32768, "ask_mode": "never", "light": "off", "system_template": "GM {{EVIDENCE}}", "primary": [901]});
    let tid = r.send("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
    let at = format!("/api/ai/projects/11/turns/{tid}");
    let mut skipped = false;
    for _ in 0..600 {
        let v = r.send("GET", &at, None).await;
        if v["status"] != "running" {
            assert!(skipped && states(&v) == ["skipped"], "{v}");
            assert!(started.elapsed().as_secs() < 15, "it did not wait for the model");
            return;
        }
        if !skipped && v["phase"] == "looking" {
            assert_eq!(v["note"], "Looking at the portrait of Mara Voss (1 of 1)");
            assert_eq!(r.send("POST", &format!("{at}/skip-look"), Some(json!({}))).await["ok"], true);
            skipped = true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    panic!("the turn never finished");
}

/// (Pass 4) A batch and drafts from a text look at a tagged entry's picture first and are told what is on it
#[tokio::test]
async fn making_entries_reads_the_pictures_of_tagged_entries() {
    let made = json!({"entities": [{"name": "Door Keeper", "kind": "character", "summary": "Keeps the door.", "body": "Keeps the red door."}]}).to_string();
    let r = rig("make_with_pictures", "qwen-vl-make", Some(true), vec![made.clone()]).await;
    let door = r.png("world1/door.png", 40, 30);
    r.entity(811, 1, "Red Door", Some(&door));
    let v = r.send("POST", "/api/ai/projects/11/drafts/from-text", Some(json!({"text": "Someone keeps it.", "primary": [811]}))).await;
    assert_eq!(v["pictures"][0]["state"], "looked", "{v}");
    assert_eq!(v["read"][0]["id"], 811, "{v}");
    let seen = r.seen.lock().unwrap();
    assert!(picture(&seen[0]).is_some(), "the picture is looked at first");
    assert!(common::prompt_of(&seen[1]).contains("A red door with the word HARBOUR."), "{}", seen[1]);
}
