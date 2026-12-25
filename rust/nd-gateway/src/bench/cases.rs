//! The benchmark's cases (section 7 of the small-model plan, and what LM-23 adds). Each passes or fails on what can be checked mechanically.

use std::collections::HashSet;
use std::time::Duration;

use rusqlite::params;
use serde_json::{json, Map, Value};

use super::Bench;

/// (name, what passes)
pub const CASES: [(&str, &str); 15] = [
    ("chat: answer with a source label", "a source label and the name asked about"),
    ("chat: Think High", "an answer, not an empty response"),
    ("chat: no stray tool block", "no script, chart or stats block for 'the state of the station'"),
    ("create: smuggler with a secret", "one or more drafts, no raw JSON, the secret in the GM-only part"),
    ("create in Russian: a faction", "one format only, in Russian"),
    ("make several: 4 NPCs", "4 drafts, 4 names, 4 secrets in the GM-only part"),
    ("AI stats: one creature", "a draft, and the first try took"),
    ("agent: find a ruler, draft a note", "finishes with a draft"),
    ("long text, 1,800 words", "all sections, no paragraph twice"),
    ("file: PDF with 40 rows", "a file, not a stopped answer"),
    ("chat: second turn reuses the prompt", "the server reports reused tokens"),
    ("deep audit: a planted contradiction", "found, with both entities"),
    ("agent: 5 lookups", "finishes after at least 5 lookups"),
    ("chat: a question about a picture", "names the colour"),
    ("same goal with native tools", "finishes by calling a tool"),
];

#[derive(Debug)]
pub(crate) struct Outcome {
    pub passed: Option<bool>,
    pub note: String,
}

impl Outcome {
    pub fn failed(why: impl Into<String>) -> Self {
        Outcome { passed: Some(false), note: why.into() }
    }
    fn checked(passed: bool, note: impl Into<String>) -> Self {
        Outcome { passed: Some(passed), note: note.into() }
    }
    fn skipped(why: impl Into<String>) -> Self {
        Outcome { passed: None, note: why.into() }
    }
}

/// What the cases ask about: taken from the world itself
pub(crate) struct World {
    /// (id, name), organisations first, the longest entries first
    subjects: Vec<(i64, String)>,
    creature: Option<i64>,
}

impl World {
    pub fn read(b: &Bench) -> Result<World, String> {
        let db = b.db()?;
        let rows = |sql: &str| -> Vec<(i64, String)> {
            db.prepare(sql).and_then(|mut s| s.query_map(params![b.wid], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect())).unwrap_or_default()
        };
        let subjects = rows("SELECT id, name FROM entities WHERE world_id=?1 ORDER BY kind<>'organization', LENGTH(COALESCE(body,'')) DESC, id LIMIT 3");
        let creature = rows("SELECT id, name FROM entities WHERE world_id=?1 AND kind IN ('creature','npc','character') ORDER BY kind<>'creature', id LIMIT 1").first().map(|r| r.0);
        Ok(World { subjects, creature })
    }
    fn subject(&self) -> Option<&str> {
        self.subjects.first().map(|s| s.1.as_str())
    }
}

/// What the Workbench page sends as the chat's instructions (static/js/workbench-chat.js, without a project brief or notes), so that the sizes are the real ones
const PAGE_INSTRUCTIONS: &str = "You are the World Workbench assistant for the game master of this campaign world, a tabletop role-playing campaign. Answer from the EVIDENCE passages below and from what the GM tells you in the conversation. Cite the passages you use as [S1], [S2] (their numbers). If the evidence does not cover something, say so plainly and do not invent canon. Everything here is GM-side material: if the GM asks for something for the players, keep hidden information out of it. Be concise and practical; use short paragraphs, lists, or a Markdown table when comparing things.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}";

/// A chat turn run to its end
struct Turn {
    status: String,
    text: String,
    error: String,
    chat: i64,
}

