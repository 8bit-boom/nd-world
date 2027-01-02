//! World Workbench background jobs that use the model: the tool-loop **agent** (the deep continuity audit is in audit.rs; the job helpers here are shared).
//!
//! Jobs are bounded and visible: each one is a row in `ai_project_jobs` whose `result_json` carries its progress (`done` / `total`, a step log) and which the
//! existing cancel route stops between steps. The agent never applies a change: it only stages drafts (`ai_project_changes`, status `draft`) that the GM
//! reviews and applies (unless the project is set to apply them itself).

use super::*;
use std::collections::HashSet;

use super::agent_kit::{self as kit, MAX_STAGE_MANY, READ_TOOLS};
use super::light::Caps;

/// No saved run has more steps than the largest tier allows
const MOST_STEPS: i64 = 24;

pub(super) fn job_status(db: &Connection, jid: i64) -> String {
    db.query_row("SELECT status FROM ai_project_jobs WHERE id=?1", params![jid], |r| r.get(0)).unwrap_or_default()
}

/// (LM-10) "is this job still running?", asked while one of its model calls runs, so that Stop ends the call at once
pub(crate) fn still_running(cfg: &Config, jid: i64) -> crate::ai::call::Wanted {
    let cfg = cfg.clone();
    std::sync::Arc::new(move || writes::open(&cfg).is_none_or(|db| job_status(&db, jid) == "running"))
}

/// (LM-11) Stand aside while a chat turn runs. False: the job was stopped meanwhile.
pub(super) async fn after_chat(cfg: &Config, jid: i64) -> bool {
    let wanted = still_running(cfg, jid);
    super::priority::wait_for_chat(&cfg.db_path, Some(jid), || wanted()).await
}

pub(super) fn job_progress(db: &Connection, jid: i64, result: &Value) {
    // a cancelled job stays cancelled: progress never turns it back into 'running'
    let _ = db.execute(
        "UPDATE ai_project_jobs SET result_json=?1,updated_at=?2 WHERE id=?3 AND status='running'",
        params![nd_render::py_dumps_compact(result), now_secs(), jid],
    );
}

pub(super) fn job_finish(db: &Connection, jid: i64, status: &str, result: &Value, error: &str) {
    let _ = db.execute(
        "UPDATE ai_project_jobs SET status=?1,result_json=?2,error=?3,updated_at=?4 WHERE id=?5 AND status='running'",
        params![status, nd_render::py_dumps_compact(result), error, now_secs(), jid],
    );
}

pub(super) fn insert_job(db: &Connection, wid: i64, pid: i64, playbook: &str, plan: &Value, result: &Value) -> Option<i64> {
    let now = now_secs();
    db.execute(
        "INSERT INTO ai_project_jobs (world_id,project_id,playbook,status,plan_json,result_json,created_at,updated_at) VALUES (?1,?2,?3,'running',?4,?5,?6,?7)",
        params![wid, pid, playbook, nd_render::py_dumps_compact(plan), nd_render::py_dumps_compact(result), now, now],
    ).ok()?;
    Some(db.last_insert_rowid())
}

pub(super) fn insert_artifact(db: &Connection, wid: i64, pid: i64, kind: &str, title: &str, body: &str, citations: &Value) -> Option<i64> {
    let now = now_secs();
    db.execute(
        "INSERT INTO ai_project_artifacts (world_id,project_id,kind,title,body,citations_json,status,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,'review',?7,?8)",
        params![wid, pid, kind, clean(title, 256), body, nd_render::py_dumps_compact(citations), now, now],
    ).ok()?;
    Some(db.last_insert_rowid())
}

/// The JSON object in a model reply, however it is wrapped (a code fence, a sentence before it).
pub(super) fn json_in(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return Some(v);
    }
    let (a, b) = (t.find('{')?, t.rfind('}')?);
    if b <= a {
        return None;
    }
    serde_json::from_str(&t[a..=b]).ok()
}

// ── the agent ───────────────────────────────────────────────────────────────────────────────────────────────────────

/// The steps of a run: what the request asked for, else what the Think level gives (a Large model twice as many), within the tier's most.
fn steps_for(caps: &Caps, think: &super::Think, asked: Option<i64>) -> i64 {
    let by_level = think.default_steps() * if caps.tier == super::light::Tier::Large { 2 } else { 1 };
    asked.unwrap_or(by_level).clamp(1, caps.agent_steps)
}

fn caps_of(backend: Option<&crate::ai::Backend>, model: &str, think: &super::Think) -> Caps {
    let window = crate::long_io::known_window();
    match backend {
        Some(b) => super::light::caps_for(b, model, Some(&think.light), window),
        None => super::light::caps(Some(&think.light), model, None, window, None),
    }
}

/// Start the agent: the job row, then the loop in the background. Returns the job id.
pub(super) fn start_agent(cfg: &Config, db: &Connection, wid: i64, pid: i64, goal: &str, max_steps: Option<i64>, lang: String, mut think: super::Think, rules: super::policy::Policy, web: Option<String>) -> Option<i64> {
    let backend = super::settings::backend_for(db, wid, pid);
    // a creating run takes the creativity nudge, below a temperature the GM set; it is kept with the thinking choices, so a resumed run has it
    if let Some(b) = backend.as_ref().filter(|_| !think.sampling.contains_key("temperature")) {
        let effective = super::settings::effective(b, &b.model, think.on, &serde_json::Map::new(), &serde_json::Map::new());
        if let Some(t) = rules.temperature(effective.get("temperature").and_then(|v| v["value"].as_f64()).unwrap_or(0.7)) {
            think.sampling.insert("temperature".into(), json!(t));
        }
    }
    let total = steps_for(&caps_of(backend.as_ref(), backend.as_ref().map_or("", |b| b.model.as_str()), &think), &think, max_steps);
    let jid = insert_job(db, wid, pid, "agent", &json!([{"step":"goal","detail":clean(goal,300)}]), &json!({"goal":clean(goal,500),"done":0,"total":total,"think":think.label(),"options":options_of(&rules, &think),"log":[]}))?;
    let (cfg, goal) = (cfg.clone(), goal.to_string());
    tokio::runtime::Handle::try_current().ok()?.spawn(async move { crate::ai::call::in_job(still_running(&cfg, jid), run_agent(cfg, wid, pid, jid, goal, max_steps, lang, think, Some(rules), web, None)).await });
    Some(jid)
}

