//! The Workbench's work tools, shared by the agent loop, the chat and `POST .../tools/<name>/run`: `create_file`, `run_script`, `roll_dice`, `read_file`,
//! `list_artifacts`. None of them changes world data (that stays the staged-changes flow): they write only the project's own made files and reports.
//!
//! The model does not need native tool calling. The agent already asks for one JSON action per step; the chat uses fenced blocks (`nd-file`, `nd-script`)
//! that the server runs when the answer is finished ([`apply_directives`]), so any model Studio loads can use them.
use super::{clean, files, script};
use crate::config::Config;
use rusqlite::Connection;
use serde_json::{json, Value};

pub const WORK_TOOLS: [&str; 5] = ["create_file", "run_script", "roll_dice", "read_file", "list_artifacts"];

pub fn definitions() -> Vec<Value> {
    vec![
        json!({"name":"create_file","access":"write_file","world_scoped":true,"writes_world":false,"summary":"Make a downloadable file (md, txt, csv, json, html, pdf, docx, xlsx, zip, svg chart) in Reports"}),
        json!({"name":"run_script","access":"compute","world_scoped":true,"writes_world":false,"summary":"Run a sandboxed Rhai script: maths, dice, tables, text and JSON"}),
        json!({"name":"roll_dice","access":"compute","world_scoped":true,"writes_world":false,"summary":"Roll dice (2d6+3, 4d6kh3) with exact odds; optional seed"}),
        json!({"name":"read_file","access":"read","world_scoped":true,"writes_world":false,"summary":"Read a file made earlier, an attached project file or a report"}),
        json!({"name":"list_artifacts","access":"read","world_scoped":true,"writes_world":false,"summary":"List made files, attached files and reports of the project"}),
        json!({"name":"make_stats","access":"write_preview","world_scoped":true,"writes_world":false,"summary":"Ask for game statistics for one entity of this world; a draft change (kind entity_stats) is staged for the GM to review"}),
    ]
}

/// How the agent is told about the tools (added to its system prompt).
pub const AGENT_TEXT: &str = "Work tools (they never change the world): create_file {name, format: md|txt|csv|json|html|pdf|docx|xlsx|zip|svg, title, content (Markdown for md/html/pdf/docx; CSV text for csv), rows (array of arrays, for csv/xlsx), sheets [{name, rows}] (xlsx), data (json), chart (svg: a chart spec {type: bar|line|area|pie|donut|scatter, title, labels, series: [{name, values}], stacked, horizontal, unit}), include [names or ids of earlier files] + entries [{name, content}] (zip), replaces (id of a file you revise), add_to_project (true: also add its text to the project's sources; default false)}; run_script {code, data, evidence_query, seed} runs a sandboxed Rhai script (no files or network; DATA and EVIDENCE are readable; print() output and the last value come back); roll_dice {notation, times, seed, target}; read_file {id | name | project_file_id | artifact_id, offset}; list_artifacts {}. Charts: create_file with format svg and a chart spec draws the chart as a file; chart only numbers you read or computed, never invented ones. Compute with run_script or roll_dice instead of guessing numbers; read a file before you revise it, then create_file with replaces. \"make_stats\" {entity_id, tier?, power?, role?, party_size?, instruction?, read_media?} asks for game statistics for ONE entity of this world: the server reads the entity itself, the world's own rules and this world's stat blocks of the same kind, then stages a draft change the GM reviews and applies. Use it instead of inventing numbers yourself.";

