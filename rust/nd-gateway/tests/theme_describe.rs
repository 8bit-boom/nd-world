//! TH-14: "Describe the theme" with a mock model. The answer becomes the person's draft and never the live theme, whatever the model sends back (fenced,
//! `field: value` lines, cut off, words outside the lists, markup in the name, a script in a drawing); stopping a background run keeps nothing.
mod common;
use axum::http::StatusCode;
use axum::{body::Body, extract::Request, Json, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Mock {
    answers: Arc<Mutex<Vec<(String, u64)>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Mock {
    fn say(&self, list: &[&str]) {
        *self.answers.lock().unwrap() = list.iter().map(|s| (s.to_string(), 0)).collect();
        self.asked.lock().unwrap().clear();
    }
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

async fn model(mock: Mock) -> String {
    common::mock_studio(Router::new().fallback(move |req: Request<Body>| {
        let mock = mock.clone();
        async move {
            if !req.uri().path().ends_with("/chat/completions") {
                return Json(json!({"data": [{"id": "qwen-test"}]}));
            }
            let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap();
            mock.asked.lock().unwrap().push(String::from_utf8_lossy(&body).to_string());
            // the last answer is repeated once the list is used up
            let (content, wait) = {
                let mut list = mock.answers.lock().unwrap();
                if list.len() > 1 { list.remove(0) } else { list.first().cloned().unwrap_or_default() }
            };
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            Json(json!({"choices": [{"message": {"content": content}, "finish_reason": "stop"}]}))
        }
    }))
    .await
}

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn live(t: &common::TestApp) -> (String, Option<String>) {
    db(t).query_row("SELECT accent, theme_json FROM worlds WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

fn draft(t: &common::TestApp, user: i64) -> Option<Value> {
    db(t).query_row("SELECT theme_json FROM world_theme_drafts WHERE world_id = 1 AND user_id = ?1", [user], |r| r.get::<_, String>(0)).ok().map(|s| serde_json::from_str(&s).unwrap())
}

async fn ask(t: &common::TestApp, cookie: &str, body: Value) -> (StatusCode, Value) {
    let (s, _, b) = common::send(&t.app, "POST", "/worlds/1/theme/draft/describe", cookie, Some(body), &[]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

const GOOD: &str = r##"{"name": "The Gold Worm", "base": "dark", "seed": "#d9a441", "feel": "warm", "shape": "soft", "font_mood": "book", "title_style": "engraved", "emblem": "ouroboros", "emblem_motion": "turn", "background": "stone", "ambience": "embers", "frame": "gilded"}"##;

async fn gm_id(t: &common::TestApp) -> i64 {
    db(t).query_row("SELECT id FROM users WHERE is_gm = 1", [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn whatever_the_model_sends_the_result_is_a_draft_and_the_live_theme_stays() {
    let t = common::start("describe.db").await;
    let mock = Mock::default();
    common::point_ai_at(&t, &model(mock.clone()).await);
    let gm = gm_id(&t).await;
    let before = live(&t);

    // no model set up yet is covered below; a good answer
    mock.say(&[GOOD]);
    let (s, v) = ask(&t, &t.gm, json!({"description": "a gold worm turning in the dark"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["fields"]["emblem"], "ouroboros");
    let d = draft(&t, gm).unwrap();
    assert_eq!(d["name"], "The Gold Worm");
    assert_eq!(d["hero"]["emblem"]["layers"][0]["builtin"], "ouroboros");
    assert!(mock.asked()[0].contains("gold worm") && mock.asked()[0].contains("ouroboros"), "the lists are in the prompt");

    for (label, answer, name) in [
        ("fenced", format!("Sure! Here it is:\n```json\n{}\n```\nEnjoy.", GOOD.replace("The Gold Worm", "Fenced")), "Fenced"),
        ("lines", "name: Lines\nbase: dark\nseed: gold\nemblem: a slowly turning worm\nbackground: stone\n".to_string(), "Lines"),
        ("cut off", "{\"name\": \"Cut\", \"base\": \"dark\", \"seed\": \"#336699\", \"feel\": \"vi".to_string(), "Cut"),
        ("markup in the name", "{\"name\": \"</style><script>x</script>\", \"base\": \"light\"}".to_string(), "/style  script x /script"),
    ] {
        mock.say(&[&answer]);
        let (s, v) = ask(&t, &t.gm, json!({"description": label})).await;
        assert_eq!(s, StatusCode::OK, "{label}: {v}");
        let d = draft(&t, gm).unwrap();
        assert_eq!(d["name"], name, "{label}");
        assert!(!d.to_string().contains('<'), "{label}: {d}");
        assert_eq!(live(&t), before, "{label}: the live theme is unchanged");
    }

    // words outside every list: nothing is made of them
    let kept = draft(&t, gm);
    mock.say(&["{\"name\": \"Nope\", \"emblem\": \"zzzz\", \"background\": \"qqqq\"}"]);
    let (s, v) = ask(&t, &t.gm, json!({"description": "nonsense"})).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{v}");
    mock.say(&["I would rather not."]);
    let (s, _) = ask(&t, &t.gm, json!({"description": "refusal"})).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert_eq!(draft(&t, gm), kept, "the draft that was there is kept");

    // another take keeps what the model does not say again, and `darker` is kept as a promise
    mock.say(&["{\"name\": \"Deeper\", \"base\": \"light\"}"]);
    let previous = json!({"name": "Old", "emblem": "ouroboros", "seed": "#d9a441", "base": "light"});
    let (s, v) = ask(&t, &t.gm, json!({"description": "worm", "change": "darker", "fields": previous})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["fields"]["base"], "dark");
    assert_eq!(v["fields"]["emblem"], "ouroboros");
    assert!(mock.asked()[0].contains("darker") && mock.asked()[0].contains("Your last choice"));
    assert_eq!(live(&t), before);
}

#[tokio::test]
async fn a_drawing_with_a_script_is_refused_and_a_clean_one_becomes_the_emblem() {
    let t = common::start("describe_draw.db").await;
    let mock = Mock::default();
    common::point_ai_at(&t, &model(mock.clone()).await);
    let gm = gm_id(&t).await;
    let before = live(&t);
    let bad = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><script>alert(1)</script></svg>";
    let good = "Here: <svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 400 400'><circle cx='200' cy='200' r='150' fill='#e8b84a'/></svg>";

    mock.say(&[bad, bad]);
    let (s, v) = ask(&t, &t.gm, json!({"description": "a worm", "draw": true})).await;
    assert_eq!((s, v["drawn"].clone()), (StatusCode::OK, json!(false)), "{v}");
    assert_eq!(mock.asked().len(), 2, "asked again once");
    assert!(mock.asked()[1].contains("was refused"));
    assert_eq!(draft(&t, gm), None);

    mock.say(&[bad, good]);
    let (s, v) = ask(&t, &t.gm, json!({"description": "a worm", "draw": true})).await;
    assert_eq!((s, v["drawn"].clone()), (StatusCode::OK, json!(true)), "{v}");
    let d = draft(&t, gm).unwrap();
    assert_eq!(d["hero"]["emblem"]["layers"][0]["asset"], "drawn");
    assert!(d["assets"]["drawn"]["url"].as_str().unwrap().starts_with("/uploads/themes/1/"));
    assert!(!d.to_string().contains("alert"));
    assert_eq!(live(&t), before);
}

#[tokio::test]
async fn the_gm_and_the_owner_only_and_clear_answers_for_bad_requests() {
    let t = common::start("describe_roles.db").await;
    for (id, who) in [(2, "owner"), (3, "assistant"), (4, "player")] {
        common::add_user(&t, id, &format!("{who}@x.test"), who);
    }
    db(&t).execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).unwrap();
    let body = json!({"description": "a worm"});
    // nothing is set up: said plainly
    db(&t).execute("UPDATE app_settings SET llm_url = '', llm_api_key = ''", []).unwrap();
    let (s, v) = ask(&t, &t.gm, body.clone()).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("Settings"), "{v}");

    let mock = Mock::default();
    mock.say(&[GOOD]);
    common::point_ai_at(&t, &model(mock.clone()).await);
    let owner = common::login(&t, "owner@x.test", "pw-owner@x.test").await;
    assert_eq!(ask(&t, &owner, body.clone()).await.0, StatusCode::OK);
    for who in ["assistant", "player"] {
        let c = common::login(&t, &format!("{who}@x.test"), &format!("pw-{who}@x.test")).await;
        assert_eq!(ask(&t, &c, body.clone()).await.0, StatusCode::FORBIDDEN, "{who}");
    }
    let s = ask(&t, "", body.clone()).await.0;
    assert!(s == StatusCode::UNAUTHORIZED || s.is_redirection(), "{s}");
    let (s, _, _) = common::send(&t.app, "POST", "/worlds/2/theme/draft/describe", &owner, Some(body.clone()), &[]).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _, _) = common::send(&t.app, "POST", "/worlds/99/theme/draft/describe", &t.gm, Some(body), &[]).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    for bad in [json!({}), json!({"description": "   "}), json!({"description": "x".repeat(2001)}), json!({"description": "x", "change": "bigger"})] {
        assert_eq!(ask(&t, &t.gm, bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(mock.asked().len(), 1, "only the allowed request reached the model");
}

#[tokio::test]
async fn a_background_run_answers_with_a_task_and_stopping_it_keeps_nothing() {
    let t = common::start("describe_bg.db").await;
    let mock = Mock::default();
    common::point_ai_at(&t, &model(mock.clone()).await);
    let gm = gm_id(&t).await;
    let bg = [("X-ND-Background", "1")];
    let start = |description: &str| common::send(&t.app, "POST", "/worlds/1/theme/draft/describe", &t.gm, Some(json!({"description": description})), &bg);
    let status = |id: &str| {
        let path = format!("/api/ai/tasks/{id}");
        let t = &t;
        async move { serde_json::from_str::<Value>(&common::send(&t.app, "GET", &path, &t.gm, None, &[]).await.2).unwrap_or(Value::Null) }
    };

    *mock.answers.lock().unwrap() = vec![(GOOD.to_string(), 5_000)];
    let (s, _, b) = start("slow").await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let id = serde_json::from_str::<Value>(&b).unwrap()["task_id"].as_str().unwrap().to_string();
    for _ in 0..100 {
        if !mock.asked().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (s, _, _) = common::send(&t.app, "DELETE", &format!("/api/ai/tasks/{id}"), &t.gm, None, &[]).await;
    assert!(s.is_success(), "{s}");
    tokio::time::sleep(std::time::Duration::from_millis(5_600)).await;
    assert_eq!(draft(&t, gm), None, "a stopped run keeps nothing");

    mock.say(&[GOOD]);
    let (s, _, b) = start("quick").await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let id = serde_json::from_str::<Value>(&b).unwrap()["task_id"].as_str().unwrap().to_string();
    let mut last = Value::Null;
    for _ in 0..100 {
        last = status(&id).await;
        if last["status"] == "done" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(last["status"], "done", "{last}");
    assert_eq!(draft(&t, gm).unwrap()["name"], "The Gold Worm");
}

#[test]
fn the_answer_schema_has_no_null_and_every_field_is_required() {
    let s = nd_gateway::theme::ai::schema_of_answer();
    fn walk(v: &Value) {
        match v {
            Value::Null => panic!("null in the schema"),
            Value::String(w) => assert_ne!(w, "null"),
            Value::Array(a) => a.iter().for_each(walk),
            Value::Object(o) => o.values().for_each(walk),
            _ => {}
        }
    }
    walk(&s);
    let props = s["properties"].as_object().unwrap();
    assert_eq!(s["required"].as_array().unwrap().len(), props.len());
}