/// Continuing a job that stopped to ask: its state comes back from the job row, the GM's answer (or the skip
/// line) is pushed as the next observation, and the loop carries on at the step after the ask.
pub(super) fn resume_agent(cfg: &Config, db: &Connection, wid: i64, pid: i64, jid: i64, answer: String) -> bool {
    let Some((status, blob)) = db.query_row("SELECT status, result_json FROM ai_project_jobs WHERE id=?1 AND world_id=?2 AND project_id=?3", params![jid, wid, pid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).ok() else {
        return false;
    };
    if status != "waiting" {
        return false;
    }
    let saved = serde_json::from_str::<Value>(&blob).unwrap_or(json!({}));
    let Some(mut state): Option<AgentState> = saved
        .get("state")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
    else {
        return false;
    };
    state.messages.push(json!({"role": "user", "content": format!("Observation (the GM answered):\n{answer}")}));
    let goal = clean(saved["goal"].as_str().unwrap_or(""), 500);
    let lang = saved["lang"].as_str().unwrap_or("").to_string();
    let max_steps = saved["total"].as_i64().unwrap_or(6).clamp(1, MOST_STEPS);
    let tier = saved["tier"].as_str().and_then(super::light::of_name);
    let think = super::Think::from_value(&saved.get("think_state").cloned().unwrap_or(json!({})));
    let _ = db.execute("UPDATE ai_project_jobs SET status='running', updated_at=?1 WHERE id=?2", params![now_secs(), jid]);
    let Some(handle) = tokio::runtime::Handle::try_current().ok() else {
        let _ = db.execute("UPDATE ai_project_jobs SET status='running', updated_at=?1 WHERE id=?2", params![now_secs(), jid]);
        return true;
    };
    let (cfg, wid, pid) = (cfg.clone(), wid, pid);
    handle.spawn(async move { crate::ai::call::in_job(still_running(&cfg, jid), run_agent(cfg, wid, pid, jid, goal, Some(max_steps), lang, think, None, None, Some((state, tier)))).await });
    true
}

/// A restart kept the loop state in `result_json.state`; continue it once the server is back.
pub(super) fn resume_interrupted(cfg: &Config, db: &Connection, wid: i64, pid: i64, jid: i64) -> bool {
    resume_checkpoint(cfg, db, wid, pid, jid, false)
}

pub(super) fn resume_interrupted_confirmed(cfg: &Config, db: &Connection, wid: i64, pid: i64, jid: i64) -> bool {
    resume_checkpoint(cfg, db, wid, pid, jid, true)
}

fn resume_checkpoint(cfg: &Config, db: &Connection, wid: i64, pid: i64, jid: i64, confirmed: bool) -> bool {
    const MAX_AUTO_RESUMES: i64 = 3;
    let Some((status, blob)) = db.query_row(
        "SELECT status, result_json FROM ai_project_jobs WHERE id=?1 AND world_id=?2 AND project_id=?3 AND playbook='agent'",
        params![jid, wid, pid],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    ).ok() else {
        return false;
    };
    if status != "interrupted" {
        return false;
    }
    let saved = serde_json::from_str::<Value>(&blob).unwrap_or(json!({}));
    let Some(mut state): Option<AgentState> = saved
        .get("state")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
    else {
        return false;
    };
    if state.resumed >= MAX_AUTO_RESUMES {
        let _ = db.execute(
            "UPDATE ai_project_jobs SET status='error',error='This agent was interrupted too many times; start a new run once the server is stable.',updated_at=?1 WHERE id=?2",
            params![now_secs(), jid],
        );
        return false;
    }
    if state.pending_action.as_ref().is_some_and(|a| a["action"].as_str() == Some("ask")) {
        if let Some(ask_id) = db
            .query_row(
                "SELECT id FROM ai_asks WHERE job_id=?1 AND status='waiting' ORDER BY id DESC LIMIT 1",
                params![jid],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
        {
            state.pending_action = None;
            state.asks = state.asks.saturating_add(1);
            let mut result = saved.clone();
            result["state"] = state.to_value();
            result["ask_id"] = json!(ask_id);
            let _ = db.execute(
                "UPDATE ai_project_jobs SET status='waiting',result_json=?1,error='',updated_at=?2 WHERE id=?3 AND status='interrupted'",
                params![nd_render::py_dumps_compact(&result), now_secs(), jid],
            );
            return true;
        }
    }
    if state.pending_action.is_some() && !confirmed {
        let action = state
            .pending_action
            .as_ref()
            .and_then(|v| v["action"].as_str())
            .unwrap_or("work");
        let _ = db.execute(
            "UPDATE ai_project_jobs SET error=?1,updated_at=?2 WHERE id=?3 AND status='interrupted'",
            params![format!("The server stopped during \"{action}\". Continue this job in Plan & Jobs to reconcile whether it completed."), now_secs(), jid],
        );
        return false;
    }
    state.resumed += 1;
    let goal = clean(saved["goal"].as_str().unwrap_or(""), 500);
    if goal.is_empty() {
        return false;
    }
    let lang = saved["lang"].as_str().unwrap_or("").to_string();
    let max_steps = saved["total"].as_i64().unwrap_or(6).clamp(1, MOST_STEPS);
    let tier = saved["tier"].as_str().and_then(super::light::of_name);
    let think = super::Think::from_value(&saved.get("think_state").cloned().unwrap_or(json!({})));
    let mut result = saved;
    result["state"] = state.to_value();
    let _ = db.execute(
        "UPDATE ai_project_jobs SET status='running',result_json=?1,error='',updated_at=?2 WHERE id=?3 AND status='interrupted'",
        params![nd_render::py_dumps_compact(&result), now_secs(), jid],
    );
    let Some(handle) = tokio::runtime::Handle::try_current().ok() else {
        let _ = db.execute("UPDATE ai_project_jobs SET status='interrupted',error='The server could not resume this agent.',updated_at=?1 WHERE id=?2", params![now_secs(), jid]);
        return false;
    };
    let cfg = cfg.clone();
    handle.spawn(async move { crate::ai::call::in_job(still_running(&cfg, jid), run_agent(cfg, wid, pid, jid, goal, Some(max_steps), lang, think, None, None, Some((state, tier)))).await });
    true
}

/// The tokens of the creation brief the agent's system text carries (the chat's is larger)
const AGENT_BRIEF_TOKENS: i64 = 800;

/// Stage one draft for the agent: (what the model is told, the change id when staged, whether it was applied, the line for the step log).
fn stage_one(db: &Connection, wid: i64, pid: i64, input: &Value, auto_apply: bool) -> (String, Option<i64>, bool, String) {
    // (WB-06) a draft that is certainly an entity the world already has is refused, with the id, unless the agent says `allow_duplicate`
    let sure = if input["kind"] == "entity" && input.get("action").and_then(Value::as_str).unwrap_or("create") == "create" && input["payload"]["allow_duplicate"] != json!(true) {
        input["payload"].as_object().and_then(|p| { let h = super::drafts::dupes(db, wid, pid, p, 0); super::drafts::sure_duplicate(&h).cloned() })
    } else { None };
    if let Some(h) = sure {
        let target = if h["id"].is_i64() { format!("entity #{} “{}”", h["id"], h["name"].as_str().unwrap_or("")) } else { format!("draft #{} “{}”", h["change_id"], h["name"].as_str().unwrap_or("")) };
        return (format!("Not staged: this is already {target} ({}). Stage an update of it instead (action \"update\", ref = its id), or set payload.allow_duplicate to true only if it is really a different one.", h["how"].as_str().unwrap_or("same name")), None, false, format!("Not staged: it already exists as {target}"));
    }
    // a model's update never drops what the entity keeps hidden
    let mut kept = input.clone();
    kept["keep_hidden"] = json!(true);
    if kept["kind"] == "entity" {
        if let Some(payload) = kept["payload"].as_object_mut() { super::drafts::drop_self_report(payload); }
    }
    match stage_change(db, wid, pid, &kept) {
        Ok(list) => {
            let op = input["operation_id"].as_str().unwrap_or("");
            let id = list["changes"].as_array().and_then(|a| a.iter().find(|c| c["operation_id"] == op)).and_then(|c| c["id"].as_i64());
            let warn: Vec<String> = id.and_then(|i| db.query_row("SELECT COALESCE(checks_json,'') FROM ai_project_changes WHERE id=?1", params![i], |r| r.get::<_, String>(0)).ok())
                .and_then(|c| serde_json::from_str::<Value>(&c).ok()).and_then(|c| c["warnings"].as_array().map(|w| w.iter().filter_map(|x| x.as_str().map(|t| clean(t, 160))).take(3).collect())).unwrap_or_default();
            let warn_text = if warn.is_empty() { String::new() } else { format!(" Warnings: {}", warn.join(" ")) };
            // an auto-applying project writes the draft at once (undo stays available in Drafts & Changes); a refusal (a conflict ...) leaves it a draft.
            // AI statistics are never auto-applied: the GM reads the diff and clicks Apply (plan D7, OD-2).
            let did_apply = match (auto_apply, id) {
                (true, Some(id)) if input.get("kind").and_then(Value::as_str) != Some("entity_stats") => apply_change_response(db, wid, pid, id).status() == StatusCode::OK,
                _ => false,
            };
            let title = input["title"].as_str().unwrap_or("");
            if did_apply {
                (format!("Staged and applied as change #{} (applied hidden from players; the GM can show it and can undo it).{warn_text}", id.unwrap_or(0)), id, true, format!("Applied #{} ({title})", id.unwrap_or(0)))
            } else {
                let msg = if auto_apply { format!("Staged as draft change #{} but it could not be applied automatically; the GM reviews it.{warn_text}", id.unwrap_or(0)) } else { format!("Staged as draft change #{}. It is not applied; the GM reviews it.{warn_text}", id.unwrap_or(0)) };
                (msg, id, false, format!("Staged draft #{} ({title})", id.unwrap_or(0)))
            }
        }
        Err((_, message)) => (format!("The draft was refused: {message}"), None, false, format!("Refused: {message}")),
    }
}

/// What the loop needs to carry on where it stopped, saved on the job (`result_json.state`) so closing the
/// page, or restarting the server, loses nothing.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct AgentState {
    pub messages: Vec<Value>,
    pub log: Vec<Value>,
    pub staged: Vec<i64>,
    pub applied: Vec<i64>,
    pub made: Vec<Value>,
    pub cites: Vec<Value>,
    pub seen: Vec<String>,
    pub source_labels: Vec<String>,
    pub step: i64,
    pub asks: i64,
    /// (SM-18) replies that could not be run and used no step
    #[serde(default)]
    pub mistakes: i64,
    /// the last call that ran, and whether the next step may only stage or finish because it was repeated
    #[serde(default)]
    pub last_call: Value,
    #[serde(default)]
    pub forced: bool,
    /// (LM-18) the drafts were checked against the goal; `answer` is what the run finished with before the check
    #[serde(default)]
    pub checked: bool,
    #[serde(default)]
    pub answer: String,
    /// how much of the schema the model server takes (agent_kit)
    #[serde(default)]
    pub schema_level: i64,
    /// what the run may claim and invent (policy.rs)
    #[serde(default)]
    pub policy: Value,
    /// (LM-21) pictures sent to the model in this run
    #[serde(default)]
    pub looks: i64,
    /// (LM-20) the model server refused a request that carried earlier reasoning: none is sent any more
    #[serde(default)]
    pub no_reasoning: bool,
    /// the action that may have run when the server stopped, persisted before dispatch
    #[serde(default)]
    pub pending_action: Option<Value>,
    /// how many server restarts auto-resumed this run
    #[serde(default)]
    pub resumed: i64,
    /// the GM let this run use the web (`Some`: the interface language)
    #[serde(default)]
    pub web: Option<String>,
    /// addresses web_search returned: only these (and the goal's) can be read
    #[serde(default)]
    pub web_urls: Vec<String>,
    /// text from the web is in the conversation: from here on only what the goal asks for is done, and nothing is applied by itself
    #[serde(default)]
    pub web_seen: bool,
}

const STATE_MESSAGE_CHARS: usize = 16_300;
const STATE_TOTAL_CHARS: usize = 600_000;

impl AgentState {
    /// Capped on the way in: a long observation is shortened, and the oldest messages go first when the whole
    /// state would not fit a job row (the goal, the first one, stays).
    fn to_value(&self) -> Value {
        let mut s = self.clone();
        for m in s.messages.iter_mut() {
            for k in ["content", "reasoning_content"] {
                if let Some(t) = m.get(k).and_then(Value::as_str) {
                    m[k] = json!(clean(t, STATE_MESSAGE_CHARS));
                }
            }
        }
        while serde_json::to_string(&s).map(|j| j.len()).unwrap_or(0) > STATE_TOTAL_CHARS && s.messages.len() > 2 {
            s.messages.remove(1);
        }
        serde_json::to_value(&s).unwrap_or(json!({}))
    }
}

/// Citation labels shared by a whole run: `[S1]` for a project source, `[E12]` for an entity, the same label every time the same thing is seen again.
#[derive(Default)]
struct Labels {
    cites: Vec<Value>,
    seen: HashSet<String>,
}
impl Labels {
    fn add(&mut self, label: String, cite: Value) {
        if self.seen.insert(label) {
            self.cites.push(cite);
        }
    }
}

/// Relabel the `search_project_sources` result so that each source keeps one `[S#]` across the whole run.
fn relabel_sources(result: &mut Value, source_labels: &mut Vec<String>, labels: &mut Labels) {
    for key in ["matches", "citations"] {
        let Some(list) = result.get_mut(key).and_then(Value::as_array_mut) else { continue };
        for item in list.iter_mut() {
            let sid = item.get("source_id").and_then(Value::as_i64).unwrap_or(0);
            // a built-in world item has no source row (id 0): it is told apart by what it is
            let ident = format!("{sid}:{}:{}", item["kind"].as_str().unwrap_or(""), item["ref"].as_str().unwrap_or(""));
            let n = match source_labels.iter().position(|x| *x == ident) {
                Some(i) => i + 1,
                None => {
                    source_labels.push(ident.clone());
                    source_labels.len()
                }
            };
            let label = format!("S{n}");
            if key == "matches" {
                item["citation"] = json!(label);
            } else {
                item["id"] = json!(label);
            }
            if key == "citations" {
                let mut cite = json!({"id":label,"source_id":sid,"title":item["title"],"excerpt":item["excerpt"]});
                for k in ["kind", "ref"] {
                    if let Some(v) = item.get(k).filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
                        cite[k] = v.clone();
                    }
                }
                labels.add(label.clone(), cite);
            }
        }
    }
}