/// How the chat is told about the fenced blocks (added to its system prompt).
pub const CHAT_TEXT: &str = "\n\nFILES AND CALCULATIONS. When the GM asks for a file (a handout, PDF, Word or Excel document, CSV, a zip), write it as a fenced block and the server turns it into a download: ```nd-file pdf Goblin camp handout\n<the file content>\n``` where the first word after nd-file is the format X is the file name (add +source after the format, e.g. ```nd-file md +source Harbor notes, only when the GM asked for the file to be added to the project's sources). pdf, docx, html and md content is Markdown (headings, lists, tables, bold). csv and xlsx content is CSV text (the first row is the header). json content is the JSON. A zip's content is JSON {\"include\":[\"earlier file name\"],\"entries\":[{\"name\":\"a.txt\",\"content\":\"...\"}]}. Write the whole file inside the block, then say in one line what it contains. For maths, odds, dice and generated tables, write a ```nd-script block (Rhai: let x = 2 + 3; print(x); d(20); roll(\"4d6kh3\").total; choose([..]); md_table([[\"a\",\"b\"],[1,2]]); DATA and EVIDENCE are readable) and the server runs it and shows the output below it; do not guess a number you can compute. TABLES AND CHARTS. Use a Markdown table (header row, then a `|---|---|` row, one row per line, a blank line before it) when the GM wants things compared side by side or a list of items with several attributes; use bullets for plain lists. The page shows tables with copy, CSV, chart and expand buttons. Draw a chart only when the GM asks for one or when comparing numbers is the point: write a ```chart block holding one JSON object, e.g. ```chart\n{\"type\":\"bar\",\"title\":\"Goblins per camp\",\"x\":{\"label\":\"Camp\",\"values\":[\"North\",\"East\"]},\"y\":{\"label\":\"Goblins\"},\"series\":[{\"name\":\"Count\",\"values\":[12,7]}],\"unit\":\"\"}\n``` and the page draws it. type is bar, line, area, pie, donut or scatter; add \"stacked\":true or \"horizontal\":true to a bar; several series make a legend; a pie or donut uses the labels and the first series; a scatter takes x.values and each series' values as numbers (or \"points\":[[x,y],...]). At most 200 labels and 12 series. Chart only numbers that are in the evidence, in what the GM said or in a script's output: never invent or estimate a value to fill a chart, and say when a number is missing. To compute the numbers first, use a ```nd-script block and print the finished JSON spec with print(to_json(#{\"type\": \"bar\", labels: [\"a\", \"b\"], series: [#{name: \"n\", values: [1, 2]}]})); then repeat that JSON in a ```chart block. To keep a chart as a file write ```nd-file svg Name with the same JSON inside it (svg is a format like pdf). Never put GM-only secrets in a file unless the GM asked: files are for the GM only. STATISTICS. When the GM asks for numbers for an entity (a creature to fight, what an item does), do not invent them: write a ```nd-stats block holding one JSON object, {\"entity_id\": 12, \"tier\": \"2\", \"role\": \"…\", \"party_size\": 4, \"instruction\": \"…\"}. The server reads that entity, this world's own rules and its stat blocks of the same kind, and drafts the statistics in the background; the block becomes a chip the GM opens to read the draft, apply it or discard it.";

/// (SM-15) The short form of `DRAFT_TEXT` for small and compact models: one filled example and five rules
pub const DRAFT_SHORT: &str = "\n\nMAKING ENTITIES. Write what you made as one ```nd-draft block (JSON; a list for several), like this:\n```nd-draft\n{\"kind\":\"character\",\"name\":\"Tobin Reed\",\"summary\":\"A ferryman in debt.\",\"body\":\"Tobin rows the night crossing.\",\"tags\":[\"river\"],\"secrets\":\"He sells names.\"}\n```\nRules: 1) use a kind from the brief and a name it does not list; 2) body follows BODY LAYOUT below, without [S#] marks; 3) what players must not know goes in `secrets`, not body; 4) optional: \"relations\":[{\"to\":\"name in the world or this block\",\"type\":\"ally\"}], \"fields\" (the brief's template fields only); 5) to change an existing entity add \"update\": its id.";

/// (SM-16) What ✨ Create asks a small or compact model for: plain Markdown, which `prose.rs` reads; a second request fills in the other fields
pub const DRAFT_PROSE: &str = "\n\nMAKING ENTITIES. Write what you made as plain Markdown (no JSON, no code block), like this:\n# Tobin Reed\nSummary: A ferryman in debt.\n\nTobin rows the night crossing.\n\nSecrets: He sells names.\nRules: 1) use a name the brief does not list; 2) lay the description out as BODY LAYOUT below, without [S#] marks; 3) what players must not know goes only under `Secrets:`, at the end; 4) for several entries, start each with `# Name` and `Summary:`; 5) to change an existing entity, add a line `Update: <its id>` under its name; a description you write then replaces its whole text, so write all of it, or none to keep it. Keep the words Summary:, Secrets: and Update: as they are.";

