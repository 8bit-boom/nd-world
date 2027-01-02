//! Starting a project's automation at session time: only when turned on, only by a GM's request, only for a confirmed session of that world that is on
//! now or that the GM picked, and once.
mod common;
use serde_json::{json, Value};

struct Rig {
    t: common::TestApp,
}

async fn rig(name: &str) -> Rig {
    let t = common::start(name).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute_batch("INSERT INTO ai_projects (id, world_id, name, notes) VALUES (11, 1, 'P', '');
        INSERT INTO worlds (id, slug, name) VALUES (2, 'other', 'Other'); INSERT INTO ai_projects (id, world_id, name, notes) VALUES (22, 2, 'Q', '');
        INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'location', 'Secret Vault', '', '', 0, '2026-12-03 10:00:00', '2026-12-03 10:00:00');").unwrap();
    Rig { t }
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }
    /// A session plan of `world` whose confirmed time is `minutes` from now
    fn session(&self, id: i64, world: i64, status: &str, minutes: i64) {
        let db = self.db();
        db.execute("INSERT INTO session_plans (id, world_id, title, notes, location, duration_min, status, confirmed_slot_id, created_at) VALUES (?1, ?2, ?3, '', '', 120, ?4, ?1, datetime('now'))",
            rusqlite::params![id, world, format!("Night {id}"), status]).unwrap();
        db.execute("INSERT INTO session_plan_slots (id, plan_id, world_id, starts_at, created_at) VALUES (?1, ?1, ?2, strftime('%Y-%m-%d %H:%M:%S.000000', 'now', ?3), datetime('now'))",
            rusqlite::params![id, world, format!("{minutes:+} minutes")]).unwrap();
    }
    async fn as_user(&self, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.as_user(method, path, &self.t.gm, body).await
    }
    async fn turn_on(&self) {
        let (s, b) = self.call("POST", "/api/ai/projects/11/schedule", Some(json!({"enabled": false, "mode": "audit", "live_start": true}))).await;
        assert_eq!((s, &b["live_start"]), (200, &json!(true)), "{b}");
    }
    async fn start(&self, body: Value) -> (u16, Value) {
        self.call("POST", "/api/ai/projects/11/live-start", Some(body)).await
    }
    fn nothing_ran(&self) {
        assert_eq!(self.count("SELECT COUNT(*) FROM ai_project_jobs"), 0);
        assert_eq!(self.count("SELECT COUNT(*) FROM ai_live_starts"), 0);
    }
}

#[tokio::test]
async fn it_is_off_until_turned_on_and_reading_the_state_starts_nothing() {
    let r = rig("live_off").await;
    r.session(1, 1, "confirmed", -10);
    let (s, b) = r.call("GET", "/api/ai/projects/11/live-start", None).await;
    assert_eq!((s, &b["enabled"], &b["active"]["plan_id"]), (200, &json!(false), &json!(1)), "{b}");
    let (s, b) = r.start(json!({})).await;
    assert_eq!(s, 409, "{b}");
    r.nothing_ran();
    r.turn_on().await;
    r.call("GET", "/api/ai/projects/11/live-start", None).await;
    r.nothing_ran();
    // a saved schedule that leaves it out turns it off again
    let (_, b) = r.call("POST", "/api/ai/projects/11/schedule", Some(json!({"enabled": false, "mode": "audit"}))).await;
    assert_eq!(b["live_start"], json!(false), "{b}");
    // the background loop never starts it, even with the session on
    r.turn_on().await;
    let cfg = r.t.cfg.clone();
    tokio::task::spawn_blocking(move || nd_gateway::world_workbench::run_due_schedules(&cfg)).await.unwrap();
    r.nothing_ran();
}