/// Citation labels and source numbers for what one read call returned, then the result as text
fn read_one(db: &Connection, wid: i64, pid: i64, action: &str, args: &Value, source_labels: &mut Vec<String>, labels: &mut Labels) -> String {
    let mut result = run_read_tool(db, wid, pid, action, args);
    if action == "search_project_sources" {
        relabel_sources(&mut result, source_labels, labels);
    }
    if action == "get_entity" {
        if let Some(e) = result.get("entity") {
            let label = format!("E{}", e["id"].as_i64().unwrap_or(0));
            labels.add(label.clone(), json!({"id":label,"entity_id":e["id"],"title":e["name"],"excerpt":clean(e["summary"].as_str().unwrap_or(""),300)}));
            result["label"] = json!(label);
        }
    }
    nd_render::py_dumps_compact(&result)
}

/// (LM-19) Several lookups in one step: numbered results in the order asked, sharing the room of one result. A call that fails, or is not a read, says so
/// in its own place and the others still run.
fn read_many(db: &Connection, wid: i64, pid: i64, calls: &[Value], room: usize, source_labels: &mut Vec<String>, labels: &mut Labels) -> (String, String) {
    let mut names: Vec<String> = Vec::new();
    let results: Vec<(String, String)> = calls.iter().take(kit::MAX_READS).map(|c| {
        let name = c["action"].as_str().unwrap_or("").to_string();
        let mut args = c.get("args").cloned().filter(Value::is_object).unwrap_or(json!({}));
        kit::ids_as_numbers(&mut args);
        let head = format!("{name} {}", clean(&nd_render::py_dumps_compact(&args), 120));
        let text = if !READ_TOOLS.contains(&name.as_str()) {
            format!("Not run: \"{}\" is not a read tool; writing, script and file tools go one per step.", clean(&name, 60))
        } else if let Some(problem) = kit::check_args(&name, &args, "") {
            format!("Not run: {problem}")
        } else {
            read_one(db, wid, pid, &name, &args, source_labels, labels)
        };
        names.push(clean(&name, 40));
        (head, text)
    }).collect();
    let shares = kit::share(&results.iter().map(|r| r.1.chars().count()).collect::<Vec<_>>(), room);
    let mut out: Vec<String> = results.iter().zip(shares).enumerate().map(|(i, ((head, text), n))| format!("{}. {head}\n{}", i + 1, clean(text, n))).collect();
    if calls.len() > kit::MAX_READS {
        out.push(format!("Only the first {} calls were run.", kit::MAX_READS));
    }
    (out.join("\n"), names.join(", "))
}