/// (WB-12) How the chat is told to make an entity the GM can review: added ONLY on creation turns, after the creation brief (about 250 tokens).
pub const DRAFT_TEXT: &str = "\n\nMAKING ENTITIES. When the GM wants something NEW made for this world (a character, a place, a faction, a creature, an item), write what you have made as a ```nd-draft block holding ONE JSON object, or a list of at most 8 objects, and the server stages each as a draft the GM reviews (nothing is published). Fields (all optional except name): {\"kind\": one of the KINDS in the brief, \"name\", \"subtype\", \"summary\": one sentence (at most 500 characters), \"body\": the description in the world's voice, laid out as BODY LAYOUT below, without markers or citation chips, \"tags\": [\"…\"], \"aliases\": [\"…\"], \"folder\", \"relations\": [{\"to\": \"name in the world or this block\", \"type\": \"ally\"}], \"fields\": {\"Field label\": \"text\"} (only the TEMPLATE FIELDS of the brief), \"secrets\": \"what only the GM may know\"}. To change an entity that exists, add \"update\": its id and give only the fields to change. Never reuse a name from the brief's list of names in use. Write the block, then say in one or two lines what you made; do not repeat the text outside the block. Every draft is hidden from the players until the GM turns it on.";

fn evidence_texts(db: &Connection, wid: i64, pid: i64, input: &Value) -> Vec<String> {
    let q = input.get("evidence_query").and_then(Value::as_str).unwrap_or("").trim();
    if q.is_empty() {
        return vec![];
    }
    let ev = super::evidence(db, wid, pid, &clean(q, 300), 8);
    ev["matches"].as_array().map(|m| m.iter().filter_map(|x| x["excerpt"].as_str()).map(|s| clean(s, 4000)).collect()).unwrap_or_default()
}

/// Run one work tool. The result is the observation the model sees (compact JSON) and what the page shows.
pub fn run(cfg: &Config, db: &Connection, wid: i64, pid: i64, name: &str, input: &Value, source: &str, job_id: i64) -> Value {
    match name {
        "create_file" => match files::create_file(cfg, db, wid, pid, input, source, job_id) {
            Ok(f) => json!({"ok": true, "file": f, "note": "Saved in Reports. The GM downloads it there."}),
            Err(e) => json!({"ok": false, "detail": e}),
        },
        "run_script" => {
            let code = input.get("code").or_else(|| input.get("script")).and_then(Value::as_str).unwrap_or("");
            let ev = evidence_texts(db, wid, pid, input);
            let data = input.get("data").cloned().unwrap_or(Value::Null);
            script::run(code, &data, &ev, input.get("seed").and_then(Value::as_u64)).to_json()
        }
        "roll_dice" => script::roll_dice(input),
        "read_file" => files::read(db, wid, pid, input),
        "list_artifacts" => files::list_all(db, wid, pid),
        _ => json!({"ok": false, "detail": "Unknown tool"}),
    }
}

/// A short line for the step log.
pub fn summarize(name: &str, r: &Value) -> String {
    if r["ok"] != json!(true) {
        return format!("Refused: {}", clean(r["detail"].as_str().or_else(|| r["error"].as_str()).unwrap_or("failed"), 160));
    }
    match name {
        "create_file" => format!("Created {} ({} bytes)", r["file"]["name"].as_str().unwrap_or(""), r["file"]["size"]),
        "run_script" => format!("Script ran in {} ms: {}", r["ms"], clean(r["output"].as_str().unwrap_or(""), 100).replace('\n', " | ")),
        "roll_dice" => format!("Rolled {}: {}", r["notation"].as_str().unwrap_or(""), r["totals"]),
        "read_file" => format!("Read {} ({} characters)", r["file"]["name"].as_str().or_else(|| r["file"]["title"].as_str()).unwrap_or("a file"), r["total_chars"]),
        _ => clean(&r.to_string(), 120),
    }
}

