//! Audit findings and scheduled audits: rule checks that only report, reviewable findings, the audit job (pause, continue, cancel), the schedule's
//! gate and the model's opt-in. Studio is a mock that counts what it is asked.
mod common;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Default)]
struct Studio {
    calls: Arc<AtomicUsize>,
    delay_ms: Arc<AtomicU64>,
}

struct Rig {
    t: common::TestApp,
    s: Studio,
}

async fn rig(name: &str) -> Rig {
    let s = Studio::default();
    let router = {
        let s = s.clone();
        axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
            let s = s.clone();
            async move {
                let reply = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
                if !req.uri().path().ends_with("/chat/completions") {
                    return reply(json!({"data": [{"id": "qwen-test"}]}));
                }
                s.calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(s.delay_ms.load(Ordering::SeqCst))).await;
                reply(json!({"choices": [{"message": {"content": "{\"reasoning\": \"\", \"findings\": []}"}}]}))
            }
        }))
    };
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, s }
}

impl Rig {
    async fn as_user(&self, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.as_user(method, path, &self.t.gm, body).await
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    fn exec(&self, sql: &str) {
        // old data holds links to rows that are gone: the checks exist for it
        self.db().execute_batch(&format!("PRAGMA foreign_keys=OFF; {sql}")).unwrap();
    }
    fn count(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }
    fn entity(&self, id: i64, name: &str, body: &str, updated: &str) {
        self.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, 's', ?3, 0, ?4, ?4)", rusqlite::params![id, name, body, updated]).unwrap();
    }
    async fn findings(&self, status: &str) -> Vec<Value> {
        let (s, b) = self.call("GET", &format!("/api/ai/projects/11/findings?status={status}"), None).await;
        assert_eq!(s, 200, "{b}");
        b["findings"].as_array().unwrap().clone()
    }
    async fn check_now(&self, model: bool) -> i64 {
        let (s, b) = self.call("POST", "/api/ai/projects/11/audit/run", Some(json!({"model": model}))).await;
        assert_eq!(s, 200, "{b}");
        b["job_id"].as_i64().unwrap()
    }
    fn job(&self, id: i64) -> (String, Value) {
        let (status, result): (String, String) = self.db().query_row("SELECT status, result_json FROM ai_project_jobs WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        (status, serde_json::from_str(&result).unwrap())
    }
    async fn wait_status(&self, id: i64, want: &str) {
        for _ in 0..1200 {
            if self.job(id).0 == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("job {id} never became {want}: {:?}", self.job(id));
    }
    async fn run_schedules(&self) {
        self.exec("UPDATE ai_project_schedules SET next_run_at=1");
        let cfg = self.t.cfg.clone();
        tokio::task::spawn_blocking(move || nd_gateway::world_workbench::run_due_schedules(&cfg)).await.unwrap();
    }
    /// Continue, once the stopped call has ended
    async fn resume(&self, id: i64) {
        for _ in 0..200 {
            let (s, b) = self.call("POST", &format!("/api/ai/projects/11/jobs/{id}/restart"), None).await;
            if s == 200 {
                return;
            }
            assert_eq!(s, 409, "{b}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("job {id} could not be continued");
    }
    /// One problem of each kind the rules look for
    fn broken_world(&self) {
        self.entity(901, "Harbour Gate", "The [[Sunken Archive]] lies below.", "2026-12-20 10:00:00.000000");
        self.entity(902, "Iron Guild", "Smiths.", "2026-12-01 10:00:00.000000");
        self.exec("INSERT INTO entity_links (source_id, target_id) VALUES (901, 999); INSERT INTO entity_links (source_id, target_id) VALUES (902, 902);
            INSERT INTO facts (id, world_id, content, visible_to_players, created_at, updated_at) VALUES (77, 1, 'The Harbour Gate is shut.', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000');
            INSERT INTO ai_project_sources (world_id, project_id, kind, ref, title, included, status, full_text) VALUES (1, 11, 'entity', '998', 'Lost page', 1, 'live', 'old');
            INSERT INTO ai_project_sources (world_id, project_id, kind, ref, title, included, status, full_text) VALUES (1, 11, 'entity', '902', 'Iron Guild', 1, 'live', 'an older copy');
            INSERT INTO ai_chat_turns (id, world_id, project_id, chat_id, status, text, citations_json) VALUES (5, 1, 11, 3, 'done', 'The Iron Guild rules the whole coast.',
              '[{\"id\":\"S1\",\"title\":\"Iron Guild (organization)\",\"kind\":\"entity\",\"ref\":\"902\"},{\"id\":\"S2\",\"title\":\"Old\",\"kind\":\"quest\",\"ref\":\"404\"}]');");
    }
}

fn world_snapshot(r: &Rig) -> String {
    let db = r.db();
    let mut out = String::new();
    for sql in ["SELECT group_concat(id || name || coalesce(body,'') || coalesce(updated_at,''), ';') FROM entities", "SELECT group_concat(source_id || '-' || target_id, ';') FROM entity_links",
        "SELECT group_concat(content, ';') FROM facts", "SELECT group_concat(ref || coalesce(full_text,''), ';') FROM ai_project_sources WHERE kind='entity'"] {
        out.push_str(&db.query_row(sql, [], |x| x.get::<_, Option<String>>(0)).unwrap().unwrap_or_default());
    }
    out
}

#[tokio::test]
async fn an_audit_reports_each_kind_of_problem_and_changes_nothing() {
    let r = rig("findings_kinds").await;
    r.broken_world();
    let before = world_snapshot(&r);
    let jid = r.check_now(false).await;
    let (status, result) = r.job(jid);
    assert_eq!(status, "completed", "{result}");
    assert_eq!(result["done"], result["total"]);
    assert_eq!(r.s.calls.load(Ordering::SeqCst), 0, "no model time unless asked");
    assert_eq!(world_snapshot(&r), before);

    let found = r.findings("open").await;
    let kinds: std::collections::BTreeSet<&str> = found.iter().map(|f| f["kind"].as_str().unwrap()).collect();
    for kind in ["wiki_link", "dangling_reference", "self_link", "missing_source", "stale_source", "missing_citation", "stale_fact", "unsupported_claim"] {
        assert!(kinds.contains(kind), "{kind}: {kinds:?}");
    }
    let fact = found.iter().find(|f| f["kind"] == "stale_fact").unwrap();
    assert!(fact["links"].as_array().unwrap().iter().any(|l| l["url"] == "/entity/901" && l["source"] == "entity:901"), "{fact}");
    assert!(fact["links"].as_array().unwrap().iter().any(|l| l["url"] == "/facts"), "{fact}");
    let claim = found.iter().find(|f| f["kind"] == "unsupported_claim").unwrap();
    assert!(claim["links"].as_array().unwrap().iter().any(|l| l["url"] == "/workbench?project=11&chat=3#chat"), "{claim}");

    // the same problems again are the same findings, and the project shows how many are open
    r.check_now(false).await;
    assert_eq!(r.findings("open").await.len(), found.len());
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_artifacts WHERE kind='audit'"), 1, "a second run with nothing new writes no report");
    let (_, projects) = r.call("GET", "/api/ai/projects", None).await;
    assert_eq!(projects["projects"][0]["attention"]["findings"], json!(found.len()), "{projects}");
}

#[tokio::test]
async fn a_dismissed_finding_stays_away_and_a_fixed_one_closes() {
    let r = rig("findings_decide").await;
    r.broken_world();
    r.check_now(false).await;
    let found = r.findings("open").await;
    let id = |kind: &str| found.iter().find(|f| f["kind"] == kind).unwrap()["id"].as_i64().unwrap();
    let (s, b) = r.call("POST", &format!("/api/ai/projects/11/findings/{}", id("self_link")), Some(json!({"status": "dismissed"}))).await;
    assert_eq!(s, 200, "{b}");
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/findings/{}", id("wiki_link")), Some(json!({"status": "resolved"}))).await;
    assert_eq!(s, 200);
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/findings/{}", id("wiki_link")), Some(json!({"status": "deleted"}))).await;
    assert_eq!(s, 400);
    // the GM removes the broken link; the wiki link is still broken
    r.exec("DELETE FROM entity_links WHERE target_id=999");
    r.check_now(false).await;
    let open: Vec<String> = r.findings("open").await.iter().map(|f| f["kind"].as_str().unwrap().to_string()).collect();
    assert!(!open.contains(&"self_link".to_string()), "dismissed: {open:?}");
    assert!(open.contains(&"wiki_link".to_string()), "resolved, but found again: {open:?}");
    assert!(!open.contains(&"dangling_reference".to_string()), "{open:?}");
    assert_eq!(r.findings("gone").await.len(), 1);
    assert_eq!(r.findings("dismissed").await.len(), 1);
    // the entry changes again: the dismissed fact warning is a new one
    let fact = r.findings("open").await.into_iter().find(|f| f["kind"] == "stale_fact").unwrap();
    r.call("POST", &format!("/api/ai/projects/11/findings/{}", fact["id"]), Some(json!({"status": "dismissed"}))).await;
    r.exec("UPDATE entities SET updated_at='2026-12-28 10:00:00.000000' WHERE id=901");
    r.check_now(false).await;
    assert!(r.findings("open").await.iter().any(|f| f["kind"] == "stale_fact"));
}

#[tokio::test]
async fn only_the_gm_reads_or_starts_audits_and_only_in_the_projects_world() {
    let r = rig("findings_gate").await;
    r.broken_world();
    r.check_now(false).await;
    common::add_user(&r.t, 41, "helper@example.test", "assistant");
    common::add_user(&r.t, 42, "player@example.test", "player");
    let helper = common::login(&r.t, "helper@example.test", "pw-helper@example.test").await;
    let player = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    for cookie in [helper.as_str(), player.as_str(), ""] {
        for (method, path) in [("GET", "/api/ai/projects/11/findings"), ("POST", "/api/ai/projects/11/findings/1"), ("POST", "/api/ai/projects/11/audit/run"),
            ("POST", "/api/ai/projects/11/jobs/1/pause"), ("GET", "/api/ai/projects/11/schedule"), ("POST", "/api/ai/projects/11/schedule")] {
            let (s, b) = r.as_user(method, path, cookie, (method == "POST").then(|| json!({"enabled": true, "mode": "audit", "status": "dismissed"}))).await;
            assert!(s == 401 || s == 403, "{method} {path}: {s} {b}");
            assert!(!b.to_string().contains("Harbour Gate"), "{b}");
        }
    }
    // another world's project
    r.exec("INSERT INTO worlds (id, slug, name) VALUES (2, 'other', 'Other'); INSERT INTO ai_projects (id, world_id, name, notes) VALUES (22, 2, 'Q', '')");
    for (method, path) in [("GET", "/api/ai/projects/22/findings"), ("POST", "/api/ai/projects/22/audit/run"), ("POST", "/api/ai/projects/22/findings/1")] {
        let (s, b) = r.call(method, path, (method == "POST").then(|| json!({"status": "dismissed"}))).await;
        assert_eq!(s, 404, "{method} {path}: {b}");
    }
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_audit_findings WHERE status<>'open'"), 0);
    // deleting the project takes its findings with it
    let (s, _) = r.call("DELETE", "/api/ai/projects/11", None).await;
    assert_eq!(s, 200);
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_audit_findings"), 0);
}

#[tokio::test]
async fn a_schedule_is_off_until_saved_reads_with_the_model_only_when_ticked_and_stops_with_its_gm() {
    let r = rig("findings_schedule").await;
    r.broken_world();
    let (_, b) = r.call("GET", "/api/ai/projects/11/schedule", None).await;
    assert_eq!((&b["enabled"], &b["use_model"]), (&json!(false), &json!(false)), "{b}");
    r.run_schedules().await;
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_jobs"), 0);

    let (_, b) = r.call("POST", "/api/ai/projects/11/schedule", Some(json!({"enabled": true, "mode": "audit", "interval_hours": 6}))).await;
    assert_eq!(b["use_model"], json!(false), "{b}");
    r.run_schedules().await;
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_jobs WHERE playbook='scheduled_audit' AND status='completed' AND json_extract(result_json,'$.trigger')='schedule'"), 1);
    assert_eq!(r.s.calls.load(Ordering::SeqCst), 0);

    // ticked: the model reads
    let (_, b) = r.call("POST", "/api/ai/projects/11/schedule", Some(json!({"enabled": true, "mode": "audit", "interval_hours": 6, "use_model": true}))).await;
    assert_eq!(b["use_model"], json!(true), "{b}");
    r.run_schedules().await;
    let jid = r.count("SELECT MAX(id) FROM ai_project_jobs");
    r.wait_status(jid, "completed").await;
    assert!(r.s.calls.load(Ordering::SeqCst) > 0);

    // whoever turned it on is no longer GM: it turns itself off and nothing runs
    common::add_user(&r.t, 43, "old@example.test", "player");
    r.exec("UPDATE ai_project_schedules SET enabled_by=43");
    let jobs = r.count("SELECT COUNT(*) FROM ai_project_jobs");
    r.run_schedules().await;
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_jobs"), jobs);
    assert_eq!(r.count("SELECT enabled FROM ai_project_schedules"), 0);
}

#[tokio::test]
async fn a_model_reading_can_be_paused_continued_and_cancelled() {
    let r = rig("findings_pause").await;
    r.broken_world();
    r.s.delay_ms.store(30_000, Ordering::SeqCst);
    let jid = r.check_now(true).await;
    let (status, result) = r.job(jid);
    assert_eq!((status.as_str(), &result["phase"]), ("running", &json!("model")), "{result}");
    assert_eq!(result["next"], json!(5), "the rule checks are kept before the model starts");
    assert!(!r.findings("open").await.is_empty());
    for _ in 0..1200 {
        if r.s.calls.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (s, b) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/pause"), None).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(r.job(jid).0, "paused");
    // while it waits, no second audit starts: neither by hand nor by the schedule
    let (s, b) = r.call("POST", "/api/ai/projects/11/audit/run", Some(json!({}))).await;
    assert_eq!((s, b["job_id"].as_i64()), (409, Some(jid)), "{b}");
    r.call("POST", "/api/ai/projects/11/schedule", Some(json!({"enabled": true, "mode": "audit"}))).await;
    r.run_schedules().await;
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_jobs"), 1);

    r.s.delay_ms.store(0, Ordering::SeqCst);
    r.resume(jid).await;
    r.wait_status(jid, "completed").await;
    let (_, result) = r.job(jid);
    assert_eq!(result["done"], result["total"], "{result}");

    // cancel
    r.s.delay_ms.store(30_000, Ordering::SeqCst);
    let jid = r.check_now(true).await;
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), None).await;
    assert_eq!(s, 200);
    assert_eq!(r.job(jid).0, "cancelled");
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), None).await;
    assert_eq!(s, 409, "a cancelled audit is not continued");
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/pause"), None).await;
    assert_eq!(s, 409);

    // a restart of the server leaves it waiting for the GM, with its place kept
    let jid = r.check_now(true).await;
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    assert_eq!(r.job(jid).0, "interrupted");
    r.s.delay_ms.store(0, Ordering::SeqCst);
    r.resume(jid).await;
    r.wait_status(jid, "completed").await;
}