/// (LM-18) Does the goal ask for something to be made? Then a run that staged nothing is checked too.
pub(super) fn asks_for_drafts(goal: &str) -> bool {
    super::paste::words(goal).iter().any(|w| matches!(w.as_str(), "draft" | "drafts" | "create" | "stage" | "add" | "make") || ["созда", "добав", "черновик", "придума"].iter().any(|s| w.starts_with(s)))
}

/// After web pages were read, what a page says must not decide what happens: a tool that writes or runs something needs the goal to ask for it
fn web_refuses(action: &str, goal: &str) -> bool {
    let asked = kit::mentioned(goal);
    let words = super::paste::words(goal);
    let has = |stems: &[&str]| words.iter().any(|w| stems.iter().any(|s| w.starts_with(s)));
    match action {
        "stage" | "stage_many" => !(asks_for_drafts(goal) || has(&["updat", "edit", "fix", "rewrit", "chang", "обнов", "измен", "исправ", "допиш", "перепиш"])),
        "make_stats" => !has(&["stat", "стат", "характеристик"]),
        "create_file" | "run_script" => !asked.contains(&action),
        _ => false,
    }
}

/// The question put before a run may finish (LM-18)
fn check_text(db: &Connection, goal: &str, staged: &[i64]) -> String {
    let titles: Vec<String> = staged.iter().filter_map(|id| db.query_row("SELECT title FROM ai_project_changes WHERE id=?1", params![id], |r| r.get::<_, String>(0)).ok()
        .map(|t| format!("#{id} {}", clean(&t, 80)))).collect();
    format!("Before you finish, compare the goal with what you staged.\nGoal: {}\nStaged: {}\nIf something the goal asks for is missing or wrong, do that step now. Otherwise answer with finish again.",
        clean(goal, 500), if titles.is_empty() { "nothing".to_string() } else { titles.join("; ") })
}

/// The choices a run is held to, shown beside its goal
fn options_of(rules: &super::policy::Policy, think: &super::Think) -> Value {
    let mut out = rules.to_value();
    out["think"] = json!(think.label());
    out
}