// ── chat directives ─────────────────────────────────────────────────────────────────────────────────────────────────

/// The result of running an answer's fenced blocks.
#[allow(dead_code)]
pub struct Applied {
    pub text: String,
    pub files: Vec<Value>,
    pub scripts: usize,
    /// what each script printed, with its code, for the model's follow-up request
    pub outputs: Vec<String>,
}

fn spec_from_block(info: &str, body: &str) -> Value {
    let mut it = info.split_whitespace();
    it.next(); // nd-file
    let format = it.next().unwrap_or("").to_lowercase();
    let rest: Vec<&str> = it.collect();
    // `+source` (anywhere after the format) adds the file to the project's sources; a model that leaves it out loses nothing
    let flag = rest.iter().any(|w| w.eq_ignore_ascii_case("+source"));
    let name: String = rest.into_iter().filter(|w| !w.eq_ignore_ascii_case("+source")).collect::<Vec<_>>().join(" ");
    let mut spec = json!({"format": format, "name": name});
    if flag { spec["add_to_project"] = json!(true); }
    if let Ok(Value::Object(o)) = serde_json::from_str::<Value>(body.trim()) {
        if format == "zip" || format.is_empty() || o.contains_key("content") && o.contains_key("format") {
            for (k, v) in o { if k != "add_to_project" || !flag { spec[k] = v; } }
            return spec;
        }
    }
    spec["content"] = json!(body);
    if matches!(format.as_str(), "json") { spec["content"] = json!(body.trim()); }
    spec
}

/// Run the `nd-file` and `nd-script` fenced blocks of a finished answer. A file block becomes `[[file:ID|name|format|size]]`; a script block stays and gets an
/// `nd-output` block after it. A block that was never closed (the answer was cut off) is left as written. At most 6 files and 6 scripts per answer.
/// `add_default`: the GM ticked "Add new files to the project's sources", so every file of this answer is added unless the block already decides.
/// ```` ```nd-stats ```` body: one JSON object `{"entity_id": 12, "tier": "2", "instruction": "…"}`. The run
/// is detached — a chat answer must not sit waiting on the GPU — and the block becomes a chip that opens it.
fn start_stats(cfg: &Config, db: &Connection, wid: i64, body: &str) -> Result<(i64, i64, String), String> {
    let spec = crate::ai_stats::run::parse_object(body).ok_or("the block needs one JSON object")?;
    let id = spec.get("entity_id").and_then(Value::as_i64).filter(|n| *n > 0).ok_or("no entity_id")?;
    let name: String = db.query_row("SELECT name FROM entities WHERE id=?1 AND world_id=?2", rusqlite::params![id, wid], |r| r.get(0)).map_err(|_| format!("entity {id} is not in this world"))?;
    let rid = crate::ai_stats::run::start(cfg, db, wid, 0, id, &spec, "").map_err(|(_, m)| m)?;
    Ok((rid, id, clean(&name, 80).replace(['|', ']'], " ")))
}

