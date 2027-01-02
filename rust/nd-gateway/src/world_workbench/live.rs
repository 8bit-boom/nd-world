//! Starting a project's saved automation when a game session is on. Off unless the GM turned it on for the project; it starts only for a GM request
//! (the Workbench page, or its button) about a confirmed session of the same world that is on now or that the GM picked; once per session. No
//! background thread, player request or player-visible page starts anything here.
use super::*;

/// How long before its start time a session counts as on
const EARLY_MIN: i64 = 30;
const DEFAULT_DURATION_MIN: i64 = 180;

pub(crate) fn ensure_table(db: &Connection) {
    let _ = db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_live_starts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            plan_id INTEGER NOT NULL,
            slot_id INTEGER NOT NULL,
            started_by INTEGER NOT NULL DEFAULT 0,
            started_at INTEGER NOT NULL DEFAULT 0,
            job_id INTEGER NOT NULL DEFAULT 0,
            UNIQUE(project_id, slot_id)
        );",
    );
}

struct Session {
    plan_id: i64,
    slot_id: i64,
    title: String,
    /// seconds
    starts: i64,
    ends: i64,
}

impl Session {
    fn on(&self, now: i64) -> bool {
        now >= self.starts - EARLY_MIN * 60 && now < self.ends
    }
    fn json(&self, now: i64) -> Value {
        json!({"plan_id": self.plan_id, "title": self.title, "starts_at": self.starts, "ends_at": self.ends, "on_now": self.on(now)})
    }
}

/// The confirmed sessions of this world, each at its confirmed time
fn confirmed(db: &Connection, wid: i64) -> Vec<Session> {
    let rows: Vec<(i64, i64, String, i64, String)> = db.prepare(
        "SELECT p.id, s.id, COALESCE(p.title,''), COALESCE(p.duration_min, 0), COALESCE(s.starts_at,'')
         FROM session_plans p JOIN session_plan_slots s ON s.id = p.confirmed_slot_id AND s.plan_id = p.id
         WHERE p.world_id = ?1 AND s.world_id = ?1 AND p.status = 'confirmed' ORDER BY s.starts_at DESC LIMIT 200")
        .and_then(|mut st| st.query_map(params![wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    rows.into_iter().filter_map(|(plan_id, slot_id, title, minutes, at)| {
        let starts = crate::schedule::stored(Some(&Value::String(at)))? / 1_000_000;
        let minutes = if minutes > 0 { minutes } else { DEFAULT_DURATION_MIN };
        Some(Session { plan_id, slot_id, title, starts, ends: starts + minutes * 60 })
    }).collect()
}

/// (turned on, audit or refresh, the model reads)
fn choice(db: &Connection, wid: i64, pid: i64) -> (bool, String, bool) {
    db.query_row("SELECT live_start, mode, use_model FROM ai_project_schedules WHERE world_id=?1 AND project_id=?2", params![wid, pid],
        |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0)))
        .unwrap_or((false, "refresh".into(), false))
}

fn started(db: &Connection, pid: i64, slot: i64) -> Option<i64> {
    db.query_row("SELECT job_id FROM ai_live_starts WHERE project_id=?1 AND slot_id=?2", params![pid, slot], |r| r.get(0)).ok()
}

/// What the Workbench shows before anything starts. Reading it starts nothing.
pub(crate) fn state(db: &Connection, wid: i64, pid: i64, now: i64) -> Value {
    ensure_table(db);
    let (enabled, mode, use_model) = choice(db, wid, pid);
    let sessions = confirmed(db, wid);
    let on = sessions.iter().filter(|s| s.on(now)).min_by_key(|s| (s.starts - now).abs());
    // what can be picked by hand: on now, coming up, or over for less than a day
    let mut pick: Vec<&Session> = sessions.iter().filter(|s| s.ends > now - 86_400).collect();
    pick.sort_by_key(|s| s.starts);
    json!({"ok": true, "enabled": enabled, "mode": mode, "use_model": use_model,
        "active": on.map(|s| s.json(now)),
        "started": on.is_some_and(|s| started(db, pid, s.slot_id).is_some()),
        "sessions": pick.iter().take(10).map(|s| s.json(now)).collect::<Vec<_>>()})
}

/// Start the project's saved action for the session that is on, or for `plan_id`. The caller has established that a GM of this world asks.
pub(crate) fn start(cfg: &Config, db: &Connection, wid: i64, pid: i64, user_id: i64, plan_id: Option<i64>) -> Response<Body> {
    ensure_table(db);
    let (enabled, mode, use_model) = choice(db, wid, pid);
    if !enabled {
        return detail(StatusCode::CONFLICT, "Starting at session time is not turned on for this project");
    }
    let now = now_secs();
    let sessions = confirmed(db, wid);
    let session = match plan_id {
        Some(id) => {
            let exists = db.query_row("SELECT 1 FROM session_plans WHERE id=?1 AND world_id=?2", params![id, wid], |_| Ok(())).is_ok();
            if !exists {
                return detail(StatusCode::NOT_FOUND, "No such session in this world");
            }
            sessions.iter().find(|s| s.plan_id == id)
        }
        None => sessions.iter().filter(|s| s.on(now)).min_by_key(|s| (s.starts - now).abs()),
    };
    let Some(session) = session else {
        return detail(StatusCode::CONFLICT, "No confirmed session is on now");
    };
    // the claim comes first: two tabs or two devices start it once
    let claimed = db.execute("INSERT OR IGNORE INTO ai_live_starts (world_id,project_id,plan_id,slot_id,started_by,started_at) VALUES (?1,?2,?3,?4,?5,?6)",
        params![wid, pid, session.plan_id, session.slot_id, user_id, now]).unwrap_or(0) == 1;
    if !claimed {
        return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": "Already started for this session", "job_id": started(db, pid, session.slot_id)}));
    }
    let mut job_id = 0;
    let mut refreshed = 0;
    if mode == "audit" {
        match findings::start(cfg, db, wid, pid, use_model, "live") {
            Ok(id) => job_id = id,
            Err(other) => {
                // nothing was started: the session can still be started once the other audit is done
                let _ = db.execute("DELETE FROM ai_live_starts WHERE project_id=?1 AND slot_id=?2", params![pid, session.slot_id]);
                return match other {
                    Some(id) => reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": "An audit is already running or paused for this project", "job_id": id})),
                    None => detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the audit"),
                };
            }
        }
        let _ = db.execute("UPDATE ai_live_starts SET job_id=?1 WHERE project_id=?2 AND slot_id=?3", params![job_id, pid, session.slot_id]);
    } else {
        refreshed = refresh_sources(db, wid, pid, now);
    }
    reply(StatusCode::OK, &json!({"ok": true, "mode": mode, "job_id": job_id, "refreshed": refreshed, "session": session.json(now)}))
}