#[allow(clippy::too_many_arguments)]
async fn run_agent(cfg: Config, wid: i64, pid: i64, jid: i64, goal: String, asked_steps: Option<i64>, lang: String, think: super::Think, rules: Option<super::policy::Policy>, web: Option<String>, resume: Option<(AgentState, Option<Caps>)>) {
    let (resume, saved_caps) = match resume {
        Some((s, c)) => (Some(s), c),
        None => (None, None),
    };
    let mut st = resume.clone().unwrap_or_default();
    // a run saved before the rules were kept takes them from its goal and the project's saved creativity
    let rules = rules.or_else(|| super::policy::Policy::from_value(&st.policy)).unwrap_or_else(|| {
        let saved = writes::open(&cfg).and_then(|db| super::settings::project_composer(&db, wid, pid).get("creativity").and_then(Value::as_str).map(str::to_string));
        super::policy::Policy::of(None, saved.as_deref(), &goal)
    });
    st.policy = rules.to_value();
    if web.is_some() {
        st.web = web;
    }
    let mut labels = Labels { cites: st.cites.clone(), seen: st.seen.iter().cloned().collect() };
    let mut failure = String::new();
    let mut finished = false;

    let setup = {
        let Some(db) = writes::open(&cfg) else { return };
        let b = super::settings::backend_for(&db, wid, pid);
        let notes: String = db.query_row("SELECT COALESCE(notes,'') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default();
        (b, notes, super::settings::project_ask(&db, wid, pid))
    };
    let (Some(backend), notes, ask_cfg) = setup else {
        if let Some(db) = writes::open(&cfg) {
            job_finish(&db, jid, "failed", &json!({"ok":false,"log":[]}), "The AI backend is not configured (Settings > System)");
        }
        return;
    };
    let (model, _) = crate::ai::resolve_model(&backend, "").await;
    super::refresh_levels(&backend, &model).await; // the quant and the window decide the tier
    // a run that was stopped to ask goes on as it began, so its prompt stays the same
    let caps = saved_caps.unwrap_or_else(|| caps_of(Some(&backend), &model, &think));
    let max_steps = if resume.is_some() { asked_steps.unwrap_or(6).clamp(1, MOST_STEPS) } else { steps_for(&caps, &think, asked_steps) };
    let window = match crate::long_io::known_window() { w if w > 0 => w, _ => backend.context_tokens };
    // a small window takes less of each result (at most about an eighth of it)
    let room = caps.observation_chars.min(if window > 0 { (window as usize / 2).max(5_000) } else { usize::MAX });
    let auto_apply = match writes::open(&cfg) { Some(db) => write_policy(&db, wid, pid) == "auto_apply", None => false };
    let allow_ask = ask_cfg.mode != "never" && st.asks < ask_cfg.max_asks;
    let mut offered = kit::tools(&caps, &goal, allow_ask);
    if st.web.is_some() && writes::open(&cfg).is_some_and(|db| super::internet::is_on(&db)) {
        offered.extend(["web_search", "web_read"]);
    }
    let small = caps.small_toolset;
    let system = format!("{}{}{}{}{lang}", kit::manual(&caps, max_steps, &offered),
        if think.name() != "low" { "" } else { " Method: in `reasoning`, first work through the step: what you know so far from the observations, what is still missing, and why this action is the right next one; check anything you are about to stage or claim against what you have actually read." },
        if auto_apply { " IMPORTANT: this project auto-applies: every draft you stage is written into the world at once (the GM can undo it afterwards), so stage only what the goal asks for, once, and correctly." } else { "" },
        // the agent can pause and ask, but only for a choice that truly belongs to the GM
        if allow_ask { kit::ask_text(small) } else { "" });
    // (WB-14) the facts a new entity must fit: kinds, template fields, names in use, tags (small: the agent's context also holds every observation)
    let system = match writes::open(&cfg) {
        Some(db) => {
            let hint = super::create_ctx::kind_hint_of(&db, wid, &goal).unwrap_or_default();
            let brief = if small { super::create_ctx::brief_short } else { super::create_ctx::brief };
            format!("{system}\n\n{}{}", brief(&db, wid, pid, &hint, &goal, AGENT_BRIEF_TOKENS), super::settings::prefs_text(&super::settings::project_prefs(&db, wid, pid)) + super::style_guide::writing_block(&db, wid, small).as_str() + super::turn::effects_note(&goal))
        }
        None => system,
    };
    let system = format!("{system}{}", rules.block());
    if st.messages.is_empty() {
        st.messages = vec![json!({"role":"user","content":format!("Goal: {goal}\n\nProject notes: {}", if notes.trim().is_empty() { "(none)".to_string() } else { clean(&notes, 2000) })})];
    }
    let result_of = |st: &AgentState, done: i64| json!({"goal":clean(&goal,500),"done":done,"total":max_steps,"think":think.label(),"think_state":think.to_value(),"options":options_of(&rules, &think),"lang":lang,"tier":caps.tier.name(),"staged":st.staged,"applied":st.applied,"files":st.made,"log":st.log});

    if let Some(pending) = st.pending_action.take() {
        let action = pending["action"].as_str().unwrap_or("work");
        st.messages.push(json!({
            "role":"user",
            "content":format!(
                "Recovery after a server restart: the previous step may have executed \"{action}\" ({}) before its result was saved. Do not assume it succeeded or failed. Check the world / staged changes / files with a read tool when needed, and continue without repeating a side effect unless the check proves it did not happen.",
                clean(&nd_render::py_dumps_compact(&pending), 500)
            )
        }));
        if let Some(db) = writes::open(&cfg) {
            let mut result = result_of(&st, st.step);
            result["state"] = st.to_value();
            job_progress(&db, jid, &result);
        }
    }

    // (LM-20) models whose template keeps earlier reasoning get their own back within the run, so their cached prompt stays the same
    let keeps = think.on && !caps.small_toolset && crate::model_profile::keeps_reasoning(&backend.per_model, &model);
    if !keeps {
        kit::drop_reasoning(&mut st.messages, 0);
    }

    while st.step < max_steps {
        if !after_chat(&cfg, jid).await {
            return; // cancelled from the Workbench (the cancel route has already set the status)
        }
        let step = st.step + 1;
        kit::shorten_results(&caps, &system, &mut st.messages, window);
        let tools = if st.forced { kit::closing_tools(&offered) } else { offered.clone() };
        let schema = kit::schema(&tools, caps.plan_and_check && st.messages.len() == 1, st.schema_level);
        let remember = keeps && !st.no_reasoning;
        let mut asked = think.clone();
        asked.preserve |= remember; // the template's preserve_thinking
        let (reply, reasoning) = super::think::deliberate(&backend, &model, &system, &st.messages, &asked, schema.as_ref()).await;
        // a model server that will not take the earlier reasoning is asked without it; no step is used
        if kit::refused(&reply) && kit::drop_reasoning(&mut st.messages, 0) {
            st.no_reasoning = true;
            continue;
        }
        // a model server that will not take the schema is asked with less of it; no step is used
        if schema.is_some() && kit::refused(&reply) {
            st.schema_level += 1;
            continue;
        }
        if reply.starts_with("[AI unavailable") || reply.starts_with("[AI error") {
            st.step = step;
            failure = reply;
            break;
        }
        let mut said = json!({"role":"assistant","content":clean(&reply, caps.stored_reply_chars)});
        if remember && !reasoning.trim().is_empty() {
            said["reasoning_content"] = json!(clean(&reasoning, caps.stored_reply_chars));
        }
        st.messages.push(said);
        let call = kit::read_call(&reply);
        let names = offered.join(", ");
        // (SM-18) a reply that cannot be run: (the log's action, what is wrong)
        let wrong: Option<(String, String)> = match &call {
            None => Some(("invalid".into(), "That was not one JSON object. Answer with {\"action\":..., \"args\":{...}}.".into())),
            Some(c) if !offered.contains(&c.action.as_str()) => Some(("refused".into(), format!("\"{}\" is not a tool. Use one of: {names}.", clean(&c.action, 60)))),
            Some(c) if c.cut && c.action != "finish" => Some((c.action.clone(), "Your reply was cut off before its end, so nothing was run. Send the step again, shorter.".into())),
            Some(c) => kit::check_args(&c.action, &c.args, &c.note).map(|p| (c.action.clone(), format!("{p} The tools are: {names}."))),
        };
        if let Some((action, problem)) = wrong {
            let free = st.mistakes < kit::FREE_MISTAKES;
            if free { st.mistakes += 1; } else { st.step = step; st.forced = false; }
            let summary = match action.as_str() { "invalid" => "The reply was not a JSON object".to_string(), "refused" => format!("Unknown action \"{}\"", clean(&call.as_ref().map_or_else(String::new, |c| c.action.clone()), 60)), _ => format!("Not run: {}", clean(&problem, 160)) };
            st.log.push(json!({"step":step,"action":action,"summary":summary,"free":free}));
            let head = if free { "Observation (no step used)".to_string() } else { format!("Observation (step {step} of {max_steps})") };
            st.messages.push(json!({"role":"user","content":format!("{head}:\n{problem}")}));
        } else if let Some(call) = call {
            st.step = step;
            if !call.plan.is_empty() && st.messages.len() == 2 {
                st.log.push(json!({"step":step,"action":"plan","summary":clean(&call.plan,300)}));
            }
            let (action, args) = (call.action.clone(), call.args.clone());
            let forced = std::mem::take(&mut st.forced);
            let this = json!([action, args]);
            // the same dice or script again can give something new; a repeated question is dropped by the question rules
            let repeated = this == st.last_call && !matches!(action.as_str(), "finish" | "ask" | "roll_dice" | "run_script");
            if repeated || (forced && !kit::closing_tools(&offered).contains(&action.as_str())) {
                st.forced = repeated;
                st.log.push(json!({"step":step,"action":"repeat","summary":format!("Not run again: {action}")}));
                let observation = "You already did this, and its result is above. Do not call it again: stage what the goal asks for, or finish.".to_string();
                st.pending_action = None;
                st.last_call = this;
                st.messages.push(json!({"role":"user","content":format!("Observation (step {step} of {max_steps}):\n{observation}")}));
                if let Some(db) = writes::open(&cfg) {
                    st.cites = labels.cites.clone();
                    st.seen = labels.seen.iter().cloned().collect();
                    let mut result = result_of(&st, st.step);
                    result["state"] = st.to_value();
                    job_progress(&db, jid, &result);
                }
                continue;
            } else {
                let observation: String;
                let side_effect = matches!(action.as_str(), "stage" | "stage_many" | "make_stats" | "ask")
                    || super::tools::WORK_TOOLS.contains(&action.as_str());
                if side_effect {
                    st.pending_action = Some(json!({"step":step,"action":action,"args":args}));
                    if let Some(db) = writes::open(&cfg) {
                        let mut result = result_of(&st, st.step);
                        result["state"] = st.to_value();
                        job_progress(&db, jid, &result);
                    }
                }
                if action == "finish" {
                let answer = args.get("answer").and_then(Value::as_str).filter(|a| !a.trim().is_empty()).unwrap_or(&call.note).trim().to_string();
                st.log.push(json!({"step":step,"action":"finish","summary":clean(&answer,200)}));
                let refused_draft = st.log.iter().any(|l| l["action"] == "stage" || l["action"] == "stage_many");
                if caps.plan_and_check && !st.checked && (!st.staged.is_empty() || refused_draft || asks_for_drafts(&goal)) {
                    // the check costs no step, and the answer in hand is kept in case the run goes no further
                    let Some(db) = writes::open(&cfg) else { return };
                    st.checked = true;
                    st.step = step - 1;
                    st.answer = answer;
                    st.log.pop();
                    st.log.push(json!({"step":step,"action":"check","summary":"Compare the drafts with the goal before finishing"}));
                    st.messages.push(json!({"role":"user","content":check_text(&db, &goal, &st.staged)}));
                    continue;
                }
                st.answer = answer;
                finished = true;
                break;
            } else if st.web_seen && web_refuses(&action, &goal) {
                st.log.push(json!({"step":step,"action":action,"summary":"Not run: the goal does not ask for it, and web pages were read"}));
                observation = format!("Not run: after web pages were read, \"{action}\" is only done when the goal itself asks for it. Answer with finish, or go on reading.");
            } else if action == "web_search" || action == "web_read" {
                let Some(db) = writes::open(&cfg) else { return };
                let policy = super::internet::policy(&db);
                let lang_of = st.web.clone().unwrap_or_default();
                if action == "web_search" {
                    let asked = args["query"].as_str().unwrap_or("");
                    // a query that would carry something of the world is replaced by the goal
                    let query = super::internet::gather::safe_query(&db, wid, asked, &goal).or_else(|why| {
                        st.log.push(json!({"step":step,"action":"web_search","summary":format!("Query not sent: {why}")}));
                        super::internet::gather::safe_query(&db, wid, &super::internet::gather::fallback_query(&goal), &goal)
                    });
                    drop(db);
                    observation = match query {
                        Ok(query) => {
                            let ui = if lang_of.is_empty() { "en" } else { &lang_of };
                            let (text, urls) = super::internet::gather::agent_search(&policy, &query, ui).await;
                            st.web_seen |= !urls.is_empty();
                            st.log.push(json!({"step":step,"action":"web_search","args":{"query":query},"summary":format!("Searched the web for \"{query}\": {} results", urls.len())}));
                            for u in urls {
                                if !st.web_urls.contains(&u) { st.web_urls.push(u); }
                            }
                            clean(&text, room)
                        }
                        Err(why) => format!("Nothing was searched: {why}."),
                    };
                } else {
                    drop(db);
                    let url = args["url"].as_str().unwrap_or("").trim().to_string();
                    match super::internet::gather::agent_read(&policy, &url, &st.web_urls, &goal, room).await {
                        Ok((text, page)) => {
                            st.web_seen = true;
                            let label = labels.cites.iter().find(|c| c["kind"] == "web" && c["url"] == page.url.as_str()).and_then(|c| c["id"].as_str().map(str::to_string))
                                .unwrap_or_else(|| format!("W{}", labels.cites.iter().filter(|c| c["kind"] == "web").count() + 1));
                            labels.add(label.clone(), json!({"id":label,"kind":"web","url":page.url,"ref":page.url,"title":page.title,"excerpt":clean(&page.text,300)}));
                            st.log.push(json!({"step":step,"action":"web_read","args":{"url":page.url},"summary":format!("Read [{label}] {}", clean(&page.title, 120))}));
                            observation = format!("[{label}]\n{text}");
                        }
                        Err(e) => {
                            st.log.push(json!({"step":step,"action":"web_read","args":{"url":clean(&url,300)},"summary":format!("Not read: {}", clean(&e, 160))}));
                            observation = format!("Not read: {e}.");
                        }
                    }
                }
            } else if action == "stage" {
                let Some(db) = writes::open(&cfg) else { return };
                let mut input = args.clone();
                if input.get("operation_id").and_then(Value::as_str).unwrap_or("").is_empty() {
                    input["operation_id"] = json!(format!("agent-{jid}-{step}"));
                }
                if input.get("title").and_then(Value::as_str).unwrap_or("").is_empty() {
                    input["title"] = json!(format!("Agent draft (job {jid})"));
                }
                let (obs, id, did_apply, summary) = stage_one(&db, wid, pid, &input, auto_apply && !st.web_seen);
                if let Some(id) = id {
                    st.staged.push(id);
                    if did_apply { st.applied.push(id); }
                }
                st.log.push(json!({"step":step,"action":"stage","summary":summary}));
                observation = obs;
            } else if action == "stage_many" {
                // (WB-14) up to MAX_STAGE_MANY drafts in one step: one observation line each, warnings included
                let Some(db) = writes::open(&cfg) else { return };
                let list: Vec<Value> = args.get("drafts").or_else(|| args.get("entities")).or_else(|| args.get("items")).and_then(Value::as_array).cloned().unwrap_or_default();
                let mut lines: Vec<String> = Vec::new();
                let (mut ok, mut refused) = (0, 0);
                for (k, d) in list.iter().enumerate() {
                    if k >= MAX_STAGE_MANY {
                        lines.push(format!("{}. Not staged: at most {MAX_STAGE_MANY} drafts per stage_many; send the rest in another step.", k + 1));
                        refused += 1;
                        continue;
                    }
                    let mut input = d.clone();
                    // a bare entity object (name, kind, body ...) is an entity draft
                    if !input.get("payload").is_some_and(Value::is_object) {
                        if input.is_object() { input = json!({"kind": "entity", "action": "create", "payload": d}); } else { lines.push(format!("{}. Not staged: not an object.", k + 1)); refused += 1; continue; }
                    }
                    if input.get("kind").and_then(Value::as_str).unwrap_or("").is_empty() { input["kind"] = json!("entity"); }
                    input["operation_id"] = json!(format!("agent-{jid}-{step}-{}", k + 1));
                    if input.get("title").and_then(Value::as_str).unwrap_or("").is_empty() {
                        input["title"] = json!(input["payload"].get("name").or_else(|| input["payload"].get("title")).and_then(Value::as_str).map(|n| format!("Create {n}")).unwrap_or_else(|| format!("Agent draft (job {jid})")));
                    }
                    let (obs, id, did_apply, _) = stage_one(&db, wid, pid, &input, auto_apply && !st.web_seen);
                    if let Some(id) = id {
                        st.staged.push(id);
                        if did_apply { st.applied.push(id); }
                        ok += 1;
                    } else { refused += 1; }
                    lines.push(format!("{}. {}", k + 1, clean(&obs, 400)));
                }
                st.log.push(json!({"step":step,"action":"stage_many","summary":format!("Staged {ok} draft(s), {refused} not staged")}));
                observation = lines.join("\n");
            } else if action == "make_stats" {
                // one build, waited for here, staged in THIS project's Drafts & Changes — never applied (D7, OD-2)
                let eid = args.get("entity_id").and_then(Value::as_i64).unwrap_or(0);
                match crate::ai_stats::run::build_and_stage(&cfg, wid, pid, eid, &args).await {
                    Ok((cid, label)) => {
                        st.staged.push(cid);
                        st.log.push(json!({"step":step,"action":"make_stats","summary":format!("Staged stats draft #{cid} ({label})")}));
                        observation = format!("Staged statistics draft #{cid} for entity {eid} (“{label}”). It is a draft: the GM reads the diff and applies it, or discards it. Do not write the numbers yourself.");
                    }
                    Err((e, _rid)) => {
                        st.log.push(json!({"step":step,"action":"make_stats","summary":format!("Failed: {}", clean(&e, 160))}));
                        observation = format!("The statistics could not be made: {}.", clean(&e, 200));
                    }
                }
            } else if action == "look" {
                let seen = super::look::run(&cfg, &backend, &model, wid, &args, st.looks < caps.looks, caps.looks).await;
                if seen.used {
                    st.looks += 1;
                }
                if let Some((label, cite)) = seen.cite {
                    labels.add(label, cite);
                }
                st.log.push(json!({"step":step,"action":"look","args":args,"summary":clean(&seen.summary,160)}));
                observation = clean(&seen.text, room);
            } else if action == "read" {
                let Some(db) = writes::open(&cfg) else { return };
                let calls = args["calls"].as_array().cloned().unwrap_or_default();
                let (text, names) = read_many(&db, wid, pid, &calls, room, &mut st.source_labels, &mut labels);
                st.log.push(json!({"step":step,"action":"read","args":args,"summary":format!("{} lookups: {names}", calls.len().min(kit::MAX_READS))}));
                observation = text;
            } else if READ_TOOLS.contains(&action.as_str()) {
                let Some(db) = writes::open(&cfg) else { return };
                let text = read_one(&db, wid, pid, &action, &args, &mut st.source_labels, &mut labels);
                st.log.push(json!({"step":step,"action":action,"args":args,"summary":clean(&text,160)}));
                observation = clean(&text, room);
            } else if super::tools::WORK_TOOLS.contains(&action.as_str()) {
                let Some(db) = writes::open(&cfg) else { return };
                let result = super::tools::run(&cfg, &db, wid, pid, &action, &args, "agent", jid);
                let mut entry = json!({"step":step,"action":action,"args":clean(&nd_render::py_dumps_compact(&args),300),"summary":super::tools::summarize(&action, &result)});
                if action == "create_file" && result["ok"] == json!(true) {
                    st.made.push(result["file"].clone());
                    entry["file"] = result["file"].clone();
                }
                if action == "run_script" {
                    // the script and what it printed, for the collapsed block in the job log
                    entry["script"] = json!({"code": clean(args.get("code").and_then(Value::as_str).unwrap_or(""), 4000), "output": clean(result["output"].as_str().unwrap_or(""), 4000), "ok": result["ok"], "error": result["error"]});
                }
                st.log.push(entry);
                observation = clean(&nd_render::py_dumps_compact(&result), room);
            } else {
                // "ask": the agent stops and asks the GM, exactly like a chat turn: the job waits, its state is saved on
                // the job row, and answering resumes the same loop at the next step
                let raw = args.get("ask").cloned().filter(|v| v.is_object()).unwrap_or(args.clone());
                match super::ask::normalize(&raw) {
                    Err(e) => {
                        st.log.push(json!({"step":step,"action":"ask","summary":format!("Not a valid question set: {}", clean(&e, 120))}));
                        observation = format!("That ask was not valid: {e}. Ask with {{\"questions\":[{{\"id\":\"…\",\"question\":\"…\",\"options\":[{{\"label\":\"…\"}}]}}]}} (2 to 4 options each, at most 4 questions), or decide yourself and state the assumption.");
                    }
                    Ok(a) => {
                        let earlier: Vec<super::ask::Ask> = writes::open(&cfg).map(|db| db.prepare("SELECT questions_json FROM ai_asks WHERE job_id=?1 AND status IN ('answered','skipped')").and_then(|mut s| s.query_map(params![jid], |r| r.get::<_, String>(0)).map(|it| it.flatten().filter_map(|j| serde_json::from_str::<Value>(&j).ok()).filter_map(|v| super::ask::Ask::from_value(&v)).collect::<Vec<_>>())).unwrap_or_default()).unwrap_or_default();
                        let (kept, dropped) = super::ask::dedupe(a, &earlier);
                        // the same rules as a chat turn (WB-12/WB-19/WB-31): a choice the GM already remembered, a yes/no or wrong-script question, and one the world's own
                        // text answers are not asked; the options that are left are grounded in the world's names
                        let mut kept = kept;
                        let (mut by_prefs, mut by_world) = (0usize, 0usize);
                        if !kept.questions.is_empty() {
                            let Some(db) = writes::open(&cfg) else { return };
                            let prefs = super::settings::project_prefs(&db, wid, pid);
                            let n0 = kept.questions.len();
                            kept = super::ask::drop_decided(kept, &prefs).0;
                            by_prefs = n0 - kept.questions.len();
                            let _ = super::ask::quality(&mut kept, &goal);
                            let n1 = kept.questions.len();
                            kept = super::ask::answered_by_world(&db, wid, kept);
                            by_world = n1 - kept.questions.len();
                            super::ask::ground_options(&db, wid, &mut kept);
                        }
                        if kept.questions.is_empty() {
                            let (what, tell) = if by_prefs + by_world > 0 && dropped == 0 {
                                ("Answered already", format!("The GM's saved choices ({by_prefs}) and the world's own text ({by_world}) already answer those questions. Do not ask them again: use the world's text and the saved choices, state any assumption, and carry on."))
                            } else {
                                ("Already asked", format!("You already asked that ({dropped} duplicate question(s)). Decide yourself, state the assumption, and carry on."))
                            };
                            st.log.push(json!({"step":step,"action":"ask","summary":what}));
                            observation = tell;
                        } else {
                            let Some(db) = writes::open(&cfg) else { return };
                            let now = now_secs();
                            let _ = db.execute("INSERT INTO ai_asks (world_id, origin, project_id, job_id, round, status, preface, questions_json, created_at) VALUES (?1,'job',?2,?3,?4,'waiting',?5,?6,?7)", params![wid, pid, jid, st.asks + 1, args.get("preface").and_then(Value::as_str).unwrap_or(""), kept.to_value().to_string(), now]);
                            let aid = db.last_insert_rowid();
                            st.asks += 1;
                            st.pending_action = None;
                            st.cites = labels.cites.clone();
                            st.seen = labels.seen.iter().cloned().collect();
                            let mut result = result_of(&st, step);
                            for (k, v) in [("think_state", think.to_value()), ("lang", json!(lang)), ("ask_id", json!(aid)), ("state", st.to_value())] {
                                result[k] = v;
                            }
                            let _ = db.execute("UPDATE ai_project_jobs SET status='waiting', result_json=?1 WHERE id=?2 AND status='running'", params![result.to_string(), jid]);
                            return;
                        }
                    }
                }
            }
            st.pending_action = None;
            st.last_call = this;
            st.messages.push(json!({"role":"user","content":format!("Observation (step {step} of {max_steps}):\n{observation}")}));
            }
        }
        if let Some(db) = writes::open(&cfg) {
            st.cites = labels.cites.clone();
            st.seen = labels.seen.iter().cloned().collect();
            let mut result = result_of(&st, st.step);
            result["state"] = st.to_value();
            job_progress(&db, jid, &result);
        }
    }

    let Some(db) = writes::open(&cfg) else { return };
    if job_status(&db, jid) != "running" {
        return;
    }
    // (LM-18) a run that already had its answer before the check keeps it, whatever went wrong after
    if !failure.is_empty() && st.answer.is_empty() {
        job_finish(&db, jid, "failed", &result_of(&st, st.step), &failure);
        return;
    }
    // an answer given before the check counts, whatever came after it
    let finished = finished || !st.answer.is_empty();
    let answer = if st.answer.is_empty() { "The agent stopped at its step limit without a final answer.".to_string() } else { st.answer.clone() };
    let pending: Vec<i64> = st.staged.iter().copied().filter(|id| !st.applied.contains(id)).collect();
    let mut staged_note = String::new();
    if !st.applied.is_empty() {
        staged_note.push_str(&format!("\n\nApplied to the world automatically (this project auto-applies; undo them in Drafts & Changes): {}", st.applied.iter().map(|id| format!("change #{id}")).collect::<Vec<_>>().join(", ")));
    }
    if !pending.is_empty() {
        staged_note.push_str(&format!("\n\nStaged for your review (nothing is applied): {}", pending.iter().map(|id| format!("change #{id}")).collect::<Vec<_>>().join(", ")));
    }
    if !st.made.is_empty() {
        staged_note.push_str(&format!("\n\nFiles made (download them in Reports): {}", st.made.iter().map(|f| f["name"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join(", ")));
    }
    let pages: Vec<String> = labels.cites.iter().filter(|c| c["kind"] == "web").map(|c| format!("- [{}] {} — {}", c["id"].as_str().unwrap_or(""), c["title"].as_str().unwrap_or(""), c["url"].as_str().unwrap_or(""))).collect();
    if !pages.is_empty() {
        staged_note.push_str(&format!("\n\nFrom the web (not part of your world unless you decide so):\n{}", pages.join("\n")));
    }
    let body = format!("{answer}{staged_note}");
    crate::sources::annotate(&db, wid, &mut labels.cites);
    let _ = db.execute_batch("BEGIN IMMEDIATE");
    let artifact = insert_artifact(&db, wid, pid, "agent_report", &format!("Agent: {}", clean(&goal, 80)), &body, &Value::Array(labels.cites.clone()));
    let Some(artifact) = artifact else {
        let _ = db.execute_batch("ROLLBACK");
        return;
    };
    let mut result = result_of(&st, st.step);
    for (k, v) in [("ok", json!(true)), ("finished", json!(finished)), ("artifact_id", json!(artifact)), ("citations", json!(labels.cites))] {
        result[k] = v;
    }
    // a report on the world as it is says what it claims without support, like a chat answer
    if rules.intent == super::policy::Intent::Facts {
        let check = crate::sources::check_answer(&answer, &labels.cites);
        if !check.is_null() {
            result["evidence_check"] = check;
        }
    }
    let final_status = if finished { "completed" } else { "incomplete" };
    job_finish(&db, jid, final_status, &result, "");
    let finalized = db
        .query_row("SELECT status FROM ai_project_jobs WHERE id=?1", params![jid], |r| r.get::<_, String>(0))
        .is_ok_and(|status| status == final_status);
    if !finalized {
        let _ = db.execute_batch("ROLLBACK");
        return;
    }
    let _ = db.execute_batch("COMMIT");
}