#[tokio::test]
async fn it_starts_once_per_session() {
    let r = rig("live_once").await;
    r.turn_on().await;
    r.session(1, 1, "confirmed", -10);
    let (s, b) = r.start(json!({})).await;
    assert_eq!((s, &b["session"]["plan_id"]), (200, &json!(1)), "{b}");
    let job = b["job_id"].as_i64().unwrap();
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_jobs WHERE playbook='scheduled_audit' AND json_extract(result_json,'$.trigger')='live' AND json_extract(result_json,'$.model')=0"), 1);
    for body in [json!({}), json!({"plan_id": 1})] {
        let (s, b) = r.start(body).await;
        assert_eq!((s, b["job_id"].as_i64()), (409, Some(job)), "{b}");
    }
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_jobs"), 1);
    let (_, b) = r.call("GET", "/api/ai/projects/11/live-start", None).await;
    assert_eq!(b["started"], json!(true), "{b}");
    // two requests at once start one run
    r.session(2, 1, "confirmed", -5);
    let (a, c) = tokio::join!(r.start(json!({"plan_id": 2})), r.start(json!({"plan_id": 2})));
    assert_eq!([a.0, c.0].iter().filter(|s| **s == 200).count(), 1, "{a:?} {c:?}");
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_jobs"), 2);
}

#[tokio::test]
async fn a_session_that_is_not_on_starts_only_when_picked_and_an_unconfirmed_one_never() {
    let r = rig("live_inactive").await;
    r.turn_on().await;
    let (s, b) = r.start(json!({})).await;
    assert_eq!(s, 409, "no session at all: {b}");
    r.session(1, 1, "confirmed", 600);
    r.session(2, 1, "confirmed", -600);
    r.session(3, 1, "cancelled", -10);
    r.session(4, 1, "open", -10);
    let (s, b) = r.start(json!({})).await;
    assert_eq!(s, 409, "later, over, cancelled and unconfirmed sessions are not on: {b}");
    for id in [3, 4] {
        let (s, b) = r.start(json!({"plan_id": id})).await;
        assert_eq!(s, 409, "{b}");
    }
    let (s, b) = r.start(json!({"plan_id": "1"})).await;
    assert_eq!(s, 400, "{b}");
    r.nothing_ran();
    let (s, b) = r.start(json!({"plan_id": 1})).await;
    assert_eq!((s, &b["session"]["on_now"]), (200, &json!(false)), "picked by the GM: {b}");
}

#[tokio::test]
async fn players_helpers_ended_sign_ins_and_other_worlds_start_nothing() {
    let r = rig("live_denied").await;
    r.turn_on().await;
    r.session(1, 1, "confirmed", -10);
    r.session(9, 2, "confirmed", -10);
    common::add_user(&r.t, 41, "helper@example.test", "assistant");
    common::add_user(&r.t, 42, "player@example.test", "player");
    let helper = common::login(&r.t, "helper@example.test", "pw-helper@example.test").await;
    let player = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    for cookie in [helper.as_str(), player.as_str(), ""] {
        for method in ["GET", "POST"] {
            let (s, b) = r.as_user(method, "/api/ai/projects/11/live-start", cookie, (method == "POST").then(|| json!({}))).await;
            assert!(s == 401 || s == 403, "{method}: {s} {b}");
            assert!(!b.to_string().contains("Night"), "{b}");
        }
        // pages a player or helper opens while the session is on start nothing
        for page in ["/", "/schedule", "/api/schedule/state", "/workbench"] {
            r.as_user("GET", page, cookie, None).await;
        }
    }
    r.nothing_ran();
    // another world: its project, and its session
    for (method, path, body) in [("GET", "/api/ai/projects/22/live-start", None), ("POST", "/api/ai/projects/22/live-start", Some(json!({}))), ("POST", "/api/ai/projects/11/live-start", Some(json!({"plan_id": 9})))] {
        let (s, b) = r.call(method, path, body).await;
        assert_eq!(s, 404, "{path}: {b}");
    }
    r.nothing_ran();
    // a sign-in that ended, and a GM who no longer is one
    r.db().execute("UPDATE users SET session_version = session_version + 1 WHERE is_gm = 1", []).unwrap();
    let (s, b) = r.start(json!({})).await;
    assert!(s == 401 || s == 403, "{s} {b}");
    r.db().execute("UPDATE users SET session_version = session_version - 1, is_gm = 0 WHERE is_gm = 1", []).unwrap();
    let (s, b) = r.start(json!({})).await;
    assert!(s == 401 || s == 403, "{s} {b}");
    r.nothing_ran();
}