pub fn apply_directives(cfg: &Config, db: &Connection, wid: i64, pid: i64, text: &str, source: &str, job_id: i64, add_default: bool) -> Applied {
    if !text.contains("```nd-") {
        return Applied { text: text.to_string(), files: vec![], scripts: 0, outputs: vec![] };
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut out, mut made, mut scripts) = (Vec::<String>::new(), Vec::<Value>::new(), 0usize);
    let mut outputs: Vec<String> = Vec::new();
    let (mut draft_blocks, mut drafted) = (0usize, 0usize);
    let (mut note_blocks, mut noted) = (0usize, 0usize);
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        let t = l.trim_start();
        let is_file = t.starts_with("```nd-file");
        let is_script = t.starts_with("```nd-script");
        let is_stats = t.starts_with("```nd-stats");
        let is_draft = t.starts_with("```nd-draft");
        // (notes.rs) only a chat turn whose message asked for a note stages one
        let is_note = t.starts_with("```nd-note") && source == "chat" && super::turn_note(db, job_id).is_some();
        if !(is_file || is_script || is_stats || is_draft || is_note) {
            out.push(l.to_string());
            i += 1;
            continue;
        }
        let Some(end) = super::blocks::block_end(&lines, i) else {
            out.extend(lines[i..].iter().map(|s| s.to_string()));
            break;
        };
        let info = t.trim_start_matches('`').trim();
        let body = lines[i + 1..end].join("\n");
        if is_draft {
            // (WB-12) entities become drafts of this project, one chip each; the chat never applies them
            if draft_blocks >= super::drafts::MAX_DRAFT_BLOCKS {
                out.push("[draft not staged: at most 3 draft blocks per answer]".into());
            } else {
                let lines = super::drafts::stage_block(db, wid, pid, job_id, draft_blocks, &body, super::drafts::MAX_CHAT_DRAFTS.saturating_sub(drafted));
                drafted += lines.iter().filter(|l| l.starts_with("[[draft:")).count();
                out.push(lines.join("\n"));
            }
            draft_blocks += 1;
        } else if is_note {
            // (notes.rs) one draft and one chip per note; an auto-applying project writes the hidden ones at once
            let turn = super::turn_note(db, job_id).unwrap_or_default();
            if note_blocks >= super::notes::MAX_BLOCKS {
                out.push("[note not added: at most 3 note blocks per answer]".into());
            } else {
                let lines = super::notes::stage_block(db, wid, pid, job_id, note_blocks, &body, super::notes::MAX_NOTES.saturating_sub(noted), &turn);
                noted += lines.iter().filter(|l| l.starts_with("[[draft:")).count();
                out.push(lines.join("\n"));
            }
            note_blocks += 1;
        } else if is_stats {
            // a request, not a file: the draft is written in the background and the answer keeps a chip to it
            match start_stats(cfg, db, wid, &body) {
                Ok((rid, eid, name)) => out.push(format!("[[stats:{rid}|{name}|{eid}]]")),
                Err(e) => out.push(format!("[stats not started: {e}]")),
            }
        } else if is_file {
            if made.len() >= 6 {
                out.push("[file skipped: at most 6 files per answer]".into());
            } else {
                let mut spec = spec_from_block(info, &body);
                if add_default && spec.get("add_to_project").is_none() { spec["add_to_project"] = json!(true); }
                match files::create_file(cfg, db, wid, pid, &spec, source, job_id) {
                    Ok(f) => {
                        out.push(format!("[[file:{}|{}|{}|{}{}]]", f["id"], f["name"].as_str().unwrap_or("").replace(['|', ']'], " "), f["format"].as_str().unwrap_or(""), f["size"], if f["in_project"] == json!(true) { "|1" } else { "" }));
                        if let Some(why) = f["source_error"].as_str() { out.push(format!("[not added to the project's sources: {why}]")); }
                        made.push(f);
                    }
                    Err(e) => out.push(format!("[file not made: {e}]")),
                }
            }
        } else {
            out.extend(lines[i..=end].iter().map(|s| s.to_string()));
            if scripts < 6 {
                scripts += 1;
                let r = script::run(&body, &Value::Null, &[], None);
                let mut o = r.output.clone();
                if r.ok { if !r.value.is_null() { o.push_str(&format!("=> {}\n", r.value)); } } else { o.push_str(&format!("Error: {}\n", r.error)); }
                if o.trim().is_empty() { o = "(no output)\n".into(); }
                outputs.push(format!("Script {scripts}:\n{}\nOutput:\n{}", clean(&body, 1500), clean(&o, 4000)));
                out.push("```nd-output".into());
                out.push(o.trim_end().to_string());
                out.push("```".into());
            }
        }
        i = end + 1;
    }
    Applied { text: out.join("\n"), files: made, scripts, outputs }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_block_spec() {
        let s = spec_from_block("nd-file pdf Goblin camp", "# Hi");
        assert_eq!((s["format"].as_str(), s["name"].as_str(), s["content"].as_str()), (Some("pdf"), Some("Goblin camp"), Some("# Hi")));
        let z = spec_from_block("nd-file zip Bundle", "{\"include\":[1],\"entries\":[]}");
        assert_eq!(z["include"], json!([1]));
    }

    fn rig() -> (tempfile::TempDir, Config, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config { listen: String::new(), static_dir: dir.path().into(), accel_root: dir.path().into(), accel_token: String::new(), trust_proxy: false, templates_dir: dir.path().into(),
            rust_routes: vec![], db_path: dir.path().join("t.db"), secret_key: None };
        let db = Connection::open(&cfg.db_path).unwrap();
        db.execute_batch("CREATE TABLE ai_project_artifacts (id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER, project_id INTEGER, kind TEXT, title TEXT, body TEXT, citations_json TEXT, status TEXT, created_at INTEGER, updated_at INTEGER);").unwrap();
        (dir, cfg, db)
    }

    #[test]
    fn a_chat_svg_block_draws_the_chart_and_the_prompt_teaches_tables_and_charts() {
        let (_d, cfg, db) = rig();
        let a = apply_directives(&cfg, &db, 1, 11, "Here:\n```nd-file svg Camps\n{\"type\":\"pie\",\"labels\":[\"a\",\"b\"],\"series\":[{\"values\":[1,2]}]}\n```", "chat", 0, false);
        assert_eq!(a.files.len(), 1, "{}", a.text);
        assert!(a.text.contains("[[file:1|Camps.svg|svg|"), "{}", a.text);
        let b = apply_directives(&cfg, &db, 1, 11, "```nd-file svg Bad\n{\"type\":\"bar\",\"series\":[]}\n```", "chat", 0, false);
        assert!(b.text.starts_with("[file not made: The chart has no series"), "{}", b.text);
        for needle in ["```chart", "Markdown table", "never invent", "nd-file svg", "to_json"] { assert!(CHAT_TEXT.contains(needle), "{needle}"); }
        assert!(AGENT_TEXT.contains("svg"));
        // the script recipe the prompt teaches really prints a spec the chart renderer accepts
        let r = script::run("print(to_json(#{\"type\": \"bar\", labels: [\"a\", \"b\"], series: [#{name: \"n\", values: [1, 2 * 3]}]}));", &Value::Null, &[], None);
        assert!(r.ok, "{}", r.error);
        assert!(super::super::chart::render_svg(&super::super::chart::parse_spec(&r.output).unwrap()).is_ok(), "{}", r.output);
    }

    #[test]
    fn the_chat_blocks_become_files_and_script_output() {
        let (_d, cfg, db) = rig();
        let text = "Here you go.\n\n```nd-file pdf Goblin camp\n# Camp\n\nTen goblins.\n```\n\nAnd the maths:\n```nd-script\nlet a = 6 * 7;\nprint(a);\na + 1\n```\nDone.\n```nd-file csv loot\nitem,gp\nsword,15\n```\n```nd-file md cut off\nnever closed";
        let a = apply_directives(&cfg, &db, 1, 11, text, "chat", 0, false);
        assert_eq!(a.files.len(), 2, "{}", a.text);
        assert!(a.text.contains("[[file:1|Goblin camp.pdf|pdf|") && a.text.contains("[[file:2|loot.csv|csv|"), "{}", a.text);
        assert!(a.text.contains("```nd-output\n42\n=> 43\n```"), "{}", a.text);
        assert!(a.text.contains("```nd-file md cut off\nnever closed"), "an unclosed block stays as written");
        assert_eq!(a.scripts, 1);
        let n: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_artifacts WHERE kind='file'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        // a bad block says why instead of failing the answer
        let b = apply_directives(&cfg, &db, 1, 11, "```nd-file exe x\nhi\n```", "chat", 0, false);
        assert!(b.files.is_empty() && b.text.starts_with("[file not made: Unknown format"), "{}", b.text);
        // text without directives is returned untouched
        assert_eq!(apply_directives(&cfg, &db, 1, 11, "plain", "chat", 0, false).text, "plain");
    }
}