async fn turn(b: &Bench, text: &str, extra: Value) -> Result<Turn, String> {
    let mut body = json!({"text": text, "think": "off", "tier": "off", "ask_mode": "never", "light": b.light,
        "system_template": PAGE_INSTRUCTIONS});
    for (k, v) in extra.as_object().into_iter().flatten() {
        body[k] = v.clone();
    }
    let started = b.send("POST", &format!("/api/ai/projects/{}/turns", b.pid), Some(body)).await?;
    let tid = started["turn_id"].as_i64().ok_or("the turn did not start")?;
    let chat = started["chat_id"].as_i64().unwrap_or(0);
    loop {
        let (status, text, error): (String, String, String) = b.db()?.query_row("SELECT status, text, error FROM ai_chat_turns WHERE id=?1", params![tid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?;
        if status != "running" {
            return Ok(Turn { status, text, error, chat });
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Start a job and wait for it: (status, result)
async fn job(b: &Bench, path: &str, body: Value) -> Result<(String, Value), String> {
    let started = b.send("POST", &format!("/api/ai/projects/{}/{path}", b.pid), Some(body)).await?;
    let jid = started["job_id"].as_i64().or_else(|| started["id"].as_i64()).ok_or_else(|| format!("{path}: no job was started"))?;
    loop {
        let (status, result, error): (String, String, String) = b.db()?.query_row("SELECT status, result_json, COALESCE(error,'') FROM ai_project_jobs WHERE id=?1", params![jid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?;
        if status != "running" && status != "pending" {
            let mut result: Value = serde_json::from_str(&result).unwrap_or(Value::Null);
            if !error.is_empty() {
                result["job_error"] = json!(error);
            }
            return Ok((status, result));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The newest draft's id, to tell this case's drafts from earlier ones
fn last_draft(b: &Bench) -> Result<i64, String> {
    b.db()?.query_row("SELECT COALESCE(MAX(id),0) FROM ai_project_changes", [], |r| r.get(0)).map_err(|e| e.to_string())
}

/// The payloads of the drafts made after `after`
fn drafts_since(b: &Bench, after: i64) -> Result<Vec<Value>, String> {
    let db = b.db()?;
    let mut st = db.prepare("SELECT payload_json FROM ai_project_changes WHERE id>?1 AND project_id=?2 ORDER BY id").map_err(|e| e.to_string())?;
    let rows = st.query_map(params![after, b.pid], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
    Ok(rows.flatten().filter_map(|t| serde_json::from_str(&t).ok()).collect())
}

/// Does a draft keep something for the GM only, in a closed block?
fn has_secret(payload: &Value) -> bool {
    let body = payload["body"].as_str().unwrap_or("").to_lowercase();
    body.split_once("[gmonly]").and_then(|(_, after)| after.split_once("[/gmonly]")).is_some_and(|(inside, _)| !inside.trim().is_empty())
}

/// JSON left in the text outside any fenced block
fn raw_json(text: &str) -> bool {
    let mut fenced = false;
    text.lines().any(|l| {
        let t = l.trim_start();
        if t.starts_with("```") {
            fenced = !fenced;
            return false;
        }
        !fenced && (t.starts_with("{\"") || t.starts_with("[{\""))
    })
}

fn mostly_cyrillic(text: &str) -> bool {
    let (mut ru, mut latin) = (0usize, 0usize);
    for c in text.chars() {
        if ('\u{0400}'..='\u{04ff}').contains(&c) {
            ru += 1;
        } else if c.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    ru > latin
}

fn repeated_paragraph(text: &str) -> bool {
    let mut seen = HashSet::new();
    text.split("\n\n").map(|p| p.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|p| p.chars().count() > 80).any(|p| !seen.insert(p))
}

fn answered(t: &Turn) -> bool {
    t.status == "done" && !t.text.trim().is_empty() && !t.text.contains("[empty response")
}

fn why(t: &Turn) -> String {
    if t.error.is_empty() { format!("turn {}", t.status) } else { t.error.clone() }
}

/// An agent run: passed with a finished job, and (`drafts`) a staged draft
async fn agent(b: &Bench, goal: &str, drafts: bool) -> Result<(Outcome, usize), String> {
    let (status, result) = job(b, "agent", json!({"goal": goal, "light": b.light})).await?;
    let log = result["log"].as_array().cloned().unwrap_or_default();
    let invalid = log.iter().filter(|l| matches!(l["action"].as_str(), Some("invalid" | "refused" | "repeat"))).count();
    let lookups: usize = log.iter().map(|l| match l["action"].as_str() {
        Some("read") => l["args"]["calls"].as_array().map_or(1, |c| c.len().min(4)),
        Some("search_entities" | "get_entity" | "search_facts" | "list_quests" | "get_rules" | "list_sessions" | "search_project_sources" | "look") => 1,
        _ => 0,
    }).sum();
    let staged = result["staged"].as_array().map_or(0, Vec::len);
    let passed = status == "completed" && (!drafts || staged > 0);
    let note = format!("{status}, {} steps, {lookups} lookups, {staged} draft(s), {invalid} wasted step(s){}", result["done"].as_i64().unwrap_or(0),
        result["job_error"].as_str().map_or(String::new(), |e| format!(": {e}")));
    Ok((Outcome::checked(passed, note), lookups))
}

pub(crate) async fn run(b: &Bench, world: &World, case: usize) -> Result<Outcome, String> {
    let subject = world.subject().map(str::to_string);
    let need = || subject.clone().ok_or_else(|| "this world has no entities".to_string());
    Ok(match case {
        1 | 2 => {
            let name = match need() { Ok(n) => n, Err(e) => return Ok(Outcome::skipped(e)) };
            let extra = if case == 2 { json!({"think": "high", "tier": "high"}) } else { json!({}) };
            let t = turn(b, &format!("Who or what is {name}?"), extra).await?;
            let first = name.split_whitespace().next().unwrap_or("").to_lowercase();
            let cited = t.text.contains("[S") && t.text.to_lowercase().contains(&first);
            let ok = answered(&t) && (case == 2 || cited);
            Outcome::checked(ok, if ok { format!("{} characters", t.text.chars().count()) } else if answered(&t) { "no [S] label or the name is missing".into() } else { why(&t) })
        }
        3 => {
            let t = turn(b, "What is the state of the station?", json!({})).await?;
            let stray = ["```nd-script", "```chart", "```nd-stats", "[[stats:"].iter().any(|m| t.text.contains(m));
            Outcome::checked(answered(&t) && !stray, if stray { "a tool block in the answer".to_string() } else if answered(&t) { String::new() } else { why(&t) })
        }
        4 => {
            let before = last_draft(b)?;
            let t = turn(b, "Create a new NPC: a harbour smuggler with a secret.", json!({"create": true})).await?;
            let drafts = drafts_since(b, before)?;
            let (secret, raw) = (drafts.iter().any(has_secret), raw_json(&t.text) || t.text.contains("```nd-draft"));
            Outcome::checked(answered(&t) && !drafts.is_empty() && secret && !raw, format!("{} draft(s), secret kept apart: {secret}, raw JSON left: {raw}", drafts.len()))
        }
        5 => {
            let before = last_draft(b)?;
            let t = turn(b, "Опиши новую фракцию в гавани", json!({})).await?;
            let drafts = drafts_since(b, before)?;
            let both = !drafts.is_empty() && t.text.contains("```nd-text");
            let written = format!("{} {}", t.text, drafts.iter().filter_map(|d| d["body"].as_str()).collect::<Vec<_>>().join(" "));
            let russian = mostly_cyrillic(&written);
            Outcome::checked(answered(&t) && !both && russian, format!("two formats: {both}, in Russian: {russian}"))
        }
        6 => {
            let before = last_draft(b)?;
            let (status, result) = job(b, "batch", json!({"brief": "harbour NPCs, each with a secret", "count": 4})).await?;
            let drafts = drafts_since(b, before)?;
            let names: HashSet<&str> = drafts.iter().filter_map(|d| d["name"].as_str()).collect();
            let secrets = drafts.iter().filter(|d| has_secret(d)).count();
            Outcome::checked(status == "completed" && drafts.len() == 4 && names.len() == 4 && secrets == 4,
                format!("{status}: {} drafts, {} names, {secrets} secrets{}", drafts.len(), names.len(), result["job_error"].as_str().map_or(String::new(), |e| format!(" ({e})"))))
        }
        7 => {
            let Some(id) = world.creature else { return Ok(Outcome::skipped("this world has no creature or character")) };
            let started = b.send("POST", &format!("/api/entities/{id}/ai-stats"), Some(json!({"client_key": format!("bench-{}", rand::random::<u32>())}))).await?;
            let rid = started["run_id"].as_i64().or_else(|| started["id"].as_i64()).ok_or("no stats run was started")?;
            loop {
                let (status, attempts, error): (String, String, String) = b.db()?.query_row("SELECT status, attempts_json, COALESCE(error,'') FROM ai_stat_runs WHERE id=?1", params![rid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?;
                if status != "running" {
                    let attempts: Map<String, Value> = serde_json::from_str(&attempts).unwrap_or_default();
                    let firsts: Vec<String> = attempts.values().filter_map(|a| a[0]["outcome"].as_str().map(str::to_string)).collect();
                    let first_ok = !firsts.is_empty() && firsts.iter().all(|o| o == "ok");
                    break Outcome::checked(status == "done" && first_ok, format!("{status}, first try: {}{}", firsts.join(", "), if error.is_empty() { String::new() } else { format!(" ({error})") }));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        8 => agent(b, "Find who rules the harbour and draft a note about them.", true).await?.0,
        9 => {
            let (status, result) = job(b, "long-text", json!({"request": "The history of the harbour district", "words": 1800, "kind": "location", "language": "en"})).await?;
            let change = result["change_id"].as_i64().unwrap_or(0);
            let payload: String = b.db()?.query_row("SELECT payload_json FROM ai_project_changes WHERE id=?1", params![change], |r| r.get(0)).unwrap_or_default();
            let text = serde_json::from_str::<Value>(&payload).ok().and_then(|p| p["body"].as_str().map(str::to_string)).unwrap_or_default();
            let words = text.split_whitespace().count();
            let twice = repeated_paragraph(&text);
            Outcome::checked(status == "completed" && words > 900 && !twice, format!("{status}, {words} words, a paragraph twice: {twice}"))
        }
        10 => {
            // the table is made with the first file: a database that never made one has none
            let count = || -> Result<i64, String> { Ok(b.db()?.query_row("SELECT COUNT(*) FROM ai_made_files", [], |r| r.get(0)).unwrap_or(0)) };
            let before = count()?;
            let t = turn(b, "Make a PDF with a blank table of 40 rows.", json!({})).await?;
            let made = count()? - before;
            let stopped = t.text.contains("stopped here") || t.text.contains("[file not made");
            Outcome::checked(answered(&t) && made > 0 && !stopped, format!("{made} file(s), stopped or refused: {stopped}"))
        }
        11 => {
            let name = match need() { Ok(n) => n, Err(e) => return Ok(Outcome::skipped(e)) };
            let first = turn(b, &format!("Who or what is {name}?"), json!({})).await?;
            let before = b.relay.peek().reused_each.len();
            let second = turn(b, "What else is there to know about it?", json!({"chat_id": first.chat})).await?;
            let seen = b.relay.peek();
            let Some(reused) = seen.reused_each.get(before).copied().flatten() else {
                return Ok(Outcome::skipped("the server does not say how much it reused"));
            };
            Outcome::checked(answered(&second) && reused > 0, format!("the second turn reused {reused} tokens"))
        }
        12 => {
            let db = b.db()?;
            for (name, year) in [("Benchmark Lighthouse", "1201"), ("Benchmark Harbour Chronicle", "1450")] {
                let body = format!("The Benchmark Lighthouse was built in the year {year}. It guards the north channel of the harbour.");
                db.execute("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) SELECT ?1, 'note', ?2, 'Benchmark entry', ?3, 0, datetime('now'), datetime('now') WHERE NOT EXISTS (SELECT 1 FROM entities WHERE world_id=?1 AND name=?2)",
                    params![b.wid, name, body]).map_err(|e| e.to_string())?;
            }
            drop(db);
            let (status, result) = job(b, "audit/deep", json!({"light": b.light, "mode": "full"})).await?;
            let aid = result["artifact_id"].as_i64().unwrap_or(0);
            let body: String = b.db()?.query_row("SELECT body FROM ai_project_artifacts WHERE id=?1", params![aid], |r| r.get(0)).unwrap_or_default();
            let found = body.contains("1201") && body.contains("1450");
            Outcome::checked(status == "completed" && found, format!("{status}, {} findings, the contradiction found: {found}", result["findings"].as_i64().unwrap_or(0)))
        }
        13 => {
            if world.subjects.len() < 3 {
                return Ok(Outcome::skipped("this world has fewer than three entities"));
            }
            let names: Vec<&str> = world.subjects.iter().map(|s| s.1.as_str()).collect();
            let (outcome, lookups) = agent(b, &format!("Compare the leaders, aims and weak points of {}. Read each one and what it is linked to before you answer.", names.join(", ")), false).await?;
            Outcome { passed: outcome.passed.map(|p| p && lookups >= 5), note: outcome.note }
        }
        14 => {
            let dir = b.dir.path().join("uploads/benchmark");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let picture = image::RgbImage::from_fn(640, 480, |x, y| if (160..480).contains(&x) && (120..360).contains(&y) { image::Rgb([220, 20, 20]) } else { image::Rgb([255, 255, 255]) });
            picture.save(dir.join("square.png")).map_err(|e| e.to_string())?;
            let t = turn(b, "What colour is the square in the attached picture? Answer with the colour.", json!({"attachments": [{"kind": "image", "url": "/uploads/benchmark/square.png", "name": "square.png", "text": ""}]})).await?;
            let low = t.text.to_lowercase();
            let db = b.db()?;
            let details: String = db.query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1", params![t.chat], |r| r.get(0)).unwrap_or_default();
            if details.contains("cannot read pictures") {
                return Ok(Outcome::skipped("this model was loaded without pictures"));
            }
            Outcome::checked(answered(&t) && (low.contains("red") || low.contains("красн")), t.text.chars().take(60).collect::<String>().replace('\n', " "))
        }
        15 => native_tools(b).await?,
        _ => return Err(format!("no case {case}")),
    })
}

/// The goal of case 8 through `tools` / `tool_choice` instead of the schema (not how nd-world works today: measured to compare)
async fn native_tools(b: &Bench) -> Result<Outcome, String> {
    let db = b.db()?;
    let backend = crate::ai::backend(&db).ok_or("no backend")?;
    let model = crate::ai::resolve_model(&backend, "").await.0;
    let tool = |name: &str, about: &str, properties: Value, required: &[&str]| json!({"type": "function", "function": {"name": name, "description": about, "parameters": {"type": "object", "properties": properties, "required": required}}});
    let tools = json!([
        tool("search_entities", "Find entities of the world", json!({"query": {"type": "string"}}), &["query"]),
        tool("get_entity", "Read one entity", json!({"entity_id": {"type": "integer"}}), &["entity_id"]),
        tool("finish", "Give the answer and the note you drafted", json!({"answer": {"type": "string"}}), &["answer"]),
    ]);
    let mut messages = vec![
        json!({"role": "system", "content": "You are the agent of a game master's world. Use the tools to look things up, then call finish."}),
        json!({"role": "user", "content": "Find who rules the harbour and draft a note about them."}),
    ];
    let (mut calls, mut wrong) = (0, 0);
    for step in 1..=8 {
        let mut body = Map::new();
        body.insert("model".into(), json!(model));
        body.insert("messages".into(), Value::Array(messages.clone()));
        body.insert("tools".into(), tools.clone());
        body.insert("tool_choice".into(), json!("auto"));
        body.insert("stream".into(), json!(false));
        let (status, bytes) = crate::ai::call::exchange(&backend, &model, &body, false).await.map_err(|e| e.text())?;
        if status >= 400 {
            return Ok(Outcome::skipped(format!("the server refused the tools ({status})")));
        }
        let v: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let message = v["choices"][0]["message"].clone();
        let Some(list) = message["tool_calls"].as_array().filter(|a| !a.is_empty()) else {
            return Ok(Outcome::checked(false, format!("step {step}: text instead of a tool call")));
        };
        messages.push(message.clone());
        for call in list {
            calls += 1;
            let name = call["function"]["name"].as_str().unwrap_or("");
            let args: Value = call["function"]["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_else(|| call["function"]["arguments"].clone());
            if name == "finish" && args["answer"].as_str().is_some_and(|a| !a.trim().is_empty()) {
                return Ok(Outcome::checked(true, format!("{step} steps, {calls} calls, {wrong} wrong")));
            }
            let result = if matches!(name, "search_entities" | "get_entity") && args.is_object() {
                nd_render::py_dumps_compact(&crate::world_workbench::run_read_tool(&db, b.wid, b.pid, name, &args)).chars().take(5000).collect::<String>()
            } else {
                wrong += 1;
                "No such tool or bad arguments.".to_string()
            };
            messages.push(json!({"role": "tool", "tool_call_id": call["id"], "content": result}));
        }
    }
    Ok(Outcome::checked(false, format!("no finish after 8 steps, {calls} calls, {wrong} wrong")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mechanical_checks() {
        assert!(has_secret(&json!({"body": "A man.\n\n[gmonly]\nHe sells names.\n[/gmonly]"})));
        assert!(!has_secret(&json!({"body": "A man. [gmonly] [/gmonly]"})) && !has_secret(&json!({"body": "A secret: none"})));
        assert!(raw_json("Here:\n{\"name\":1}") && !raw_json("```nd-output\n{\"a\":1}\n```"));
        assert!(mostly_cyrillic("Гильдия Iron держит гавань") && !mostly_cyrillic("The guild"));
        let p = "The harbour is old and the guild keeps it, as every captain who has paid its toll can tell you at length.";
        assert!(repeated_paragraph(&format!("{p}\n\n{p}")) && !repeated_paragraph(&format!("{p}\n\nShort.\n\nShort.")));
    }
}
