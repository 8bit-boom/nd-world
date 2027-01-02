//! A Workbench chat turn that runs on the server, whether or not the page stays open.
//!
//! The page used to run a whole turn itself (find the passages, the Deep read, the thinking passes, the answer) and save the chat at the very end, so closing
//! the tab, locking the phone or a dropped connection lost the answer. Now the page only submits the question (`POST .../turns`): the server saves the question
//! into the chat at once, runs the whole turn detached from the connection, writes the partly written answer into the saved chat as it goes, and saves the
//! finished answer (or the error) there. The page follows it by polling `GET .../turns/{id}?from=N` (only the text after offset N comes back) and can close,
//! reload or lose the network at any time: opening the chat again shows the finished answer, or follows the one still being written.
//!
//! * one running turn per chat (a second `POST` is refused with 409); a `client_key` makes a repeated `POST` (a retry after a dropped connection) harmless;
//! * `POST .../turns/{id}/cancel` stops the turn: the task is dropped, which closes the connection to Studio, and what was written so far is kept;
//! * a server restart marks the running turns interrupted (`sweep`), in the table and in the saved chat;
//! * the model calls are the ones `POST /api/ai/stream` makes (`ai::turn_stream`): the same continuation, chunking, idle timeout and effort handling.
use axum::body::Body;
use axum::http::{Response, StatusCode, Uri};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::task::AbortHandle;

use super::{clean, detail, evidence_page, now_secs, project_exists, reply};
use crate::config::Config;

const ROW_EVERY: Duration = Duration::from_millis(400);
const CHAT_EVERY: Duration = Duration::from_secs(3);
const HISTORY: usize = 14;
/// What a saved chat may weigh (the model's history is trimmed separately, so this is only about storage). Over it, old messages are compacted first.
pub(super) const CHAT_MAX: usize = 4_000_000;
/// A chat heavier than this has its old messages compacted when the next question starts (the newest ones stay whole)
const CHAT_SOFT: usize = CHAT_MAX / 100 * 65;
const KEEP_RECENT: usize = 8;
/// How much of a passage's text a saved answer keeps (the full passage is one click away in the world)
pub(super) const EXCERPT_KEEP: usize = 400;
/// at most this many follow-up requests per turn (scripts of the answer, then of the first follow-up)
const FOLLOWUPS: usize = 2;
const FOLLOWUP: &str = "The server ran your nd-script blocks. Their output is below. Continue your answer using these results: state the numbers or tables the GM needs, do not repeat what you already wrote, and write another nd-script only if one more calculation is really needed.";
const THINKING: &str = "\n\nYou are in the THINKING phase: do not answer yet. Write your working notes for yourself, in short numbered points: (1) what exactly the question needs; (2) the relevant facts the evidence gives, with their [labels]; (3) what the evidence does NOT cover (unknowns, gaps); (4) contradictions, traps or things that must stay GM-only; (5) a plan for the answer (its parts, in order). Be specific. Do not write the answer itself.";
const REVIEW: &str = "Review the working notes above against the evidence once more: correct anything the evidence does not support, add facts or risks you missed, and tighten the plan. Reply with the corrected working notes only.";
const EXTRACT: &str = "You are extracting facts for a game master from the passages below. List ONLY facts that help answer the question, as short bullet lines, each ending with the label of the passage it came from, like [S7]. Leave out everything irrelevant. Do not answer the question. If nothing helps, reply exactly: NONE.";

/// Make the table (also done at start-up, with the other Workbench tables)
pub(crate) fn ensure_table(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_chat_turns (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            chat_id INTEGER NOT NULL DEFAULT 0,
            client_key TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'running',
            phase TEXT NOT NULL DEFAULT '',
            note TEXT NOT NULL DEFAULT '',
            text TEXT NOT NULL DEFAULT '',
            notes TEXT NOT NULL DEFAULT '',
            citations_json TEXT NOT NULL DEFAULT '[]',
            think TEXT NOT NULL DEFAULT '',
            error TEXT NOT NULL DEFAULT '',
            ms INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_chat_turns_chat ON ai_chat_turns(chat_id, status);
        CREATE UNIQUE INDEX IF NOT EXISTS ux_ai_chat_turns_key ON ai_chat_turns(project_id, client_key) WHERE client_key <> '';",
    )
    .is_ok_and(|_| {
        // what the answer was sampled with ({"line": "t1.0 p1.0 k0", "opts": {...}}); older tables get the column once
        let has: i64 = db.query_row("SELECT COUNT(*) FROM pragma_table_info('ai_chat_turns') WHERE name='sampling_json'", [], |r| r.get(0)).unwrap_or(1);
        has > 0 || db.execute_batch("ALTER TABLE ai_chat_turns ADD COLUMN sampling_json TEXT NOT NULL DEFAULT ''").is_ok()
    })
    // what a continuation needs: the request options (req_json), the turn it continues (parent_id), the question the turn is waiting on (ask_id), and what kind of turn it is
    && [("req_json", "TEXT NOT NULL DEFAULT ''"), ("parent_id", "INTEGER NOT NULL DEFAULT 0"), ("ask_id", "INTEGER NOT NULL DEFAULT 0"), ("kind", "TEXT NOT NULL DEFAULT 'answer'"), ("variants_json", "TEXT NOT NULL DEFAULT ''"), ("diag_json", "TEXT NOT NULL DEFAULT ''"), ("tier_note", "TEXT NOT NULL DEFAULT ''"), ("speed_note", "TEXT NOT NULL DEFAULT ''"), ("primary_json", "TEXT NOT NULL DEFAULT ''"), ("style_note", "TEXT NOT NULL DEFAULT ''"), ("web_json", "TEXT NOT NULL DEFAULT ''"), ("lang_json", "TEXT NOT NULL DEFAULT ''"), ("pictures_json", "TEXT NOT NULL DEFAULT ''")].iter().all(|(name, ty)| {
        let has: i64 = db.query_row("SELECT COUNT(*) FROM pragma_table_info('ai_chat_turns') WHERE name=?1", [name], |r| r.get(0)).unwrap_or(1);
        has > 0 || db.execute_batch(&format!("ALTER TABLE ai_chat_turns ADD COLUMN {name} {ty}")).is_ok()
    })
    && super::ask::ensure_table(db)
}

/// the running turns' tasks, by (database file, turn id): turn ids count from 1 in every database
fn registry() -> &'static Mutex<HashMap<(String, i64), AbortHandle>> {
    static R: OnceLock<Mutex<HashMap<(String, i64), AbortHandle>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key_of(db: &Connection, tid: i64) -> (String, i64) {
    (db.path().unwrap_or("").to_string(), tid)
}

fn alive(db: &Connection, tid: i64) -> bool {
    registry().lock().map(|r| r.get(&key_of(db, tid)).is_some_and(|h| !h.is_finished())).unwrap_or(false)
}

/// What one turn is asked to do (the page's choices; the question and the history come from the saved chat). Saved with the turn (`req_json`), so a question the
/// model asks can be answered later and the chat goes on with the same options.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Req {
    /// the chat up to and including the question (the answer being written is not in it)
    #[serde(skip)]
    messages: Vec<Value>,
    #[serde(skip)]
    question: String,
    level: String,
    tier: String,
    native: bool,
    extra_passes: bool,
    /// the output cap in `sampling` comes from a length target, not from the user: the thought gets room on top of it
    #[serde(default)]
    length_cap: bool,
    preserve: bool,
    deep: bool,
    /// the composer's "Web" switch: search the allowed sites and read pages (docs/WORKBENCH_WEB.md)
    web: bool,
    /// the GM's interface language, for which Wikipedia is searched
    web_lang: String,
    window: i64,
    template: String,
    /// files made by `nd-file` blocks of this turn also become project sources (the "Add new files to the project's sources" box)
    add_files: bool,
    /// a finished answer that ran `nd-script` blocks gets a follow-up pass with their output (default on)
    script_followup: bool,
    /// the sampling the user set (the project's over which this request's one-off): sent with every model request of the turn
    sampling: Map<String, Value>,
    /// the values that will really be used, as the meta line shows them ("t1.0 p1.0 k0")
    sampling_line: String,
    /// the project's question setting (`never`, `when_needed`, `creation`), the ask rounds this task may still use, and whether the GM ticked "Ask me first"
    ask_mode: String,
    asks_left: i64,
    ask_first: bool,
    /// (WB-28) the answer is entity text to paste: one `nd-text` block per field, clean prose, notes apart
    paste_ready: bool,
    /// (WB-41) how the description is laid out (`structured`, `plain`, `short`) and the kind whose layout it gets ("" = read it from the request)
    paste_format: String,
    paste_kind: String,
    /// (WB-42) how much the AI may add beyond the world's text (`lore`, `gaps`, `inventive`, `wild`) and how long the entity text should be (0 = no target)
    creativity: String,
    /// small-model mode: "on", "off" or "auto" (light.rs)
    light: String,
    length_words: i64,
    /// (WB-12) a creation turn: the creation brief and the `nd-draft` instructions are added, and the chat may stage drafts
    create: bool,
    /// the kind the GM picked for a creation turn ("" = read it from the request)
    create_kind: String,
    /// (WB-35) this turn first says what it understood and ends with a "Looks right" card (the answer to questions about something to create)
    confirm: bool,
    /// (SM-13) a draft only because the project asks before creating: the request itself asked for nothing new, so "do not invent canon" stays
    mode_only: bool,
    /// the model may offer `::: variant` sections in one answer
    inline_variants: bool,
    /// how many complete answers to write, one after another (D4); 1 means the ordinary single answer
    variants: usize,
    /// an optional nudge per extra variant ("make the second one sneakier"), at most 60 characters each
    variant_hints: Vec<String>,
    /// the temperature the first variant starts from (the effective one, or 0.7), so the later ones rise from it
    variant_base: f64,
    /// a "regenerate this one" turn: which variant of which turn it replaces (0 = an ordinary turn)
    regen_of: i64,
    regen_slot: usize,
    regen_label: String,
    /// this answer is an image prompt, written with this guide (image_guides.rs)
    image: Option<super::image_guides::Pick>,
    /// the entities tagged as primary sources of the chat (primary.rs)
    primary: Vec<i64>,
    /// the entries the message names (focus.rs), and the ones the GM said not to read
    mentioned: Vec<i64>,
    not_these: Vec<i64>,
    /// "Look at pictures" for this message; "" = the project's setting
    look: String,
    /// the language of this answer (language.rs): kept by everything that continues it
    out_lang: Option<super::language::OutLang>,
    /// (notes.rs) the message asks for notes on entries; whether it asks that players see them; who asked
    #[serde(default)]
    note: bool,
    #[serde(default)]
    note_shown: bool,
    #[serde(default)]
    author: i64,
}

impl Req {
    /// The options a "continue" of this answer keeps, under the names the request uses
    fn choices(&self) -> Map<String, Value> {
        let v = json!({"think": self.level, "preserve": self.preserve, "deep": self.deep, "extra_passes": self.extra_passes,
            "creativity": self.creativity, "paste_format": self.paste_format, "length_words": self.length_words, "light": self.light});
        v.as_object().cloned().unwrap_or_default()
    }

    /// The options this answer is written with, as the chat shows them under the question
    fn used(&self, prefs: usize) -> Value {
        let mut v = json!({"think": self.level, "ask_mode": self.ask_mode, "deep": self.deep, "web": self.web, "ask_first": self.ask_first, "remembered": prefs});
        if self.create || self.paste_ready {
            v["creativity"] = json!(self.creativity);
            v["format"] = json!(self.paste_format);
            v["words"] = json!(self.length_words);
        }
        v
    }
}

/// (SM-12) The one output format of a turn: only its text is added to the prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    Answer,
    /// `nd-text` blocks to paste into an entity
    EntityText,
    /// an `nd-draft` block
    Draft,
    /// "here is what I understood", before the draft
    Confirm,
    /// an `nd-note` block (notes.rs)
    Note,
}

/// The format of a new turn. The page's switches win (✨ Create over "Write as entity text" when both are on); what a switch leaves open is read from the
/// message, and when both readings say yes, "new / create / make" gives a draft and anything else entity text.
fn choose_output(paste_flag: Option<bool>, create_flag: Option<bool>, paste_guess: bool, create_guess: bool, text: &str) -> Output {
    match (paste_flag, create_flag) {
        (_, Some(true)) => Output::Draft,
        (Some(true), _) => Output::EntityText,
        _ => match (paste_flag.unwrap_or(paste_guess), create_flag.unwrap_or(create_guess)) {
            (true, true) if super::create_ctx::asks_for_something_new(text) => Output::Draft,
            (true, _) => Output::EntityText,
            (false, true) => Output::Draft,
            (false, false) => Output::Answer,
        },
    }
}

impl Req {
    fn output(&self) -> Output {
        if self.note { Output::Note } else if self.confirm { Output::Confirm } else if self.create { Output::Draft } else if self.paste_ready { Output::EntityText } else { Output::Answer }
    }
}

// (SM-13) Sentences of the page's opening text (`systemPrompt` in workbench-chat.js) that contradict what a turn then asks for. The server takes them out,
// so an older cached page is covered too. A test keeps them equal to the page's.
/// For every output but a plain answer
const PAGE_CANON: &str = "If the evidence does not cover something, say so plainly and do not invent canon. ";
/// For entity text and drafts, which forbid citation marks in what they write
const PAGE_CITE: &str = "Cite the passages you use as [S1], [S2] (their numbers). ";
/// For a model that thinks by itself
const PAGE_THINK: &str = "\n\nMethod: before you answer, work through the question step by step inside <think>...</think>: what the evidence says, whether each claim you are about to make is supported by it, what is unknown. Then give only the finished answer after the closing tag.";

/// The language line an older cached page adds to its opening text: the server owns that instruction
fn without_page_language(template: &str) -> String {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"\n*(?:Reply in the language the user writes in\.|Reply in [^\n]{1,60}? \(the user's interface language\) unless the user asks for another language; keep names, quotes and terms from the world as written\.)").expect("a fixed pattern"))
        .replace_all(template, "").into_owned()
}

/// (LM-09, SM-13) The page's opening text as the system message holds it (the same for the whole conversation), and what this turn needs of the sentences that
/// depend on the format or the model: those go into the last message.
fn page_text(req: &Req) -> (String, String) {
    let mut system = without_page_language(&super::compose::without_evidence(&req.template));
    let output = req.output();
    let mut rules = String::new();
    for (sentence, wanted) in [(PAGE_CITE, req.image.is_none() && (req.mode_only || matches!(output, Output::Answer | Output::Confirm))), (PAGE_CANON, req.image.is_none() && (req.mode_only || output == Output::Answer)), (PAGE_THINK, !req.native)] {
        if system.contains(sentence) {
            system = system.replacen(sentence, "", 1);
            if wanted {
                if rules.is_empty() || sentence == PAGE_THINK { rules.push_str("\n\n"); }
                rules.push_str(sentence.trim_start_matches('\n'));
            }
        }
    }
    (system, rules.trim_end().to_string())
}

/// The ask rounds a task has used: the asking answers since the last user message that is not itself an answer to a question
fn asks_used(msgs: &[Value]) -> i64 {
    let mut n = 0;
    for m in msgs.iter().rev() {
        match m.get("role").and_then(Value::as_str) {
            Some("user") if m.get("answers").is_none() && m.get("ask_id").is_none() => break,
            Some("assistant") if m.get("ask").is_some() && m.get("state").and_then(Value::as_str) != Some("superseded") && m.get("ask").and_then(|a| a.get("assumed")).and_then(Value::as_bool) != Some(true) && m.get("ask").and_then(|a| a.get("kind")).and_then(Value::as_str) != Some("confirm") => n += 1,
            _ => {}
        }
    }
    n
}

// ── small ports of the page's own helpers (workbench-budget.js, workbench-chat.js) ─────────────────────────────────

/// ~4 characters per token (about 2 for text that is mostly not Latin letters): `wbBudget.estimate`
fn estimate(t: &str) -> i64 {
    super::compact::estimate(t)
}

struct Plan {
    dynamic: bool,
    window: i64,
    evidence_tokens: i64,
    history_tokens: i64,
    per_source: i64,
}

/// `wbBudget.plan`
fn plan(window: i64, tier: &str) -> Plan {
    if window < 8192 {
        return Plan { dynamic: false, window: 0, evidence_tokens: 0, history_tokens: 0, per_source: 2 };
    }
    let share = match tier { "off" => 0.15, "medium" => 0.35, "high" => 0.45, _ => 0.25 };
    Plan { dynamic: true, window, evidence_tokens: ((window as f64 * share).round() as i64).min(60_000), history_tokens: (window as f64 * 0.25).round() as i64, per_source: if window >= 32768 { 3 } else { 2 } }
}

fn squeeze(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n { format!("{}…", s.chars().take(n - 1).collect::<String>()) } else { s }
}

/// `wbBudget.fitHistory`: the newest messages that fit the budget (at least two) and a digest of the rest. (LM-09) Its start moves rarely (compose.rs).
fn fit_history(msgs: &[Value], budget: i64) -> (Vec<Value>, String, usize) {
    let text = |m: &Value| m.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    let from = super::compose::history_start(&msgs.iter().map(|m| estimate(&text(m)) + 8).collect::<Vec<_>>(), budget, 60);
    let from = super::compose::from_a_question(msgs, from);
    let dropped = &msgs[..from];
    let mut digest = String::new();
    if !dropped.is_empty() {
        let mut lines: Vec<String> = dropped.iter().map(|m| {
            let user = m.get("role").and_then(Value::as_str) == Some("user");
            format!("{}{}", if user { "Q: " } else { "A: " }, squeeze(&text(m), if user { 240 } else { 320 }))
        }).collect();
        let cap = 300.max((budget as f64 * 0.2).round() as i64);
        while lines.len() > 1 && estimate(&lines.join("\n")) > cap {
            lines.remove(0);
        }
        digest = lines.join("\n");
    }
    (msgs[from..].to_vec(), digest, dropped.len())
}

/// where a cited source lives, for the chip's link (`urlFor`)
pub(crate) fn url_for(kind: &str, reference: &str) -> String {
    let id = !reference.is_empty() && reference.chars().all(|c| c.is_ascii_digit());
    match kind {
        "entity" if id => format!("/entity/{reference}"),
        "quest" if id => format!("/quests/{reference}"),
        "session" if id => format!("/sessions/{reference}"),
        "fact" => "/facts".into(),
        "rule" => "/rules".into(),
        "web" if reference.starts_with("http://") || reference.starts_with("https://") => reference.to_string(),
        _ => String::new(),
    }
}

fn cites_of(ev: &Value) -> Vec<Value> {
    ev.get("citations").and_then(Value::as_array).map(|a| a.iter().map(|c| {
        let g = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        json!({"id": g("id"), "title": g("title"), "kind": g("kind"), "ref": g("ref"), "excerpt": g("excerpt"), "url": url_for(&g("kind"), &g("ref"))})
    }).collect()).unwrap_or_default()
}

/// The citations of a saved message without the bulk: ids, titles and a short excerpt (the passages are recomputed from the world when needed)
pub(super) fn slim_cites(cites: &[Value], keep: usize) -> Vec<Value> {
    cites.iter().map(|c| {
        let mut c = c.clone();
        if let Some(e) = c.get("excerpt").and_then(Value::as_str).filter(|e| e.chars().count() > keep) {
            c["excerpt"] = json!(clean(e, keep));
        }
        c
    }).collect()
}

/// Compact a saved chat in place: every message but the newest `keep_recent` loses what can be recomputed or is only a record (working notes, the unchosen
/// takes of a chosen answer, sampling options, long passage excerpts). With `deep`, the text of those old messages is also clipped. Order and roles never change.
/// Returns the bytes saved.
pub(super) fn compact_chat(msgs: &mut [Value], keep_recent: usize, deep: bool) -> usize {
    let size = |m: &[Value]| nd_render::py_dumps_compact(&Value::Array(m.to_vec())).len();
    let before = size(msgs);
    let n = msgs.len().saturating_sub(keep_recent);
    for m in msgs.iter_mut().take(n) {
        let Some(o) = m.as_object_mut() else { continue };
        o.remove("notes");
        o.remove("sampling_opts");
        o.remove("ask_diag");
        if let Some(c) = o.get("citations").and_then(Value::as_array).cloned() {
            o.insert("citations".into(), json!(slim_cites(&c, 120)));
        }
        if o.get("chosen").and_then(Value::as_i64).is_some() { o.remove("variants"); }
        if deep {
            if let Some(t) = o.get("content").and_then(Value::as_str).filter(|t| t.chars().count() > 1500) {
                let clipped = format!("{}\n\n[…the rest of this old message was compacted]", t.chars().take(1500).collect::<String>());
                o.insert("content".into(), json!(clipped));
            }
            o.remove("variants");
        }
    }
    before.saturating_sub(size(msgs))
}

/// The entity a citation holds, when it is one
fn entity_id_of(c: &Value) -> Option<i64> {
    (c.get("kind").and_then(Value::as_str) == Some("entity")).then(|| c.get("ref").and_then(Value::as_str)?.parse().ok()).flatten()
}

/// The passages as the model reads them: `[S1] Iron Guild (organization, id 901):` (SM-14: the ids `nd-stats` and `update` ask for)
fn passages(db: &Connection, wid: i64, cites: &[Value]) -> String {
    cites.iter().map(|c| {
        let g = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("");
        let entity = entity_id_of(c).and_then(|id| db.query_row("SELECT name, kind FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten().map(|e| (id, e)));
        let head = match entity {
            Some((id, (name, kind))) => format!("{name} ({kind}, id {id})"),
            None => format!("{}{}", g("title"), if g("kind").is_empty() { String::new() } else { format!(" ({})", g("kind")) }),
        };
        let mark = if c.get("primary").and_then(Value::as_bool) == Some(true) { " - PRIMARY" } else if c.get("mentioned").and_then(Value::as_bool) == Some(true) { " - MENTIONED" } else { "" };
        format!("[{}] {head}{mark}:\n{}", g("id"), g("excerpt"))
    }).collect::<Vec<_>>().join("\n\n")
}

/// (SM-14, LM-13) How many tokens of passages one turn reads, and how many passages of one source. `shared` is the window's share (None: the window is small or
/// unknown, and the passages are counted instead). Small and Compact models have a cap. A large model reads its share, but no more than the measured prompt
/// speed covers in `EVIDENCE_SECONDS`, and at least `EVIDENCE_FLOOR`; the Deep read is the GM asking to wait.
fn evidence_budget_of(caps: &super::light::Caps, shared: Option<i64>, tier: &str, per_source: i64, prompt_speed: Option<f64>, deep: bool) -> (Option<i64>, i64) {
    match caps.evidence_cap {
        Some((low, high)) => {
            let cap = if matches!(tier, "medium" | "high") { high } else { low };
            (Some(shared.map_or(cap, |s| s.min(cap))), if caps.tier == super::light::Tier::Small { per_source.min(2) } else { per_source })
        }
        None => match (shared, prompt_speed.filter(|s| s.is_finite() && *s > 0.0)) {
            (Some(s), Some(speed)) if !deep => (Some(s.min(((speed * EVIDENCE_SECONDS) as i64).max(EVIDENCE_FLOOR))), per_source),
            _ => (shared, per_source),
        },
    }
}

const EVIDENCE_SECONDS: f64 = 20.0;
const EVIDENCE_FLOOR: i64 = 8_000;
/// The room for tagged entities when the window is unknown and no cap applies
const PRIMARY_ROOM: i64 = 24_000;

/// The tokens of world text a questions request may carry: the model's window less room for its reply and the request's own lines
fn question_room(window: i64, served: i64) -> i64 {
    let window = if window > 0 { window } else if served > 0 { served } else { 8_192 };
    (crate::long_io::input_budget(window, Some(4_000), false) - 1_200).clamp(500, PRIMARY_ROOM)
}

/// `{kind, url, name, text}` of what was attached to a question, as the chat keeps it
pub(super) fn kept_attachments(list: Option<&Value>) -> Vec<Value> {
    list.and_then(Value::as_array).map(|list| list.iter().take(6).filter_map(|a| {
        let (kind, url) = (a.get("kind")?.as_str()?, a.get("url")?.as_str()?);
        if !["image", "audio", "document"].contains(&kind) || !url.starts_with("/uploads/") {
            return None;
        }
        Some(json!({"kind": kind, "url": url, "name": clean(a.get("name").and_then(Value::as_str).unwrap_or(""), 120), "text": clean(a.get("text").and_then(Value::as_str).unwrap_or(""), 20000)}))
    }).collect()).unwrap_or_default()
}

/// The questions of this chat that were answered or skipped, with the answer text (for the no-repeat check)
fn earlier_asks(db: &Connection, cid: i64) -> Vec<(super::ask::Ask, Option<String>)> {
    let rows: Vec<(String, String, String)> = db.prepare("SELECT questions_json, answers_json, status FROM ai_asks WHERE chat_id=?1 AND status IN ('answered','skipped') ORDER BY id")
        .and_then(|mut st| st.query_map(params![cid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    rows.into_iter().filter_map(|(q, a, status)| {
        let ask = super::ask::Ask::from_value(&serde_json::from_str::<Value>(&q).ok()?)?;
        let text = if status == "skipped" { None } else { serde_json::from_str::<super::ask::Answers>(&a).ok().map(|ans| super::ask::answer_text(&ask, &ans)) };
        Some((ask, text))
    }).collect()
}

// ── the saved chat ──────────────────────────────────────────────────────────────────────────────────────────────────

fn chat_messages(db: &Connection, wid: i64, pid: i64, cid: i64) -> Option<Vec<Value>> {
    let raw: String = db.query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1 AND project_id=?2 AND world_id=?3", params![cid, pid, wid], |r| r.get(0)).optional().ok()??;
    Some(serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default())
}

/// (WB-29) A message that still shows a question card as `waiting` while its turn is not waiting any more (a restart, another tab, an older build) would be a
/// card that can never be answered. The saved chat is made to say what the turn row says; a turn row that is gone counts as cancelled. Returns whether
/// anything changed (the chat is saved then).
pub(super) fn reconcile_waiting(db: &Connection, cid: i64, msgs: &mut [Value]) -> bool {
    let mut changed = false;
    for m in msgs.iter_mut() {
        if m.get("state").and_then(Value::as_str) != Some("waiting") { continue; }
        let Some(tid) = m.get("turn").and_then(Value::as_i64) else { continue };
        let now: Option<String> = db.query_row("SELECT status FROM ai_chat_turns WHERE id=?1", params![tid], |r| r.get(0)).optional().ok().flatten();
        let status = now.unwrap_or_else(|| "cancelled".to_string());
        if status == "waiting" { continue; }
        m["state"] = json!(status);
        if let Some(ask) = m.get_mut("ask").and_then(Value::as_object_mut) {
            let ask_status = if ask.get("answers").is_some() { "answered" } else { status.as_str() };
            ask.insert("status".into(), json!(ask_status));
        }
        changed = true;
    }
    if changed { store_chat(db, cid, msgs); }
    changed
}

fn store_chat(db: &Connection, cid: i64, msgs: &[Value]) -> bool {
    let text = nd_render::py_dumps_compact(&Value::Array(msgs.to_vec()));
    db.execute("UPDATE ai_project_chats SET messages_json=?1, updated_at=?2 WHERE id=?3", params![text, now_secs(), cid]).map(|n| n > 0).unwrap_or(false)
}

/// Put `msg` (the answer of turn `tid`) into the saved chat: replacing the one already there, else added at the end; None removes it
fn put_message(db: &Connection, cid: i64, tid: i64, msg: Option<Value>) -> bool {
    let Some(raw) = db.query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1", params![cid], |r| r.get::<_, String>(0)).optional().ok().flatten() else { return false };
    let mut msgs = serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let at = msgs.iter().position(|m| m.get("turn").and_then(Value::as_i64) == Some(tid));
    match (at, msg) {
        (Some(i), Some(m)) => msgs[i] = m,
        (Some(i), None) => { msgs.remove(i); }
        (None, Some(m)) => msgs.push(m),
        (None, None) => {}
    }
    store_chat(db, cid, &msgs)
}

// ── progress ────────────────────────────────────────────────────────────────────────────────────────────────────────

struct Progress {
    /// older messages were condensed while this answer was written: the page reloads the chat
    compacted: bool,
    tid: i64,
    /// the project's chosen model profile ("" = automatic), carried on every streamed request
    profile: String,
    cid: i64,
    level: String,
    sampling_line: String,
    sampling: Map<String, Value>,
    started: Instant,
    text: String,
    notes: String,
    note: String,
    phase: String,
    cites: Vec<Value>,
    dirty: bool,
    cites_dirty: bool,
    last_row: Instant,
    last_chat: Option<Instant>,
    /// the questions this turn stops on (the turn then ends `waiting`): `{id, status, questions, reason}`
    ask: Option<Value>,
    /// a "rewrite this one" turn: its text goes back into another turn's tab, so nothing is written into the chat
    silent: bool,
    /// the answers written for one question (`{n, label, content, sampling, ms, state, source}`) and the slot being written now
    variants: Vec<Value>,
    variant_at: usize,
    variants_dirty: bool,
    /// (QC-1) why the questions of this answer were not, or only partly, a card: shown under the message ("Why no question card?")
    diag: Vec<String>,
    /// the model's tier and why (light.rs), shown with the answer's details
    tier_note: String,
    /// the image-prompt guide the answer is written with
    image: Option<super::image_guides::Pick>,
    /// which parts of the world style guide the answer was written with ("writing", "image", "writing,image")
    style: String,
    /// what became of the tagged entities
    primary: super::primary::Report,
    /// the pictures of the entries read, and what was made of each
    pictures: Vec<Value>,
    /// what was searched and read on the web for this answer (null: nothing)
    web: Value,
    /// the model's tier, and whether the output cap covers the answer alone: sent with every request of the turn
    tier: &'static str,
    answer_only: bool,
    /// the part of the system prompt that is rules
    rules: String,
    /// (SM-16) ✨ Create in two steps, and the entity of the take that is being rewritten
    two_step: bool,
    take_draft: Option<Map<String, Value>>,
    /// (LM-08) what the turn's model requests cost together, when the server said
    speed: Option<crate::speed::CallSpeed>,
    /// the answer's language, and the world's names (which are written in any language)
    lang: super::language::OutLang,
    names: Vec<String>,
    /// set while the first words of an answer are watched for a wrong script; one restart at most
    watch: bool,
    /// the answer came out in another language: `{got, want, code}`, for the "Rewrite" button
    drift: Value,
}

impl Progress {
    fn mark(&self, body: &mut Map<String, Value>) {
        if !self.profile.is_empty() {
            body.insert("profile".into(), json!(self.profile));
        }
        if !self.tier.is_empty() {
            body.insert("tier".into(), json!(self.tier));
        }
        if self.answer_only {
            body.insert("answer_only".into(), json!(true));
        }
        // (SM-23) this turn's system prompt: what is before `rules_len` is never condensed
        if !self.rules.is_empty() && body.get("system").and_then(Value::as_str).is_some_and(|s| s.starts_with(&self.rules)) {
            body.insert("rules_len".into(), json!(self.rules.len()));
        }
    }
    /// (SM-09) a request made again because of its thinking is said with the answer's details
    fn note_retry(&mut self, note: &str) {
        if note.starts_with(crate::ai::ONLY_THOUGHT) || note.starts_with("The thought was cut") {
            self.tier_note.push_str(&format!("; {note}"));
        }
    }
    fn add_speed(&mut self, s: &crate::speed::CallSpeed) {
        match &mut self.speed {
            Some(total) => total.add(s),
            None => self.speed = Some(s.clone()),
        }
    }
    fn speed_line(&self) -> String {
        self.speed.as_ref().map(|s| s.line()).unwrap_or_default()
    }

    fn message(&self, state: &str, error: &str) -> Value {
        let mut m = json!({"role": "assistant", "content": self.text, "citations": slim_cites(&self.cites, EXCERPT_KEEP), "think": self.level, "turn": self.tid, "state": state});
        if self.compacted {
            m["compacted"] = json!(true);
        }
        if let Some(a) = &self.ask {
            m["ask"] = a.clone();
            m["ask_id"] = a.get("id").cloned().unwrap_or(json!(0));
        }
        if !self.variants.is_empty() {
            m["variants"] = json!(self.variants);
            m["chosen"] = Value::Null;
        }
        if !self.diag.is_empty() {
            m["ask_diag"] = json!(self.diag);
        }
        if !self.tier_note.is_empty() {
            m["model_tier"] = json!(self.tier_note);
        }
        if let Some(pick) = &self.image {
            m["image_guide"] = json!(pick);
        }
        if !self.style.is_empty() {
            m["style_guide"] = json!(self.style);
        }
        if !self.primary.is_empty() {
            m["primary"] = json!(self.primary);
        }
        if !self.pictures.is_empty() {
            m["pictures"] = json!(self.pictures);
        }
        if !self.web.is_null() {
            m["web"] = self.web.clone();
        }
        if self.speed.is_some() {
            m["speed"] = json!(self.speed_line());
        }
        if self.lang.named() {
            m["out_lang"] = json!(self.lang);
        }
        if !self.drift.is_null() {
            m["drift"] = self.drift.clone();
        }
        if !self.notes.is_empty() {
            m["notes"] = json!(clean(&self.notes, 20000));
        }
        // what the answer was sampled with, shown in its meta line and kept for "ask again"
        if !self.sampling_line.is_empty() {
            m["sampling"] = json!(self.sampling_line);
        }
        if !self.sampling.is_empty() {
            m["sampling_opts"] = Value::Object(self.sampling.clone());
        }
        if state != "running" {
            m["ms"] = json!(self.started.elapsed().as_millis() as i64);
            crate::sources::describe(&mut m, &self.text, &self.cites);
        }
        if !error.is_empty() {
            m["error"] = json!(error);
        }
        m
    }

    /// Every source gets its stable id, world and visibility before it is kept or shown
    fn label_sources(&mut self, db: &Connection) {
        if let Ok(wid) = db.query_row("SELECT world_id FROM ai_chat_turns WHERE id=?1", params![self.tid], |r| r.get::<_, i64>(0)) {
            crate::sources::annotate(db, wid, &mut self.cites);
        }
    }

    /// The row (and now and then the saved chat) brought up to date; false when the turn is no longer running (cancelled, or its chat is gone)
    fn flush(&mut self, db: &Connection, force: bool) -> bool {
        if !force && (!self.dirty || self.last_row.elapsed() < ROW_EVERY) {
            return true;
        }
        if db.execute_batch("BEGIN IMMEDIATE").is_err() {
            return true;
        }
        let running = db.query_row("SELECT status FROM ai_chat_turns WHERE id=?1", params![self.tid], |r| r.get::<_, String>(0)).map(|s| s == "running").unwrap_or(false);
        let mut ok = running;
        if running {
            let _ = db.execute("UPDATE ai_chat_turns SET text=?1, notes=?2, note=?3, phase=?4, updated_at=?5 WHERE id=?6", params![self.text, self.notes, self.note, self.phase, now_secs(), self.tid]);
            if self.cites_dirty {
                self.label_sources(db);
                let _ = db.execute("UPDATE ai_chat_turns SET citations_json=?1 WHERE id=?2", params![nd_render::py_dumps_compact(&Value::Array(self.cites.clone())), self.tid]);
                self.cites_dirty = false;
            }
            if self.variants_dirty {
                let _ = db.execute("UPDATE ai_chat_turns SET variants_json=?1 WHERE id=?2", params![nd_render::py_dumps_compact(&Value::Array(self.variants.clone())), self.tid]);
                self.variants_dirty = false;
            }
            if !self.silent && (force || self.last_chat.map_or(true, |t| t.elapsed() >= CHAT_EVERY)) {
                ok = put_message(db, self.cid, self.tid, Some(self.message("running", "")));
                self.last_chat = Some(Instant::now());
            }
        }
        let _ = db.execute_batch(if ok { "COMMIT" } else { "ROLLBACK" });
        self.dirty = false;
        self.last_row = Instant::now();
        ok
    }

    /// The end of the turn: the row and the saved chat say how it ended. False when the turn had already been ended (cancelled)
    fn finish(&mut self, db: &Connection, status: &str, error: &str) -> bool {
        let state = if status == "done" { "done" } else { status };
        self.label_sources(db);
        let mut msg = self.message(state, error);
        if !error.is_empty() {
            let shown = format!("⚠ {error}");
            let content = if self.text.is_empty() { shown } else { format!("{}\n\n{shown}", self.text) };
            msg["content"] = json!(content);
        }
        let _ = db.execute_batch("BEGIN IMMEDIATE");
        let updated = db.execute(
            "UPDATE ai_chat_turns SET status=?1, text=?2, notes=?3, note='', phase=?4, citations_json=?5, error=?6, ms=?7, updated_at=?8, ask_id=?10, variants_json=?11, diag_json=?12, tier_note=?13, speed_note=?14, primary_json=?15, style_note=?16, web_json=?17, lang_json=?18, pictures_json=?19 WHERE id=?9 AND status='running'",
            params![status, self.text, self.notes, status, nd_render::py_dumps_compact(&Value::Array(self.cites.clone())), error, self.started.elapsed().as_millis() as i64, now_secs(), self.tid, self.ask.as_ref().and_then(|a| a.get("id")).and_then(Value::as_i64).unwrap_or(0), nd_render::py_dumps_compact(&Value::Array(self.variants.clone())), if self.diag.is_empty() { String::new() } else { json!(self.diag).to_string() }, self.tier_note, self.speed_line(), if self.primary.is_empty() { String::new() } else { json!(self.primary).to_string() }, self.style, if self.web.is_null() { String::new() } else { self.web.to_string() }, if self.lang.named() { json!({"out_lang": self.lang, "drift": self.drift}).to_string() } else { String::new() }, if self.pictures.is_empty() { String::new() } else { json!(self.pictures).to_string() }],
        ).unwrap_or(0);
        if updated > 0 && !self.silent {
            put_message(db, self.cid, self.tid, Some(msg));
        }
        let _ = db.execute_batch("COMMIT");
        updated > 0
    }
}

/// The turn's own connection, behind a lock so the task can be moved between threads (a bare `Connection` cannot be held across an await); never held across one
struct Db(Mutex<crate::writes::Pooled>);

impl Db {
    fn c(&self) -> std::sync::MutexGuard<'_, crate::writes::Pooled> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// ── the model ──────────────────────────────────────────────────────────────────────────────────────────────────────

fn body_for(messages: &[Value], system: &str, think: bool, effort: &str, preserve: bool, sampling: &Map<String, Value>) -> Map<String, Value> {
    let mut b = Map::new();
    b.insert("messages".into(), Value::Array(messages.to_vec()));
    b.insert("system".into(), json!(system));
    b.insert("model".into(), json!(""));
    b.insert("surface".into(), json!("chat"));
    b.insert("think".into(), json!(think));
    b.insert("effort".into(), json!(effort));
    b.insert("preserve_thinking".into(), json!(preserve));
    // the user's Sampling (project setting, or this request's one-off) is explicit: it beats Settings' and the model profile's values
    if !sampling.is_empty() {
        b.insert("options".into(), Value::Object(sampling.clone()));
    }
    b
}

enum Ev {
    Token(String),
    Note(String),
    Error(String),
    Speed(crate::speed::CallSpeed),
    /// the answer stopped at the length limit
    Cut,
    Other,
}

fn parse_event(line: &str) -> Ev {
    let Some(rest) = line.trim_start().strip_prefix("data: ") else { return Ev::Other };
    let Ok(v) = serde_json::from_str::<Value>(rest.trim()) else { return Ev::Other };
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Ev::Error(e.to_string());
    }
    if let Some(n) = v.get("note").and_then(Value::as_str) {
        return Ev::Note(n.to_string());
    }
    if let Some(t) = v.get("token").and_then(Value::as_str) {
        return Ev::Token(t.to_string());
    }
    if let Some(s) = v.get("speed").and_then(|s| serde_json::from_value(s.clone()).ok()) {
        return Ev::Speed(s);
    }
    if v.get("cut").and_then(Value::as_bool) == Some(true) {
        return Ev::Cut;
    }
    Ev::Other
}

const NO_MODEL: &str = "The AI is not set up: choose a model in Settings first";

/// One model call read to the end (the thinking passes and the Deep read's extracts): its text. Errors inside the stream are left to the final answer, as the page did.
async fn collect(cfg: &Config, db: &Db, mut body: Map<String, Value>, p: &mut Progress) -> Result<String, String> {
    p.mark(&mut body);
    let (mut out, looped) = collect_once(cfg, db, &body, p).await?;
    // (SM-20) a pass that goes round in circles is made once more, warmer and with a presence penalty
    if looped {
        p.diag.push("A working pass started repeating itself, so it was asked again.".into());
        body.insert("loop_retry".into(), json!(true));
        let again = collect_once(cfg, db, &body, p).await?.0;
        if !again.trim().is_empty() {
            out = again;
        }
    }
    Ok(crate::ai::strip_leaked_reasoning_logged(&out, "the model", "a working pass"))
}

/// The text of one streamed pass, and whether it was cut for repeating itself (leaving the loop closes the stream)
async fn collect_once(cfg: &Config, db: &Db, body: &Map<String, Value>, p: &mut Progress) -> Result<(String, bool), String> {
    let mut body = body.clone();
    p.mark(&mut body);
    let mut rx = crate::ai::turn_stream(cfg, &db.c(), &body).ok_or_else(|| NO_MODEL.to_string())?;
    let (mut out, mut checked) = (String::new(), 0usize);
    while let Some(line) = rx.recv().await {
        match parse_event(&line) {
            Ev::Token(t) => out.push_str(&t),
            Ev::Speed(s) => p.add_speed(&s),
            Ev::Note(n) => p.note_retry(&n),
            _ => {}
        }
        if out.len() >= checked + 200 {
            checked = out.len();
            if let Some(keep) = super::light::repeating_tail(&out) {
                out.truncate(keep);
                return Ok((out, true));
            }
        }
    }
    match super::light::repeating_tail(&out) {
        Some(keep) => {
            out.truncate(keep);
            Ok((out, true))
        }
        None => Ok((out, false)),
    }
}

// ── the turn ───────────────────────────────────────────────────────────────────────────────────────────────────────

async fn run_turn(cfg: Config, wid: i64, pid: i64, tid: i64, cid: i64, req: Req) {
    let Some(conn) = crate::writes::open(&cfg) else { return };
    let db = Db(Mutex::new(conn));
    let mut p = Progress { compacted: false, tid, cid, profile: super::settings::project_profile(&db.c(), wid, pid), level: req.level.clone(), sampling_line: req.sampling_line.clone(), sampling: req.sampling.clone(), started: Instant::now(), text: String::new(), notes: String::new(), note: String::new(), phase: "sources".into(), cites: vec![], dirty: true, cites_dirty: false, web: Value::Null, last_row: Instant::now(), last_chat: None, ask: None, variants: vec![], variant_at: 1, variants_dirty: false, silent: req.regen_slot > 0, diag: vec![], tier_note: String::new(), image: None, style: String::new(), primary: Default::default(), pictures: vec![], tier: "", answer_only: req.length_cap, speed: None, rules: String::new(), two_step: false, take_draft: None, lang: req.out_lang.clone().unwrap_or_else(|| super::language::resolve("auto", None, &req.question, "en", &[])), names: vec![], watch: false, drift: Value::Null };
    p.names = super::language::known_names(&db.c(), wid);
    let result = turn_body(&cfg, &db, wid, pid, &req, &mut p).await;
    match result {
        // one tab was rewritten: it replaces its slot in the turn it came from, and this turn leaves no message
        Ok(()) if req.regen_slot > 0 => {
            apply_regen(&db.c(), wid, pid, &req, &p);
            p.finish(&db.c(), if p.text.trim().is_empty() { "error" } else { "done" }, if p.text.trim().is_empty() { "The model sent back an empty answer" } else { "" });
        }
        // the model stopped to ask the GM: the turn waits (it is not running, so a restart and the one-turn-per-chat rule leave it alone)
        Ok(()) if p.ask.as_ref().is_some_and(|a| a.get("assumed").and_then(Value::as_bool) != Some(true)) => {
            if !p.finish(&db.c(), "waiting", "") {
                // stopped meanwhile: nobody will answer these questions
                if let Some(id) = p.ask.as_ref().and_then(|a| a.get("id")).and_then(Value::as_i64) {
                    let _ = db.c().execute("UPDATE ai_asks SET status='cancelled' WHERE id=?1 AND status='waiting'", params![id]);
                }
            }
        }
        Ok(()) => {
            let (status, error) = if p.text.trim().is_empty() { ("error", "The model sent back an empty answer".to_string()) } else { ("done", String::new()) };
            if p.finish(&db.c(), status, &error) && status == "done" {
                // (Pass 4) a model known to be large checks the entry drafts of this answer against the world, once the answer is there
                let made: Vec<i64> = db.c().prepare("SELECT id FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND status='draft' AND kind='entity' AND operation_id LIKE ?3")
                    .and_then(|mut s| s.query_map(params![pid, wid, format!("chat-{tid}-%")], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
                super::lore::auto_check(&cfg, wid, pid, made, p.lang.tail());
            }
        }
        Err(e) if e == "gone" => {}
        Err(e) => { p.finish(&db.c(), "error", &e); }
    }
    let key = key_of(&db.c(), tid);
    if let Ok(mut r) = registry().lock() {
        r.remove(&key);
    }
}

/// The error of a stream stopped because it opened in the wrong script
const DRIFTED: &str = "drifted";

/// One streamed model request, its tokens appended to the turn's text as they arrive. Ok(the error text of the stream, empty when it finished); Err("gone") when
/// the turn was cancelled meanwhile, Err(NO_MODEL) with no model set up.
async fn stream_answer(cfg: &Config, db: &Db, mut body: Map<String, Value>, p: &mut Progress) -> Result<String, String> {
    p.mark(&mut body);
    let mut rx = crate::ai::turn_stream(cfg, &db.c(), &body).ok_or_else(|| NO_MODEL.to_string())?;
    let mut error = String::new();
    let mut cut = false;
    let start = p.text.len();
    let mut checked = start;
    loop {
        let line = match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(_) => { p.dirty = true; if !p.flush(&db.c(), false) { return Err("gone".into()); } continue; }
        };
        match parse_event(&line) {
            Ev::Token(t) => { p.text.push_str(&t); p.dirty = true; }
            Ev::Note(n) => { p.note_retry(&n); p.note = n; p.dirty = true; }
            Ev::Error(e) => error = e,
            Ev::Speed(s) => p.add_speed(&s),
            Ev::Cut => cut = true,
            Ev::Other => {}
        }
        // (Pass 1b) an answer that opens in another script is stopped early, before the slow model writes all of it
        if p.watch && p.text[start..].chars().count() >= super::language::WATCH_CHARS {
            p.watch = false;
            if super::language::wrong_script(&super::language::prose(&p.text[start..], &p.names), &p.lang) {
                p.text.truncate(start);
                return Err(DRIFTED.into());
            }
        }
        // a model stuck repeating itself (common with heavily quantised ones) is stopped: leaving the loop closes the stream
        if p.text.len() >= checked + 200 {
            checked = p.text.len();
            if super::light::stop_loop(&mut p.text, start) {
                p.diag.push("The model started repeating itself, so the answer was stopped there.".into());
                p.dirty = true;
                break;
            }
        }
        if !p.flush(&db.c(), false) { return Err("gone".into()); }
    }
    // a reasoning block the server failed to split off (a <think> span, or only its closing tag) is not part of the saved answer
    if start <= p.text.len() && p.text.is_char_boundary(start) && crate::ai::strip_leaked_reasoning(&p.text[start..]).1 {
        let cleaned = crate::ai::strip_leaked_reasoning_logged(&p.text[start..], "the model", "a chat answer");
        p.text.truncate(start);
        p.text.push_str(&cleaned);
        p.dirty = true;
    }
    // (SM-17) a block written slightly wrong, or left open, is put right before anything reads it
    if start <= p.text.len() && p.text.is_char_boundary(start) && p.text[start..].contains("```") {
        let tidied = super::blocks::tidy(&p.text[start..], cut || !error.is_empty());
        if tidied != p.text[start..] {
            p.text.truncate(start);
            p.text.push_str(&tidied);
            p.dirty = true;
        }
    }
    // (WB-28) paste-ready blocks never keep working marks, whatever the model wrote
    if start <= p.text.len() && p.text.is_char_boundary(start) && p.text[start..].contains("```nd-text") {
        let cleaned = super::paste::clean_answer(&p.text[start..]);
        p.text.truncate(start);
        p.text.push_str(&cleaned);
        p.dirty = true;
    }
    Ok(error)
}

/// (WB-46) The auto-summary layer. When the history would not fit its share of the window, the oldest part is summarised (a model call through the answer
/// ladder; a plain digest if that fails), the chat is saved with the summary in place of those messages, and the turn goes on with the shorter history.
/// Ok(None): nothing to do.
async fn auto_compact(db: &Db, wid: i64, pid: i64, req: &Req, p: &mut Progress) -> Result<Option<Vec<Value>>, String> {
    use super::compact as c;
    if req.regen_slot > 0 || p.cid == 0 { return Ok(None); }
    let (ccfg, staged, backend) = { let g = db.c(); (super::settings::project_compact(&g, wid, pid), c::staged_turns(&g, pid), super::settings::backend_for(&g, wid, pid)) };
    let (window, from) = c::window_of(req.window, c::served_window(backend.as_ref()));
    let budget = c::history_budget(window);
    let Some(idxs) = c::plan(&req.messages, budget, &ccfg, &staged, false) else { return Ok(None) };
    p.note = "Compacting earlier messages…".into();
    p.phase = "compacting".into();
    if !p.flush(&db.c(), true) { return Err("gone".into()); }
    let target = (budget * c::SUMMARY_SHARE_PCT / 100).clamp(300, 3000);
    let made = c::write_summary(backend, req.messages.clone(), idxs.clone(), window, budget).await;
    // stopped while the summary was being written: the chat stays as it was
    if !p.flush(&db.c(), true) { return Err("gone".into()); }
    let (text, fallback) = match made {
        Ok(t) => (t, false),
        Err(e) => {
            eprintln!("[workbench] auto-compaction: the summary could not be written ({}); the oldest messages were shortened instead", clean(&e, 200));
            (c::fallback_text(&req.messages, &idxs, target), true)
        }
    };
    let now = now_secs();
    let reason = c::why(&req.messages, &idxs, &ccfg, &staged, (window, from), false);
    let mut msgs = req.messages.clone();
    let id = c::apply(&mut msgs, &idxs, &text, fallback, now);
    c::explain(&mut msgs, &id, &reason);
    {
        let g = db.c();
        if let Some(mut stored) = chat_messages(&g, wid, pid, p.cid) {
            // the saved chat starts with the same messages and the GM has not starred one of them meanwhile: the same change is saved
            let same = idxs.iter().all(|&i| stored.get(i).zip(req.messages.get(i)).is_some_and(|(a, b)| a.get("role") == b.get("role") && c::text_of(a) == c::text_of(b) && !c::is_protected(a, &staged)));
            if !same { return Ok(None); }
            let id = c::apply(&mut stored, &idxs, &text, fallback, now);
            c::explain(&mut stored, &id, &reason);
            store_chat(&g, p.cid, &stored);
        }
    }
    p.note = format!("Compacted {} earlier messages.", idxs.len());
    Ok(Some(msgs))
}

/// Everything between the question and the finished answer (`ask()` of workbench-chat.js, moved here). Err("gone") when the turn was cancelled meanwhile.
async fn turn_body(cfg: &Config, db: &Db, wid: i64, pid: i64, req: &Req, p: &mut Progress) -> Result<(), String> {
    let sync = |p: &mut Progress, force: bool| -> Result<(), String> { if p.flush(&db.c(), force) { Ok(()) } else { Err("gone".into()) } };
    let pl = plan(req.window, &req.tier);
    // (WB-46) a history that would not fit its share of the window is summarised first (the oldest part, never starred or waiting messages)
    let compacted = auto_compact(db, wid, pid, req, p).await?;
    p.compacted = compacted.is_some();
    let owned: Req;
    let req = match compacted {
        Some(m) => { owned = Req { messages: m, ..req.clone() }; &owned }
        None => req,
    };
    p.note = if p.note.starts_with("Compacted") { format!("{} Looking through the sources…", p.note) } else { "Looking through the sources…".into() };
    sync(p, true)?;
    // the model's tier (light.rs): small and compact models get much shorter instructions and fewer passages
    let backend = super::settings::backend_for(&db.c(), wid, pid);
    let model = backend.as_ref().map(|b| b.model.clone()).unwrap_or_default();
    if let Some(b) = &backend {
        super::refresh_levels(b, &model).await; // Studio's quant and levels for this model (re-asked at most every 30 s)
    }
    let variant = super::model_facts(&model).and_then(|f| f.variant);
    let caps = super::light::caps(Some(&req.light), &crate::model_profile::detected(&model), variant.as_deref(), req.window, backend.as_ref().and_then(|b| crate::model_profile::active(&b.per_model, &model)));
    p.tier_note = format!("{} model: {}", caps.tier.name(), caps.reason);
    p.tier = caps.tier.name();
    // an image prompt: which guide writes it, and whether what is hidden from players stays out of what is read
    let guide = req.image.as_ref().and_then(|pick| super::image_guides::all(&db.c()).into_iter().find(|e| e.guide.id == pick.id)).map(|e| {
        let profile = backend.as_ref().and_then(|b| crate::model_profile::active(&b.per_model, &model));
        let short = super::image_guides::short_form(&req.light, caps.short_instructions, profile, &crate::model_profile::detected(&model), variant.as_deref());
        (e.guide, short)
    });
    p.image = req.image.clone();
    // (an answer that also holds an entry reads everything the entry needs; the rules then keep what is GM-only out of the picture prompt)
    let with_entry = matches!(req.output(), Output::Draft | Output::EntityText);
    // (notes.rs) for a note players will see, only what players may read goes to the model
    let open_only = req.note_shown || (req.image.is_some() && !with_entry && !super::image_guides::wants_secrets(&req.question));
    // a picture prompt never gets what players cannot see of a picture, unless the GM asks for secrets in this message
    let open_pictures = req.note_shown || (req.image.is_some() && !super::image_guides::wants_secrets(&req.question));
    // the pictures of those entries are described first, so that what is read, asked and written has the same words about them
    let served = match crate::long_io::known_window() { w if w > 0 => w, _ => backend.as_ref().map_or(0, |b| b.context_tokens) };
    let window_now = if req.window > 0 { req.window } else { served };
    let look_setting = if req.look.is_empty() { super::settings::look_pictures(&db.c(), wid, pid) } else { req.look.clone() };
    let mut pictures = super::entity_pictures::choose(&db.c(), wid, &req.primary, &req.mentioned, &look_setting, open_pictures);
    let mut blind_model = false;
    if pictures.iter().any(|x| matches!(x.state, "new" | "known")) {
        if let Some((b, m)) = own_model(cfg, db, &p.profile).await {
            let key = format!("turn:{}", p.tid);
            let limit = super::entity_pictures::limit_of(caps.tier, window_now);
            let mut say = |text: String| {
                p.note = text;
                p.phase = "looking".into();
                p.dirty = true;
                let _ = p.flush(&db.c(), true);
            };
            blind_model = super::entity_pictures::look(cfg, &b, &m, wid, &mut pictures, limit, &key, &mut say).await;
        }
        p.phase = "sources".into();
        sync(p, true)?;
        if pictures.iter().any(|x| x.state == "blind") {
            p.tier_note.push_str(&format!("; {}", super::entity_pictures::BLIND));
        }
    }
    p.pictures = super::entity_pictures::report(&pictures);
    // a large model with room is also shown the pictures with the request it writes from
    let shown = if !blind_model && super::entity_pictures::sends_pictures(caps.tier, window_now) { super::entity_pictures::to_send(&pictures, &look_setting) } else { vec![] };
    // the passages for this question (and the one before it: a follow-up like "and his brother?" has no names); what was attached counts too
    let users: Vec<&Value> = req.messages.iter().filter(|m| m.get("role").and_then(Value::as_str) == Some("user")).collect();
    let prev_user = users[users.len().saturating_sub(2)..].iter().map(|m| {
        let atts = m.get("attachments").and_then(Value::as_array).map(|a| a.iter().map(|x| format!("{} {}", x.get("name").and_then(Value::as_str).unwrap_or(""), x.get("text").and_then(Value::as_str).unwrap_or("").chars().take(240).collect::<String>())).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        format!("{} {}", m.get("content").and_then(Value::as_str).unwrap_or(""), atts)
    }).collect::<Vec<_>>().join(" ");
    // the tagged names go into the search too, so that the other passages are about them
    let tagged: String = super::primary::chips(&db.c(), wid, &req.primary).iter().filter_map(|c| c["name"].as_str().map(str::to_string)).collect::<Vec<_>>().join(" ");
    let query: String = if tagged.is_empty() { prev_user.chars().take(600).collect() } else { format!("{tagged} {prev_user}").chars().take(600).collect() };
    let (budget, per_source) = evidence_budget_of(&caps, pl.dynamic.then_some(pl.evidence_tokens), &req.tier, pl.per_source, crate::speed::current_prompt_speed(), req.deep);
    // the tagged entities come first and may take the whole share; the other passages get what is left of it
    let room = match (caps.evidence_cap, budget) { (Some(_), Some(b)) => b, _ if pl.dynamic => pl.evidence_tokens, _ => PRIMARY_ROOM };
    let want = super::focus::Want { tagged: &req.primary, mentioned: &req.mentioned, open_only, open_pictures };
    let (primary, report, primary_tokens) = super::focus::gather(&db.c(), wid, &want, room);
    let entries_read = primary.len();
    // what is read whole or in part is not found a second time by the search
    let read_ids: Vec<i64> = req.primary.iter().chain(&req.mentioned).copied().collect();
    p.primary = report.clone();
    let budget = budget.map(|t| (t - primary_tokens).max(t / 8));
    // the web pages get their own share of the window, taken from the passages'
    let policy = req.web.then(|| super::internet::policy(&db.c())).filter(|p| p.enabled);
    let web_tokens = policy.as_ref().map_or(0, |_| web_share(if pl.dynamic { pl.window } else { req.window }, req.deep));
    let budget = budget.map(|t| (t - web_tokens).max(t / 3));
    let page = budget.map(|t| (t.clamp(20, 200_000) as usize, per_source as usize));
    let limit = if pl.dynamic { 60 } else { match req.tier.as_str() { "medium" => 12, "high" => 16, "low" => 8, _ => 6 } };
    let ev = evidence_page(&db.c(), wid, pid, &query, limit, page, 0, entries_read, open_only, open_pictures, &read_ids);
    let mut cites = primary;
    cites.extend(cites_of(&ev));
    p.cites = cites.clone();
    p.cites_dirty = true;
    let n = cites.len();
    // "12 of 41" when a budget left matching sources unread
    let total = ev.get("total").and_then(Value::as_u64).map_or(n, |t| t as usize + entries_read);
    let of = if budget.is_some() && total > n { format!(" of {total}") } else { String::new() };
    let read = |n: usize| format!("Read {n}{of} passage{}", if n == 1 && of.is_empty() { "" } else { "s" });
    if !of.is_empty() {
        // kept with the answer's details, after the progress line is gone
        p.tier_note.push_str(&format!("; {}", read(n).replacen("Read", "read", 1)));
    }
    if !report.note().is_empty() {
        p.tier_note.push_str(&format!("; {}", report.note()));
    }
    p.note = if n > 0 { format!("{}. Writing…", read(n)) } else { "Nothing in the sources matched. Writing…".into() };
    p.phase = "reading".into();
    sync(p, true)?;
    // the newest turns that fit the history share of the window; older ones are condensed into a few lines instead of vanishing
    // (WB-46) the chat's summaries go into the system prompt, the rest is the history
    let summary_block = super::compact::system_block(&req.messages);
    let plain: Vec<Value> = req.messages.iter().filter(|m| !super::compact::is_summary(m)).cloned().collect();
    let (kept, digest, dropped) = if pl.dynamic { fit_history(&plain, (pl.history_tokens - estimate(&summary_block)).max(pl.history_tokens / 2)) } else {
        let from = super::compose::from_a_question(&plain, super::compose::history_start(&vec![1; plain.len()], i64::MAX, HISTORY));
        (plain[from..].to_vec(), String::new(), 0)
    };
    // a message that asked the GM questions is sent as its preface plus the plain list of what it asked (the model must know what it asked)
    let sent = |m: &Value| -> String {
        let text = m.get("content").and_then(Value::as_str).unwrap_or("");
        let (vs, chosen) = (m.get("variants").and_then(Value::as_array), m.get("chosen").and_then(Value::as_i64).unwrap_or(0));
        // (WB-01) takes that came with questions: the model sees the whole of the takes (or of the chosen one, which is the content), not their openings
        if let Some(a) = m.get("ask").and_then(super::ask::Ask::from_value) {
            let body = match vs { Some(vs) if !vs.is_empty() && chosen == 0 => variants_full(vs), _ => text.to_string() };
            return super::ask::history_text(&body, &a);
        }
        // an answer the GM never chose from: the model sees what each take was, not three full texts
        match (vs, chosen) {
            (Some(vs), 0) if !vs.is_empty() => return variants_note(vs, HISTORY_TAKE_CHARS),
            _ => {}
        }
        text.to_string()
    };
    // (LM-21) a model that was loaded without pictures is not sent any: each becomes a note that says so, with the description stored for it
    let blind = super::model_facts(&model).and_then(|f| f.is_vision) == Some(false);
    let mut unseen = 0;
    let history: Vec<Value> = kept.iter().enumerate().filter(|(i, m)| *i + 1 == kept.len() || !sent(m).is_empty()).map(|(i, m)| {
        let (role, content) = (m.get("role").cloned().unwrap_or(json!("user")), json!(sent(m)));
        match m.get("attachments").and_then(Value::as_array).filter(|a| !a.is_empty() && i + 3 >= kept.len()) {
            Some(a) => {
                let a: Vec<Value> = a.iter().map(|x| if blind && x["kind"] == "image" { unseen += 1; super::media::unseen_note(&db.c(), wid, x) } else { x.clone() }).collect();
                json!({"role": role, "content": content, "attachments": a})
            }
            None => json!({"role": role, "content": content}),
        }
    }).collect();
    let mut history = history;
    if let Some(last) = history.last_mut().filter(|_| !shown.is_empty()) {
        let mut all = last["attachments"].as_array().cloned().unwrap_or_default();
        all.extend(super::entity_pictures::attachments(&shown));
        last["attachments"] = json!(all);
    }
    if unseen > 0 {
        let said = format!("The loaded model cannot read pictures, so {unseen} attached picture{} not sent.", if unseen == 1 { " was" } else { "s were" });
        p.tier_note.push_str(&format!("; {said}"));
        p.diag.push(said);
    }
    let material = if cites.is_empty() { "(nothing in the sources matched this question)".to_string() } else { passages(&db.c(), wid, &cites) };
    // "Ask me first": the card comes before anything is written, and never depends on how the model reads the chat prompt (ask_first.rs)
    if super::ask_first::applies(req.ask_first, req.confirm, req.regen_slot, asks_used(&req.messages)) && req.ask_mode != "never" && req.asks_left > 0 {
        p.note = "Thinking of questions…".into();
        p.phase = "thinking".into();
        sync(p, true)?;
        let (prefs, kind, seen) = {
            let g = db.c();
            let kind = if !req.create_kind.is_empty() { req.create_kind.clone() } else if !req.paste_kind.is_empty() { req.paste_kind.clone() } else { super::create_ctx::kind_hint_of(&g, wid, &req.question).unwrap_or_default() };
            (super::settings::project_prefs(&g, wid, pid), kind, earlier_asks(&g, p.cid).into_iter().map(|e| e.0).collect::<Vec<_>>())
        };
        let (out_lang, names) = (p.lang.clone(), p.names.clone());
        // the questions request has its own room: the entries are read again to fit it, and the card says what was read for it
        let asked_room = question_room(req.window, served);
        let (mut sent_cites, mut fit, spent) = super::focus::gather(&db.c(), wid, &want, asked_room);
        let read = super::focus::read_texts(&sent_cites, &fit);
        let mut left = asked_room - spent;
        for c in cites.iter().skip(entries_read) {
            left -= super::focus::tokens_of(c["excerpt"].as_str().unwrap_or(""));
            if left < 0 {
                break;
            }
            sent_cites.push(c.clone());
        }
        let asked_material = if sent_cites.is_empty() { String::new() } else { passages(&db.c(), wid, &sent_cites) };
        let missing = super::focus::missing(&fit);
        p.cites = sent_cites;
        p.cites_dirty = true;
        p.primary = std::mem::take(&mut fit);
        let brief = super::ask_first::Brief { question: &req.question, messages: &req.messages, material: &asked_material, entries: &read, missing: &missing, prefs: &prefs, kind: &kind, tier: caps.tier, lang: &out_lang };
        let temperature = req.sampling.get("temperature").and_then(Value::as_f64).unwrap_or(0.7);
        let found = match own_model(cfg, db, &p.profile).await { Some((b, m)) => super::ask_first::model_questions(&b, &m, &brief, temperature, &names).await, None => Err("no model is set".to_string()) };
        sync(p, true)?;
        if let Some((preface, ask, general)) = { let g = db.c(); super::ask_first::card(&g, wid, &brief, found.as_ref().ok(), &seen) } {
            if general {
                let why = found.err().unwrap_or_else(|| "it only asked what is already decided".into());
                p.diag.push(format!("The model gave no usable questions ({why}), so the built-in ones are shown."));
            }
            park_ask(db, wid, pid, req, p, &preface, &ask)?;
            return Ok(());
        }
    }
    let (mut system, mut contract) = page_text(req);
    let mut variant_line = String::new();
    // the world style guide: the writing one with the rules of the conversation (the same every turn, so the prompt cache holds), the picture one below
    let style_short = {
        let profile = backend.as_ref().and_then(|b| crate::model_profile::active(&b.per_model, &model));
        super::image_guides::short_form(&req.light, caps.short_instructions, profile, &crate::model_profile::detected(&model), variant.as_deref())
    };
    let writing_style = super::style_guide::writing_block(&db.c(), wid, style_short);
    let image_style = if guide.is_some() { super::style_guide::image_block(&db.c(), wid, style_short) } else { String::new() };
    p.style = [(!writing_style.is_empty()).then_some("writing"), (!image_style.is_empty()).then_some("image")].into_iter().flatten().collect::<Vec<_>>().join(",");
    if req.regen_slot > 0 {
        // a rewrite of one tab: the earlier takes are named so the new one goes a different way
        let seen = req.messages.iter().rev().find_map(|m| m.get("variants").and_then(Value::as_array)).map(|vs| variants_note(vs, 600)).unwrap_or_default();
        variant_line = format!("REWRITE ONE ANSWER. Replace the variant called “{}” with a different take on the same question (the others stay as they are). Do not repeat these: {seen}. Start with one line \"Label: <2-5 words naming the approach>\".", req.regen_label);
    }
    let small = caps.short_instructions;
    // (SM-16) not for a turn that is a draft only because the project asks before creating: its answer may be no entity at all
    // (not with a picture prompt: the second step would read the prompt as part of the entry)
    p.two_step = req.output() == Output::Draft && caps.two_step_create && !req.mode_only && guide.is_none();
    // the model may ask for files and calculations with fenced blocks the server runs when the answer is finished (tools.rs)
    // (SM-05) the small-mode notes follow the latest request and what was attached to it, not the retrieval query; they change from turn to turn, so they go into
    // the last message, while the full text of a large model stays in the system message (LM-09)
    let asked = {
        let files = users.last().and_then(|m| m.get("attachments")).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("name").and_then(Value::as_str)).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        format!("{} {files}", req.question)
    };
    if small { contract.push_str(&super::light::tool_text(&asked, cites.iter().any(|c| entity_id_of(c).is_some()))); } else { system.push_str(super::tools::CHAT_TEXT); }
    let primary_text = super::focus::instructions(&cites[..entries_read.min(cites.len())], &report);
    contract.push_str(&primary_text);
    contract.push_str(effects_note(&req.question));
    contract.push_str(&super::entity_pictures::sent_note(&shown));
    // whether the model may stop and ask the GM questions (the project's setting, the rounds left, "Ask me first"), and whether it may offer inline variants
    // a turn that will write several complete answers does not ask on the way (D4)
    // (WB-01) unless the GM's own message asks for questions, or ticked "Ask me first": then each take may end with one small ask block
    let requested = req.variants > 1;
    let asks_ok = asks_allowed(req);
    let output = req.output();
    // (SM-12) a small or compact model is told about inline variants only when options were asked for, and is not asked for the block of assumptions
    let inline = req.inline_variants && !requested && output != Output::Confirm && (!small || super::paste::wants_options(&req.question));
    // (SM-13) the confirmation writes a few lines and stops: nothing about asking or takes
    if output != Output::Confirm {
        let mode = if !asks_ok || (small && req.ask_mode == "assume") { "never" } else { req.ask_mode.as_str() };
        let ask_text = super::ask::prompt_text(mode, if asks_ok { req.asks_left } else { 0 }, req.ask_first && asks_ok, inline, requested, super::ask::wants_questions(&req.question) && asks_ok);
        contract.push_str(&if small { ask_text.replace(super::ask::ASK_TEXT, super::light::ASK_SHORT) } else { ask_text });
    }
    // (WB-18) what the GM decided once for this project: followed, and never asked again
    let prefs = super::settings::project_prefs(&db.c(), wid, pid);
    system.push_str(&super::settings::prefs_text(&prefs));
    system.push_str(&writing_style);
    // (WB-25) a hint preset ("a safe choice", "short") is sent for every take; take 1 is an ordinary answer, so its hint goes into its own prompt, and so does a rewrite's
    if let Some(h) = req.variant_hints.first().filter(|h| !h.is_empty()) {
        if req.regen_slot > 0 {
            variant_line.push_str(&format!(" Approach for the new version: {h}."));
        } else if requested {
            variant_line = format!("This is variant 1 of {}: {h}.", req.variants);
        }
    }
    // (WB-33) after the first round: a second one only about what the answers opened up
    if output != Output::Confirm && asks_ok && req.ask_mode != "assume" && req.asks_left > 0 && asks_used(&req.messages) >= 1 { contract.push_str(super::ask::ROUND_TWO_TEXT); }
    // (SM-12) one output format per turn: entity text to paste (WB-28), a draft (WB-12), or the confirmation before a draft (WB-35)
    let asking = asks_ok && req.asks_left > 0 && !matches!(req.ask_mode.as_str(), "never" | "assume");
    let lang = p.lang.clone();
    // length budgets and headings follow the language written, not the language of the message
    let russian = lang.russian() || (!lang.named() && super::tune::is_russian(&req.question));
    match output {
        Output::Answer => {
            if let Some((g, short)) = &guide {
                contract.push_str(&super::image_guides::instructions(g, *short));
                contract.push_str(&image_style);
            }
        }
        Output::EntityText => {
            contract.push_str(&super::paste::prompt(if req.paste_kind.is_empty() { &req.create_kind } else { &req.paste_kind }, &req.question, &req.paste_format, asking, inline || requested, small, req.length_words, russian));
            // (Pass 4) the kind's template fields by name, and the tags in use
            let named = if req.paste_kind.is_empty() { &req.create_kind } else { &req.paste_kind };
            let facts = { let g = db.c(); let kind = if named.is_empty() { super::create_ctx::kind_hint_of(&g, wid, &req.question).unwrap_or_default() } else { named.clone() }; super::create_ctx::entity_text_facts(&g, wid, &kind) };
            contract.push_str(&facts);
            // (WB-42) how much to add beyond the world's text, and how long the text should be
            contract.push_str(&super::tune::creativity_text(&req.creativity, super::tune::Aside::NotesBlock));
            contract.push_str(&super::tune::length_text(req.length_words, russian, !matches!(req.paste_format.as_str(), super::paste::FORMAT_PLAIN | super::paste::FORMAT_SHORT) && !small));
        }
        Output::Draft => {
            contract.push_str(&super::tune::creativity_text(&req.creativity, if p.two_step { super::tune::Aside::SecretsLines } else { super::tune::Aside::Secrets }));
            contract.push_str(&super::tune::length_text(req.length_words, russian, false));
            contract.push_str(if p.two_step { super::tools::DRAFT_PROSE } else if small { super::tools::DRAFT_SHORT } else { super::tools::DRAFT_TEXT });
            contract.push_str(&super::paste::layout_line(if req.create_kind.is_empty() { &req.question } else { &req.create_kind }, russian, req.length_words));
            // (SM-15) a small model is not told what to ask about when it may not ask
            contract.push_str(&creation_text(&db.c(), wid, pid, req, if small { asking } else { asks_ok }, small, caps.tier));
        }
        Output::Confirm => {
            contract.push_str(&creation_text(&db.c(), wid, pid, req, false, small, caps.tier));
            contract.push_str(super::ask::CONFIRM_TEXT);
        }
        Output::Note => {
            let ids: Vec<i64> = req.primary.iter().chain(&req.mentioned).copied().collect();
            contract.push_str(&super::notes::instructions(&super::notes::entries_of(&db.c(), wid, &ids), req.note_shown, small));
        }
    }
    let picture_too = guide.as_ref().filter(|_| matches!(output, Output::Draft | Output::EntityText));
    if let Some((g, short)) = picture_too {
        contract.push_str(&super::image_guides::alongside(g, *short));
        contract.push_str(&image_style);
    }
    // (Pass 1b) what holds for names, tags and fixed words in the chosen language; the instruction itself closes the request
    contract.push_str(&lang.rules(writing_style.lines().any(|l| { let l = l.trim_start_matches(['#', '*', '-', ' ']).to_lowercase(); l.starts_with("language") || l.starts_with("язык") }), guide.is_some()));
    // (SM-23) from here on the system prompt is material (summaries of this chat); what is before it are rules
    p.rules = system.clone();
    system.push_str(&summary_block);
    if !digest.is_empty() {
        system.push_str(&format!("\n\nEARLIER IN THIS CONVERSATION (condensed; the newest turns follow in full):\n{digest}"));
    }
    // THE WEB (docs/WORKBENCH_WEB.md): queries written from the GM's own words only, the allowed pages read, their text fenced as untrusted
    let mut web = None;
    if req.web {
        match &policy {
            Some(policy) => {
                let want = match caps.tier { super::light::Tier::Small => 2, super::light::Tier::Compact => 3, super::light::Tier::Large => 4 } + if req.deep { 2 } else { 0 };
                web = Some(search_web(cfg, db, req, p, policy, want, web_tokens).await?);
            }
            None => p.web = json!({"queries": [], "pages": [], "other": [], "problems": ["The Web feature is switched off, so nothing was searched"]}),
        }
    }
    let web_block = web.as_ref().map_or(String::new(), |w| w.block.clone());
    let mut prompt = super::compose::Layout { web: web_block, system, history, material, notes: String::new(), contract, variant: variant_line, closing: closing_line(output, p.two_step, asking, output != Output::Confirm && asks_ok && !small && req.ask_mode == "assume", picture_too.is_some(), &lang, guide.is_some()) };
    // (SM-23) a prompt that will not fit Studio's window loses its weakest passages here, before the model is asked anything
    let window = crate::long_io::known_window();
    if window > 0 && crate::long_io::chunking_on(&Map::new()) {
        let num_predict = backend.as_ref().and_then(|b| b.options_for(&model).get("num_predict").and_then(Value::as_i64)).filter(|n| *n > 0).or_else(|| req.sampling.get("num_predict").and_then(Value::as_i64));
        // (a picture takes about this much of the window)
        let room = crate::long_io::input_budget(window, num_predict, req.level != "off") - 1_200 * shown.len() as i64;
        let size = |l: &super::compose::Layout| l.texts().iter().map(|t| crate::long_io::est(t) + 8).sum::<i64>();
        let before = cites.len();
        while cites.len() > entries_read.max(1) && size(&prompt) > room {
            cites.pop();
            prompt.material = passages(&db.c(), wid, &cites);
        }
        if cites.len() < before {
            p.cites = cites.clone();
            p.cites_dirty = true;
            p.tier_note.push_str(&format!("; {} of {before} passages left out to fit the model's window", before - cites.len()));
        }
        // still too long (a long chat, a long brief): the entries get less each, and the report says what was really sent
        let (mut share, mut said) = (primary_tokens, primary_text.clone());
        while entries_read > 0 && share > 0 && size(&prompt) > room {
            share = (share - (size(&prompt) - room).max(share / 8).max(1)).max(0);
            let (again, fit, _) = super::focus::gather(&db.c(), wid, &want, share);
            cites = again;
            prompt.material = passages(&db.c(), wid, &cites);
            let now = super::focus::instructions(&cites, &fit);
            prompt.contract = prompt.contract.replace(&said, &now);
            said = now;
            p.primary = fit;
            p.cites = cites.clone();
            p.cites_dirty = true;
        }
    }
    // extract passes stay low-temperature unless the user set a temperature themselves
    let mut low_sampling = req.sampling.clone();
    low_sampling.entry("temperature").or_insert(json!(0.2));
    // DEEP READ: the ranked sources that did not fit are read in further pages, each condensed to short cited extracts (a quick request without thinking)
    if pl.dynamic && req.deep && ev.get("more").and_then(Value::as_bool) == Some(true) {
        let pages = match req.tier.as_str() { "high" => 8, "medium" => 5, _ => 3 };
        let (mut extra, mut extracts): (Vec<Value>, Vec<String>) = (vec![], vec![]);
        let mut offset = ev.get("next_offset").and_then(Value::as_i64).unwrap_or(0).max(0) as usize;
        let mut base = cites.len();
        let mut more = true;
        let q800: String = req.question.chars().take(800).collect();
        let q600: String = req.question.chars().take(600).collect();
        let page_budget = budget.map(|t| (t.clamp(20, 200_000) as usize, per_source as usize));
        for page in 0..pages {
            if !more { break; }
            p.note = format!("Deep read: part {} of up to {}…", page + 2, pages + 1);
            p.phase = "deep".into();
            sync(p, true)?;
            let r = evidence_page(&db.c(), wid, pid, &q600, 60, page_budget, offset, base, open_only, open_pictures, &read_ids);
            let cs = cites_of(&r);
            if cs.is_empty() { break; }
            let sys = format!("{EXTRACT}\n\nQUESTION: {q800}\n\nPASSAGES:\n{}", passages(&db.c(), wid, &cs));
            let body = body_for(&[json!({"role": "user", "content": "List the helpful facts."})], &sys, false, "", false, &low_sampling);
            let out = collect(cfg, db, body, p).await.unwrap_or_default();
            if !out.is_empty() && !out.trim_start().to_uppercase().starts_with("NONE") {
                extracts.push(out);
                extra.extend(cs.iter().cloned());
            }
            base += cs.len();
            more = r.get("more").and_then(Value::as_bool).unwrap_or(false);
            offset = r.get("next_offset").and_then(Value::as_i64).unwrap_or(0).max(0) as usize;
        }
        // the extracts stay inside their share: the newest lines are dropped last
        let mut text = extracts.join("\n");
        let cap = (budget.unwrap_or(pl.evidence_tokens) as f64 * 0.5).round() as i64;
        while estimate(&text) > cap && text.contains('\n') {
            text.truncate(text.rfind('\n').unwrap_or(0));
        }
        if !text.is_empty() {
            let used: std::collections::HashSet<String> = text.match_indices("[S").filter_map(|(i, _)| { let rest = &text[i + 2..]; let d: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect(); (!d.is_empty() && rest[d.len()..].starts_with(']')).then(|| format!("S{d}")) }).collect();
            prompt.material.push_str(&format!("\n\nFURTHER FINDINGS FROM A DEEPER READ OF THE SOURCES (condensed from passages that did not fit above; cite their [S#] labels):\n{text}"));
            cites.extend(extra.into_iter().filter(|c| used.contains(c.get("id").and_then(Value::as_str).unwrap_or(""))));
            p.cites = cites.clone();
            p.cites_dirty = true;
        }
    }
    if let Some(w) = web.filter(|w| w.pages > 0) {
        cites.extend(w.cites);
        p.cites = cites.clone();
        p.cites_dirty = true;
    }
    if pl.dynamic {
        let used = prompt.texts().iter().map(|t| estimate(t)).sum::<i64>();
        let fmt = |n: i64| if n >= 1000 { format!("{}k", (n as f64 / 100.0).round() / 10.0) } else { n.to_string() };
        let n = p.cites.len();
        p.note = format!("{}. Writing…  (≈{} of {} tokens in use{})", read(n), fmt(used), fmt(pl.window), if dropped > 0 { format!(", {dropped} older messages condensed") } else { String::new() });
    }
    // THINKING PASSES of Medium and High (think.rs): a model that thinks by itself does it in the answer's own request (LM-05)
    let native = req.native || backend.as_ref().is_some_and(|b| super::native_thinking(b, &model));
    let (passes, notes_think) = super::think::notes_plan(&req.tier, native, req.level != "off", req.extra_passes, caps.tier);
    if passes > 0 {
        p.note = "Thinking it through…".into();
        p.phase = "thinking".into();
        sync(p, true)?;
        let thinking = prompt.messages(&prompt.variant, THINKING);
        let mut notes = collect(cfg, db, body_for(&thinking, &prompt.system, notes_think, &req.level, req.preserve, &req.sampling), p).await?;
        if !notes.is_empty() && passes > 1 {
            p.note = "Checking the notes against the sources…".into();
            sync(p, true)?;
            let mut again = thinking.clone();
            again.push(json!({"role": "assistant", "content": notes}));
            again.push(json!({"role": "user", "content": REVIEW}));
            let reviewed = collect(cfg, db, body_for(&again, &prompt.system, notes_think, &req.level, req.preserve, &req.sampling), p).await?;
            if !reviewed.is_empty() { notes = reviewed; }
        }
        if !notes.is_empty() {
            prompt.notes = notes.clone();
            p.notes = notes;
            p.note = "Writing…".into();
        }
    }
    p.phase = "writing".into();
    sync(p, true)?;
    // the answer, streamed: written into the turn as it arrives (slot 1 of a variant set is sampled as one)
    let answer_sampling = if req.variants > 1 { variant_sampling(&req.sampling, req.variant_base, 1) } else { req.sampling.clone() };
    // what was sent for this answer: the requests that follow it in this turn start with exactly this
    let history = prompt.messages(&prompt.variant, "");
    let system = prompt.system.clone();
    let body = body_for(&history, &system, req.level != "off", &req.level, req.preserve, &answer_sampling);
    p.watch = lang.named();
    let mut error = match stream_answer(cfg, db, body, p).await {
        Err(e) if e == DRIFTED => {
            p.diag.push(format!("The answer began in another language, so it was stopped and started once more in {}.", lang.name));
            p.dirty = true;
            let mut stronger = prompt;
            stronger.closing = format!("The last attempt started in another language. {}", stronger.closing);
            let again = stronger.messages(&stronger.variant, "");
            let body = body_for(&again, &system, req.level != "off", &req.level, req.preserve, &answer_sampling);
            prompt = stronger;
            stream_answer(cfg, db, body, p).await?
        }
        other => other?,
    };
    p.watch = false;
    // (web) before anything reads the answer for blocks: variants are split off and kept from here on
    hold_back_blocks(req, p, 0);
    // (WB-01) the model may have offered options inside one answer (`::: variant` sections): they are split off FIRST, so a question card
    // never carries raw markup, and the questions are lifted out of wherever the model put them (outside the takes, inside a take, or as plain text)
    let mut sections: Vec<(String, String)> = Vec::new();
    if error.is_empty() && req.variants <= 1 && req.inline_variants {
        let (rest, list) = super::ask::split_variants(&p.text);
        if !list.is_empty() {
            p.text = rest;
            sections = list;
        }
    }
    if !sections.is_empty() {
        let mut found: Vec<super::ask::Ask> = Vec::new();
        if let Some((pre, ask)) = super::ask::split_answer(&p.text) {
            p.text = pre;
            found.push(ask);
        }
        let mut takes: Vec<(i64, String)> = Vec::new();
        let mut list: Vec<Value> = Vec::new();
        for (i, (label, body)) in sections.iter().enumerate() {
            let (clean_body, got) = lift_ask(body, true);
            if let Some(a) = got { found.push(a); }
            let label = super::ask::clean_label(label, &clean_body);
            takes.push((i as i64 + 1, label.clone()));
            list.push(json!({"n": i + 1, "label": label, "content": clean_body, "sampling": "", "ms": 0, "state": "done", "source": "inline"}));
        }
        // plain-text questions after the takes (outside every section)
        if found.is_empty() {
            if let Some((rest, ask)) = super::ask::scan_prose_questions(&p.text) {
                p.text = rest;
                found.push(ask);
            }
        }
        p.variants = list;
        p.variant_at = p.variants.len();
        p.dirty = true;
        p.variants_dirty = true;
        let off = req.ask_mode == "never" || req.asks_left <= 0;
        let earlier: Vec<super::ask::Ask> = earlier_asks(&db.c(), p.cid).into_iter().map(|e| e.0).collect();
        let (kept, _) = super::ask::dedupe(super::ask::merge(found, super::ask::MAX_QUESTIONS - 1), &earlier);
        let (mut kept, _) = super::ask::drop_decided(kept, &prefs);
        let _ = super::ask::quality(&mut kept, &p.lang.script_sample(&req.question));
        let kept = super::ask::answered_by_world(&db.c(), wid, kept);
        if !off && !kept.questions.is_empty() {
            let ask = super::ask::with_take(kept, &takes);
            let preface = p.text.clone();
            park_ask(db, wid, pid, req, p, &preface, &ask)?;
            return Ok(());
        }
    }
    // (WB-17) a block that is there but unreadable, or cut off at the end: one repair request, else a plain list; the GM never sees raw JSON
    if error.is_empty() && req.variants <= 1 && sections.is_empty() && super::ask::split_answer(&p.text).is_none() {
        if let Some((rest, raw_block)) = super::ask::broken_block(&p.text) {
            let off = req.ask_mode == "never" || req.asks_left <= 0;
            p.note = "Repairing the questions…".into();
            p.dirty = true;
            sync(p, true)?;
            let backend = if off { None } else { super::settings::backend_for(&db.c(), wid, pid) };
            let fixed = if off { None } else { repair_ask(backend, &raw_block).await };
            p.diag.push(format!("The question block could not be read ({}); {}", super::ask::why_unreadable(&raw_block), if fixed.is_some() { "one repair request fixed it" } else if off { "questions are off, so it was shown as a list" } else { "the repair request failed too, so it was shown as a list" }));
            p.text = match fixed {
                Some(ask) => { let json = serde_json::to_string(&ask.to_value()).unwrap_or_default(); format!("{}{}```nd-ask\n{json}\n```", rest.trim(), if rest.trim().is_empty() { "" } else { "\n\n" }) }
                // the block is lost, but the answer may also hold the same questions as plain text: those become the card
                None => match super::ask::scan_prose(&rest).filter(|pa| pa.strong && !off) {
                    Some(pa) => {
                        p.diag.push("The questions written as plain text next to the broken block were made a card.".into());
                        let json = serde_json::to_string(&pa.ask.to_value()).unwrap_or_default();
                        format!("{}{}```nd-ask\n{json}\n```", pa.rest, if pa.rest.is_empty() { "" } else { "\n\n" })
                    }
                    None => super::ask::unreadable_text(&rest, &raw_block),
                },
            };
            p.dirty = true;
            sync(p, true)?;
        }
    }
    // (QC-1) questions written as plain text ("1. … Options: A; B (why); C", or the "I asked the GM:" list the model copies from its history): a card when the
    // shape is unmistakable, else left as text with the page's "Make this a question card" button; the history header is never shown without a card
    if error.is_empty() && req.variants <= 1 && sections.is_empty() && !req.confirm && super::ask::find_block(&p.text).is_none() && !super::ask::has_open_block(&p.text) {
        let can_card = req.ask_mode != "never" && req.ask_mode != "assume" && req.asks_left > 0;
        if let Some(pa) = super::ask::scan_prose(&p.text) {
            if pa.strong && can_card {
                let json = serde_json::to_string(&pa.ask.to_value()).unwrap_or_default();
                p.diag.push(format!("The model wrote {} question(s) as plain text instead of an nd-ask block; the server made them a card.", pa.ask.questions.len()));
                p.text = format!("{}{}```nd-ask\n{json}\n```", pa.rest, if pa.rest.is_empty() { "" } else { "\n\n" });
                p.dirty = true;
            } else if pa.strong {
                p.diag.push(format!("The model wrote {} question(s) as plain text, but questions are {} for this turn, so they stay text.", pa.ask.questions.len(), if req.ask_mode == "assume" { "assumed" } else { "off or used up" }));
            } else {
                p.diag.push("The answer ends with question(s) as plain text without an Options list; the page offers \"Make this a question card\".".into());
            }
        }
        let (clean_text, had_meta) = super::ask::strip_meta(&p.text);
        if had_meta {
            p.text = clean_text;
            p.dirty = true;
            p.diag.push("A copied \"I asked the GM:\" line was removed from the answer.".into());
        }
    }
    // (WB-22) assume mode: the answer is complete; the choices the model made come as one card that stays under it (the turn ends done, no round is used)
    if error.is_empty() && req.ask_mode == "assume" && req.variants <= 1 && sections.is_empty() {
        if let Some((preface, ask)) = super::ask::split_answer(&p.text) {
            let (mut ask, _) = super::ask::drop_decided(ask, &prefs);
            let _ = super::ask::quality(&mut ask, &p.lang.script_sample(&req.question));
            let mut ask = super::ask::answered_by_world(&db.c(), wid, ask);
            super::ask::ground_options(&db.c(), wid, &mut ask);
            if !ask.questions.is_empty() && ask.questions.iter().any(|q| q.options.iter().any(|o| o.recommended)) {
                let ask_id = {
                    let c = db.c();
                    c.execute("INSERT INTO ai_asks (world_id, origin, project_id, chat_id, turn_id, round, status, preface, questions_json, created_at) VALUES (?1,'turn',?2,?3,?4,0,'assumed',?5,?6,?7)",
                        params![wid, pid, p.cid, p.tid, preface, ask.to_value().to_string(), now_secs()]).map_err(|_| "Could not save the assumptions".to_string())?;
                    c.last_insert_rowid()
                };
                p.text = preface;
                let mut card = super::ask::message_ask(ask_id, "assumed", &ask);
                card["assumed"] = json!(true);
                p.ask = Some(card);
                p.dirty = true;
            } else {
                p.text = preface;
                p.dirty = true;
            }
        }
    }
    // (WB-35) the summary of what was understood ends with the confirm card (the turn waits; the card is not a round of questions)
    if error.is_empty() && req.confirm && req.variants <= 1 && sections.is_empty() && !p.text.trim().is_empty() {
        let summary = match super::ask::split_answer(&p.text) { Some((pre, _)) => pre, None => p.text.trim().to_string() };
        if !summary.trim().is_empty() {
            park_ask(db, wid, pid, req, p, &summary, &super::ask::confirm_card())?;
            return Ok(());
        }
    }
    // the model may have stopped to ask the GM questions instead of answering
    let mut asked_again: Option<String> = None;
    if error.is_empty() && req.variants <= 1 && sections.is_empty() && req.ask_mode != "assume" {
        if let Some((preface, ask)) = super::ask::split_answer(&p.text) {
            let earlier = earlier_asks(&db.c(), p.cid);
            let (kept_ask, d1) = super::ask::dedupe(ask.clone(), &earlier.iter().map(|e| e.0.clone()).collect::<Vec<_>>());
            let (mut kept_ask, d2) = super::ask::drop_decided(kept_ask, &prefs);
            let qual = super::ask::quality(&mut kept_ask, &p.lang.script_sample(&req.question));
            let kept_ask = super::ask::answered_by_world(&db.c(), wid, kept_ask);
            // (QC-1) what was filtered out, and why, stays readable under the message
            for (n, why) in [(d1, "asked earlier in this chat"), (d2, "already decided in the project's remembered choices"), (qual.wrong_script, "in another script than your request"), (kept_ask.assumed_from_lore.len(), "answered by the world's own text")] {
                if n > 0 { p.diag.push(format!("{n} question(s) not shown: {why}.")); }
            }
            if kept_ask.questions.is_empty() { p.diag.push(format!("All {} question(s) were filtered out, so no card was made.", ask.questions.len())); }
            let off = req.ask_mode == "never" || req.asks_left <= 0;
            if !off && !kept_ask.questions.is_empty() {
                // park the turn: the questions are saved, the turn ends `waiting`, and the GM's answer starts the continuation
                park_ask(db, wid, pid, req, p, &preface, &kept_ask)?;
                return Ok(());
            }
            // asking is off, used up, or the questions were asked before: one follow-up request in this turn tells the model to decide itself
            let nudge = if req.ask_mode == "never" { super::ask::FOLLOWUP_NO_ASKS.to_string() }
                else if kept_ask.questions.is_empty() && !kept_ask.assumed_from_lore.is_empty() {
                    // (WB-30) the world already answers every question: no card, the answers go to the model
                    let facts = kept_ask.assumed_from_lore.iter().map(|l| format!("- {} → {} (from {})", l["question"].as_str().unwrap_or(""), l["answer"].as_str().unwrap_or(""), l["source"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n");
                    format!("The world already answers these:\n{facts}\nContinue the task with these facts and do not ask about them.")
                }
                else if off { super::ask::FOLLOWUP_ENOUGH_ASKS.to_string() }
                else { match earlier.iter().rev().find_map(|e| e.1.clone()) {
                    Some(answer) => format!("You already asked that; the GM answered earlier:\n{answer}\nContinue the task with that answer and do not ask it again."),
                    None => "You already asked that earlier in this conversation. Continue the task and do not ask it again.".to_string(),
                } };
            let mut again = history.clone();
            again.push(json!({"role": "assistant", "content": super::ask::history_text(&preface, &ask)}));
            again.push(json!({"role": "user", "content": format!("{nudge}{}", p.lang.tail())}));
            p.text = if preface.is_empty() { String::new() } else { format!("{preface}\n\n") };
            p.note = "Answering without asking…".into();
            p.dirty = true;
            sync(p, true)?;
            let seg0 = p.text.len();
            let more = body_for(&again, &system, req.level != "off", &req.level, req.preserve, &req.sampling);
            error = stream_answer(cfg, db, more, p).await?;
            { let (c, had) = super::ask::strip_meta(&p.text[seg0..]); if had { p.text.truncate(seg0); p.text.push_str(&c); p.dirty = true; } }
            // a second ask is shown as a plain list of its questions, not run
            if let Some((pre2, ask2)) = super::ask::split_answer(&p.text[seg0..]) {
                let shown = if pre2.is_empty() { super::ask::quoted_list(&ask2) } else { format!("{pre2}\n\n{}", super::ask::quoted_list(&ask2)) };
                p.text.truncate(seg0);
                p.text.push_str(&shown);
                p.dirty = true;
            }
            asked_again = Some(p.text[seg0..].to_string());
        }
    }
    // (QC-2) the card promised a possible follow-up round; when the model found nothing to ask, the page says so instead of leaving the promise open
    if error.is_empty() && p.ask.is_none() && req.variants <= 1 && req.ask_mode != "assume" && req.asks_left > 0 && asks_used(&req.messages) >= 1 && asked_again.is_none() {
        p.diag.push("No more questions needed: your answers were enough, so the AI went on with the task.".into());
    }
    // D4: several complete answers to one question, written one after another (a 16 GB GPU has no room for
    // parallel slots). Nothing is applied in variant mode: no file block, no script — the GM chooses first.
    if error.is_empty() && req.variants > 1 {
        return variants_sequential(cfg, db, wid, pid, req, p, &prompt).await;
    }
    // inline takes without questions: their tabs were made above
    if !sections.is_empty() {
        p.dirty = true;
    }
    // (SM-17) JSON of a draft, a statistics request or a chart that nothing can read gets one repair request
    if error.is_empty() && sections.is_empty() {
        let from = asked_again.as_ref().map_or(0, |a| p.text.len() - a.len());
        repair_blocks(cfg, db, wid, p, from).await?;
        fix_draft_language(cfg, db, p, from).await?;
        if let Some(a) = asked_again.as_mut() { *a = p.text[from..].to_string(); }
    }
    // `nd-file` blocks become files in Reports, `nd-script` blocks are run and their output is added below them; the saved answer carries the result.
    // When scripts ran, the model gets their output in a follow-up request of the same turn (at most FOLLOWUPS times) and its continued answer is appended.
    // (web) what a page said must never make the server do something: only the blocks the GM's own message asks for are run on such a turn
    {
        let from = asked_again.as_ref().map_or(0, |a| p.text.len() - a.len());
        if hold_back_blocks(req, p, from) {
            if let Some(a) = asked_again.as_mut() { *a = p.text[from..].to_string(); }
        }
    }
    let mut seg = 0usize; // where the part of p.text written by the latest request starts
    let mut raw = p.text.clone();
    if let Some(a) = asked_again {
        // the answer is what the follow-up wrote; what came before it (the preface) stays outside the scripts' reach
        seg = p.text.len() - a.len();
        raw = a;
    }
    let mut convo = history.clone();
    let mut round = 0usize;
    while error.is_empty() && raw.contains("```nd-") {
        p.note = "Making files and running scripts…".into();
        sync(p, true)?;
        // a model that drafts an entity nobody asked for (the GM wanted a prompt or a picture): shown as text, nothing staged
        if !req.create && (req.note || req.image.is_some() || super::create_ctx::wants_other_product(&req.question)) { raw = raw.replace("```nd-draft", "```json"); }
        // (notes.rs) and a note nobody asked for is shown, not staged
        if !req.note { raw = raw.replace("```nd-note", "```json"); }
        let applied = super::tools::apply_directives(cfg, &db.c(), wid, pid, &raw, "chat", p.tid, req.add_files);
        p.text.truncate(seg);
        p.text.push_str(&applied.text);
        p.dirty = true;
        sync(p, true)?;
        if !req.script_followup || applied.outputs.is_empty() || round >= FOLLOWUPS {
            break;
        }
        convo.push(json!({"role": "assistant", "content": raw}));
        convo.push(json!({"role": "user", "content": format!("{FOLLOWUP}\n\n{}{}", applied.outputs.join("\n\n"), p.lang.tail())}));
        // the context budget: a follow-up that would not fit the window is not asked for (the answer so far stands, with its outputs)
        if pl.dynamic && estimate(&system) + convo.iter().map(|m| estimate(m.get("content").and_then(Value::as_str).unwrap_or("")) + estimate(m.get("after").and_then(Value::as_str).unwrap_or(""))).sum::<i64>() > pl.window * 85 / 100 {
            p.text.push_str("\n\n[The script results were not sent back to the model: the conversation is near the model's context limit.]");
            p.dirty = true;
            break;
        }
        round += 1;
        p.note = if round == 1 { "Reading the script results…".into() } else { format!("Reading the script results (round {round})…") };
        p.phase = "writing".into();
        p.text.push_str("\n\n");
        seg = p.text.len();
        sync(p, true)?;
        let more = body_for(&convo, &system, req.level != "off", &req.level, req.preserve, &req.sampling);
        match stream_answer(cfg, db, more, p).await {
            Ok(e) if e.is_empty() => {}
            // the answer is complete without the follow-up: say so and keep it, do not fail the turn
            Ok(e) | Err(e) if e != "gone" => {
                p.text.push_str(&format!("\n\n[The follow-up after the script results failed: {}]", clean(&e, 200)));
                p.dirty = true;
                break;
            }
            Ok(_) | Err(_) => return Err("gone".into()),
        }
        repair_blocks(cfg, db, wid, p, seg).await?;
        fix_draft_language(cfg, db, p, seg).await?;
        hold_back_blocks(req, p, seg);
        raw = p.text[seg..].to_string();
        error = String::new();
    }
    // (SM-16) the prose becomes drafts, unless the model wrote a draft block all the same
    if error.is_empty() && p.two_step && sections.is_empty() && !p.text.contains("```nd-draft") && !p.text.contains("[[draft:") && !p.text.contains("[draft not staged") {
        if req.regen_slot > 0 {
            let body = take_label(p.text.clone(), req.regen_slot).1;
            p.take_draft = take_draft(cfg, db, wid, req, p, &body).await?;
        } else {
            stage_prose(cfg, db, wid, pid, req, p).await?;
        }
    }
    // (Pass 1b) a chat answer is never rewritten behind the GM's back: it is said, with a button to write it again
    if error.is_empty() && req.variants <= 1 && p.ask.is_none() && sections.is_empty() {
        if let Some(got) = super::language::drifted(&super::language::prose(&p.text, &p.names), &p.lang) {
            p.drift = json!({"got": got, "want": p.lang.name, "code": p.lang.value()});
        }
    }
    if error.is_empty() { Ok(()) } else { Err(error) }
}

/// The entities of an `nd-draft` block, each text field checked on its own (language.rs): a field in the wrong language gets one repair request
async fn fix_draft_language(cfg: &Config, db: &Db, p: &mut Progress, from: usize) -> Result<(), String> {
    if !p.lang.named() || !p.text.get(from..).is_some_and(|t| t.contains("```nd-draft")) { return Ok(()); }
    let Some((backend, model)) = own_model(cfg, db, &p.profile).await else { return Ok(()) };
    let mut part = p.text[from..].to_string();
    let mut done = 0;
    while let Some(open) = part[done..].find("```nd-draft").map(|i| done + i) {
        let Some(start) = part[open..].find('\n').map(|i| open + i + 1) else { break };
        let Some(end) = part[start..].find("\n```").map(|i| start + i) else { break };
        done = end;
        let Ok(mut v) = serde_json::from_str::<Value>(&part[start..end]) else { continue };
        let list: Vec<&mut Value> = if v.is_array() { v.as_array_mut().into_iter().flatten().collect() } else if v.get("entities").is_some() { v["entities"].as_array_mut().into_iter().flatten().collect() } else { vec![&mut v] };
        let mut notes = Vec::new();
        for item in list {
            if let Some(o) = item.as_object_mut() {
                notes.extend(super::language::repair_entry(&backend, &model, &p.lang, o, &p.names).await);
            }
        }
        if !notes.is_empty() {
            p.diag.extend(notes);
            let json = v.to_string();
            done = start + json.len();
            part.replace_range(start..end, &json);
        }
    }
    if part != p.text[from..] {
        p.text.truncate(from);
        p.text.push_str(&part);
        p.dirty = true;
    }
    if !p.flush(&db.c(), false) { return Err("gone".into()); }
    Ok(())
}

/// The tokens of the window that web pages may take
fn web_share(window: i64, deep: bool) -> i64 {
    let window = if window > 0 { window } else { 8192 };
    ((window as f64 * if deep { 0.4 } else { 0.25 }) as i64).clamp(700, 12_000)
}

/// The queries (from the GM's words alone), the search and the reading
async fn search_web(cfg: &Config, db: &Db, req: &Req, p: &mut Progress, policy: &super::internet::Policy, want: usize, tokens: i64) -> Result<super::internet::gather::Gathered, String> {
    use super::internet::gather as web;
    let (question, earlier) = web::own_words(&req.messages);
    let pasted = web::urls_in(&question);
    let fallback = web::fallback_query(&question);
    // "read this: <link>" needs no search
    let search = !fallback.is_empty() && (pasted.is_empty() || fallback.split_whitespace().count() > 4);
    let mut queries = Vec::new();
    if search {
        p.note = "Choosing what to search for…".into();
        p.phase = "sources".into();
        if !p.flush(&db.c(), true) { return Err("gone".into()); }
        let mut sampling = Map::new();
        sampling.insert("temperature".into(), json!(0.2));
        let body = body_for(&[json!({"role": "user", "content": web::query_request(&question, &earlier)})], web::QUERY_SYSTEM, false, "", false, &sampling);
        queries = web::clean_queries(&collect(cfg, db, body, p).await.unwrap_or_default());
        if queries.is_empty() {
            p.diag.push("The model gave no usable search query, so your message was searched as it is.".into());
            queries.push(fallback);
        }
    }
    p.note = "Searching the web…".into();
    if !p.flush(&db.c(), true) { return Err("gone".into()); }
    let chars = if super::tune::is_russian(&question) { 2 } else { 3 };
    let lang = if req.web_lang.is_empty() { if super::tune::is_russian(&question) { "ru" } else { "en" } } else { req.web_lang.as_str() };
    let found = web::gather(policy, &queries, &pasted, &question, want, tokens as usize * chars, lang).await;
    p.web = found.info.clone();
    p.tier_note.push_str(&format!("; {} web page{} read", found.pages, if found.pages == 1 { "" } else { "s" }));
    p.note = "Writing…".into();
    Ok(found)
}

/// Blocks the server would act on, on a turn that read web pages, unless the GM's message asked for that kind of thing. True when something was held back.
fn hold_back_blocks(req: &Req, p: &mut Progress, from: usize) -> bool {
    // only on a turn that put text of web pages in front of the model
    if p.web["pages"].as_array().is_none_or(Vec::is_empty) {
        return false;
    }
    let question = super::internet::gather::own_words(&req.messages).0;
    let asked = super::agent_kit::mentioned(&question);
    let lower = question.to_lowercase();
    let stats = ["stat", "характеристик", "статы"].iter().any(|w| lower.contains(w));
    let (text, held) = super::internet::gather::hold_back(&p.text[from..], &[("nd-draft", req.create), ("nd-note", req.note), ("nd-file", asked.contains(&"create_file")), ("nd-script", asked.contains(&"run_script")), ("nd-stats", stats)]);
    if held.is_empty() {
        return false;
    }
    p.text.truncate(from);
    p.text.push_str(&text);
    p.diag.push(format!("This answer used web pages, so its {} block was shown as text, not run: your message did not ask for it.", held.join(", ")));
    p.dirty = true;
    true
}

/// (notes.rs) What the note staging needs to know of turn `tid`: None when its message asked for no note
pub(super) fn note_of(db: &Connection, tid: i64) -> Option<super::notes::Turn> {
    let raw: String = db.query_row("SELECT COALESCE(req_json,'') FROM ai_chat_turns WHERE id=?1", params![tid], |r| r.get(0)).ok()?;
    let req: Req = serde_json::from_str(&raw).ok().filter(|r: &Req| r.note)?;
    Some(super::notes::Turn { players_asked: req.note_shown, web: req.web, author: req.author, prefer: req.primary.iter().chain(&req.mentioned).copied().collect() })
}

/// The chat's model, for the small requests a turn makes about its own answer
async fn own_model(cfg: &Config, db: &Db, profile: &str) -> Option<(crate::ai::Backend, String)> {
    let mut backend = crate::ai::backend(&db.c())?;
    if !profile.is_empty() {
        backend.per_model.insert(crate::model_profile::FORCED_KEY.into(), json!({"profile": profile}));
    }
    let asked = crate::ai::surface_default(cfg, "chat").unwrap_or_default();
    let model = crate::ai::resolve_model(&backend, &asked).await.0;
    Some((backend, model))
}

/// (SM-17) Unreadable JSON blocks after offset `from` of the answer: one `repair` request each (at most `MAX_REPAIRS`), and only a result that adds nothing
async fn repair_blocks(cfg: &Config, db: &Db, wid: i64, p: &mut Progress, from: usize) -> Result<(), String> {
    if !p.text.get(from..).is_some_and(|t| t.contains("```nd-draft") || t.contains("```nd-note") || t.contains("```nd-stats") || t.contains("```chart")) { return Ok(()); }
    let mut part = p.text[from..].to_string();
    let broken = super::blocks::unreadable(&mut part);
    if !broken.is_empty() {
        p.note = "Repairing a block…".into();
        p.dirty = true;
        if !p.flush(&db.c(), true) { return Err("gone".into()); }
        let kinds = super::gen::world_kinds(&db.c(), wid, &[]);
        let model = own_model(cfg, db, &p.profile).await;
        // from the last block to the first, so that the earlier ones stay where they are
        let skip = broken.len().saturating_sub(super::blocks::MAX_REPAIRS);
        for b in broken.iter().skip(skip).rev() {
            let Some((backend, model)) = &model else { break };
            let Some(room) = super::blocks::repair_room(b) else {
                p.diag.push(format!("The {} block could not be read, and it is too long to repair.", b.kind));
                continue;
            };
            let (system, user, schema) = super::blocks::repair_request(b, &kinds);
            let mut extra = Map::new();
            extra.insert("num_predict".into(), json!(room));
            extra.insert("_task".into(), json!("repair"));
            if !p.tier.is_empty() { extra.insert("_tier".into(), json!(p.tier)); }
            let reply = crate::ai::generate_chat_format(backend, model, &system, &[json!({"role": "user", "content": user})], false, &extra, Some(&schema)).await;
            let fixed = (!reply.starts_with("[AI ")).then(|| super::blocks::accept_repair(b, &reply)).flatten();
            p.diag.push(format!("The {} block could not be read; {}", b.kind, if fixed.is_some() { "one repair request fixed it." } else { "the repair request did not help." }));
            if let Some(json) = fixed { part = super::blocks::replaced(&part, b, &json); }
        }
    }
    if part != p.text[from..] {
        p.text.truncate(from);
        p.text.push_str(&part);
        p.dirty = true;
    }
    if !p.flush(&db.c(), false) { return Err("gone".into()); }
    Ok(())
}

/// (SM-16) The second step: the drafts the prose `text` holds, its other fields read by one schema-bound request (without it: name, summary, body, secrets).
/// Also what to tell the GM to check.
async fn prose_drafts(cfg: &Config, db: &Db, wid: i64, req: &Req, p: &mut Progress, text: &str) -> Result<(Vec<Map<String, Value>>, Vec<String>), String> {
    let entries = super::prose::parse(text);
    if entries.is_empty() { return Ok((vec![], vec![])); }
    p.note = "Making the draft…".into();
    p.dirty = true;
    if !p.flush(&db.c(), true) { return Err("gone".into()); }
    let (kinds, hint, labels) = {
        let g = db.c();
        let hint = if req.create_kind.is_empty() { super::create_ctx::kind_hint_of(&g, wid, &req.question).unwrap_or_default() } else { super::normalize_entity_kind(&g, wid, &req.create_kind).unwrap_or_default() };
        let labels = if hint.is_empty() { vec![] } else { super::create_ctx::field_labels(&g, wid, &hint) };
        (super::gen::world_kinds(&g, wid, &[]), hint, labels)
    };
    let found = match own_model(cfg, db, &p.profile).await {
        Some((backend, model)) => super::prose::extract(&backend, &model, p.tier, &kinds, &labels, &entries, &p.lang).await,
        None => None,
    };
    if found.is_none() {
        p.diag.push("The details of the draft could not be read by the model, so it holds the name, summary and text only.".into());
    }
    let (mut out, mut notes) = (vec![], vec![]);
    let repairer = own_model(cfg, db, &p.profile).await;
    for (k, e) in entries.iter().enumerate() {
        let got = found.as_deref().and_then(|f| super::prose::found_for(f, e, k));
        let (mut draft, check) = super::prose::draft(e, got, &hint);
        if let Some((backend, model)) = &repairer {
            p.diag.extend(super::language::repair_entry(backend, model, &p.lang, &mut draft, &p.names).await);
        }
        if check {
            notes.push(format!("[Check the draft “{}”: the public text may still tell a secret.]", clean(&e.name, 80).replace(['[', ']'], " ")));
        }
        out.push(draft);
    }
    Ok((out, notes))
}

/// The drafts of a prose answer, staged: one chip each under the text
async fn stage_prose(cfg: &Config, db: &Db, wid: i64, pid: i64, req: &Req, p: &mut Progress) -> Result<(), String> {
    let text = p.text.clone();
    let (drafts, notes) = prose_drafts(cfg, db, wid, req, p, &text).await?;
    if drafts.is_empty() { return Ok(()); }
    if !p.flush(&db.c(), true) { return Err("gone".into()); }
    let block = Value::Array(drafts.into_iter().map(Value::Object).collect()).to_string();
    let mut lines = super::drafts::stage_block(&db.c(), wid, pid, p.tid, 0, &block, super::drafts::MAX_CHAT_DRAFTS);
    lines.extend(notes);
    p.text.truncate(p.text.trim_end().len());
    p.text.push_str(&format!("\n\n{}", lines.join("\n")));
    p.dirty = true;
    Ok(())
}

/// The entity a prose take holds, for staging when the GM picks it
async fn take_draft(cfg: &Config, db: &Db, wid: i64, req: &Req, p: &mut Progress, text: &str) -> Result<Option<Map<String, Value>>, String> {
    // the take stays on screen while its details are read
    let held = std::mem::replace(&mut p.text, text.to_string());
    let made = prose_drafts(cfg, db, wid, req, p, text).await;
    p.text = held;
    Ok(made?.0.into_iter().next())
}

/// (WB-17) One non-streamed request that rewrites a broken question block as the schema says; None when the model cannot (or the result has no questions).
async fn repair_ask(backend: Option<crate::ai::Backend>, raw: &str) -> Option<super::ask::Ask> {
    let backend = backend?;
    let (model, _) = crate::ai::resolve_model(&backend, "").await;
    let schema: Value = serde_json::from_str(super::ask::ASK_SCHEMA).ok()?;
    let mut extra = Map::new();
    extra.insert("num_predict".into(), json!(REPAIR_TOKENS));
    extra.insert("_task".into(), json!("repair"));
    let out = crate::ai::generate_chat_format(&backend, &model, super::ask::REPAIR_SYSTEM, &[json!({"role": "user", "content": clean(raw, 6000)})], false, &extra, Some(&schema)).await;
    if out.starts_with("[AI ") { return None; }
    let v = super::ask::parse_lenient(&out)?;
    super::ask::normalize(&v).ok()
}

/// The repair request's output cap, in tokens
const REPAIR_TOKENS: i64 = 600;

/// The brief of a creation turn (WB-12, WB-37) and what to ask about for this kind.
fn creation_text(db: &Connection, wid: i64, pid: i64, req: &Req, asks_ok: bool, short: bool, tier: super::light::Tier) -> String {
    let hint = if req.create_kind.is_empty() { super::create_ctx::kind_hint_of(db, wid, &req.question).unwrap_or_default() } else { super::normalize_entity_kind(db, wid, &req.create_kind).unwrap_or_default() };
    let mut out = String::from("\n\n");
    out.push_str(&if short {
        super::create_ctx::brief_short(db, wid, pid, &hint, &req.question, super::create_ctx::budget_for(req.window))
    } else {
        // `short` is off for a Large model only
        super::create_ctx::brief_sized(db, wid, pid, &hint, &req.question, req.window >= super::light::WIDE_FROM, req.window, 1)
    });
    // (Pass 4) real entries the new one can be connected to
    out.push_str(&super::world_fit::connections(db, wid, pid, &req.question, tier));
    if asks_ok {
        out.push_str(&super::create_ctx::question_hints(&hint, req.out_lang.as_ref().map_or_else(|| super::tune::is_russian(&req.question), |l| l.russian())));
    }
    out
}

/// (SM-14) The last line of the prompt: the format once more, and the language. `asking`: the rules above let this turn ask first. `picture_too`: the entry
/// is followed by a picture prompt; `picture`: the answer holds a picture prompt at all.
fn closing_line(output: Output, two_step: bool, asking: bool, assumed: bool, picture_too: bool, lang: &super::language::OutLang, picture: bool) -> String {
    // (WB-22) assume mode ends with the choices that were made
    let after = if assumed { ", then the one ```nd-ask block of the choices you made, if you made any, as the rules above say" } else { "" };
    let what = match output {
        Output::Answer => "Now reply to the GM's message above".to_string(),
        Output::EntityText => format!("Now write the ```nd-text blocks{}", if asking { " (or ask first, as the rules above say)" } else { "" }),
        Output::Draft if two_step => format!("Now write the entry as plain Markdown, with no block and no JSON{}", if asking { " (or ask first, as the rules above say)" } else { "" }),
        Output::Draft => format!("Now write one ```nd-draft block and a line or two about it{}", if asking { " (or ask first, as the rules above say)" } else { "" }),
        Output::Confirm => "Now write the 3 to 5 short lines, with no block".to_string(),
        Output::Note => format!("Now write one ```nd-note block and at most one short sentence{}", if asking { " (or ask first, as the rules above say)" } else { "" }),
    };
    let then = if picture_too { " End with the picture prompt in its ```text block." } else { "" };
    format!("{what}{after}.{then} {}", lang.closing(picture))
}

// ── asking inside a turn (WB-01) ──────────────────────────────────────────────

/// How much of an undecided take the history carries when the GM writes on instead of choosing
const HISTORY_TAKE_CHARS: usize = 1500;
/// How much of one take is sent in full when the takes came with questions
const FULL_TAKE_CHARS: usize = 6000;

/// May this turn ask? Requested variants (the composer's 2-4) ask only when the GM's message wants questions or "Ask me first" is on.
fn asks_allowed(req: &Req) -> bool {
    if req.ask_mode == "never" || req.asks_left <= 0 {
        return false;
    }
    req.variants <= 1 || super::ask::wants_questions(&req.question) || req.ask_first
}

/// The text without its ask block (a closed `nd-ask` fence, else questions written as plain text when `prose`), and the questions
fn lift_ask(text: &str, prose: bool) -> (String, Option<super::ask::Ask>) {
    if let Some((pre, ask)) = super::ask::split_answer(text) {
        return (pre, Some(ask));
    }
    if prose {
        if let Some((rest, ask)) = super::ask::scan_prose_questions(text) {
            return (rest, Some(ask));
        }
    }
    (text.to_string(), None)
}

/// Save the questions of this turn and make the turn end `waiting`: the row, the message's ask and the preface.
fn park_ask(db: &Db, wid: i64, pid: i64, req: &Req, p: &mut Progress, preface: &str, ask: &super::ask::Ask) -> Result<(), String> {
    let mut grounded = ask.clone();
    super::ask::ground_options(&db.c(), wid, &mut grounded);
    let ask = &grounded;
    let confirm = ask.kind == "confirm";
    let round = if confirm { 0 } else { asks_used(&req.messages) + 1 };
    // (WB-33) the card says which round it is; later rounds are short
    let mut ask = ask.clone();
    if !confirm {
        ask.round = round;
        ask.rounds = (round - 1 + req.asks_left).max(round);
    }
    if !confirm && round >= 2 && ask.questions.len() > super::ask::LATER_ROUND_QUESTIONS && !ask.questions.iter().any(|q| q.id == "take") {
        ask.questions.truncate(super::ask::LATER_ROUND_QUESTIONS);
    }
    let ask = &ask;
    let ask_id = {
        let c = db.c();
        c.execute("INSERT INTO ai_asks (world_id, origin, project_id, chat_id, turn_id, round, status, preface, questions_json, created_at) VALUES (?1,'turn',?2,?3,?4,?5,'waiting',?6,?7,?8)",
            params![wid, pid, p.cid, p.tid, round, preface, ask.to_value().to_string(), now_secs()]).map_err(|_| "Could not save the questions".to_string())?;
        c.last_insert_rowid()
    };
    p.text = preface.to_string();
    p.ask = Some(super::ask::message_ask(ask_id, "waiting", ask));
    p.dirty = true;
    Ok(())
}

/// Every take in full (capped), for the history of a message whose takes came with questions
fn variants_full(vs: &[Value]) -> String {
    vs.iter().enumerate().map(|(i, v)| {
        let label = v.get("label").and_then(Value::as_str).unwrap_or("");
        let head = if label.is_empty() { format!("Take {}", super::ask::take_letter(i as i64 + 1)) } else { format!("Take {} — {}", super::ask::take_letter(i as i64 + 1), label) };
        format!("{head}:\n{}", v.get("content").and_then(Value::as_str).unwrap_or("").chars().take(FULL_TAKE_CHARS).collect::<String>())
    }).collect::<Vec<_>>().join("\n\n")
}

// ── variants (plan D4) ─────────────────────────────────────────────────────────

/// Slot k is sampled a little looser than the one before it, and a fixed seed walks forward. The request
/// layer beats the project and the profile, which is what makes the answers actually differ.
fn variant_sampling(s: &Map<String, Value>, base: f64, k: usize) -> Map<String, Value> {
    let mut out = s.clone();
    let t = (base + 0.15 * (k - 1) as f64).min(1.3);
    out.insert("temperature".into(), json!((t * 100.0).round() / 100.0));
    if let Some(seed) = s.get("seed").and_then(Value::as_i64) {
        out.insert("seed".into(), json!(seed + (k - 1) as i64));
    }
    out
}

/// What the model sees of an earlier answer that offered variants and was never decided: each label with
/// the opening of its text, so it does not write the same three takes again.
fn variants_note(vs: &[Value], chars: usize) -> String {
    vs.iter().enumerate().map(|(i, v)| {
        let label = v.get("label").and_then(Value::as_str).unwrap_or("");
        format!("{}: {}", if label.is_empty() { format!("Take {}", super::ask::take_letter(i as i64 + 1)) } else { label.to_string() }, v.get("content").and_then(Value::as_str).unwrap_or("").chars().take(chars).collect::<String>())
    }).collect::<Vec<_>>().join("\n\n")
}

/// What the extra requests are told, and why they must name their own approach.
fn variant_text(k: usize, n: usize, earlier: &[(String, String)], hint: &str) -> String {
    let list = earlier.iter().map(|(l, o)| format!("“{l}”: {}", o.chars().take(120).collect::<String>())).collect::<Vec<_>>().join("; ");
    let hint = if hint.is_empty() { String::new() } else { format!(" {hint}.") };
    format!("VARIANT {k} of {n}. Write a complete answer that takes a clearly different approach from the earlier variants ({list}).{hint} Start with one line \"Label: <2-5 words naming the approach>\", then the answer. Do not write nd-file blocks.")
}

/// "Label: <2-5 words>" as the model was told to open with; without it the tab is numbered.
fn take_label(text: String, n: usize) -> (String, String) {
    let trimmed = text.trim_start_matches(['\n', ' ']).to_string();
    let mut lines = trimmed.lines();
    if let Some(first) = lines.next() {
        // (SM-17) `**Label:** x`, `**Label**: x` and the like
        let marks = |s: &str| -> String { s.trim_matches(|c: char| c == '*' || c == '_' || c.is_whitespace()).to_string() };
        let first = first.trim().trim_start_matches(['*', '_', '#', '>', ' ']);
        if let Some(rest) = first.strip_prefix("Label").and_then(|r| r.trim_start_matches(['*', '_', ' ']).strip_prefix(':')) {
            let label: String = marks(rest).chars().take(60).collect();
            if !label.is_empty() {
                let body = lines.collect::<Vec<_>>().join("\n").trim().to_string();
                return (super::ask::clean_label(&label, &body), body);
            }
        }
    }
    let body = text.trim().to_string();
    (super::ask::clean_label(&format!("Variant {n}"), &body), body)
}

/// (WB-20) The entity a creation take holds: its first `nd-draft` block, lifted out of the text. Returns the text with a readable card of the entity in
/// place of the block (name, summary, body, tags, GM-only notes) and the entity itself, ready to stage; None when the take wrote no usable block.
fn lift_draft(text: &str) -> (String, Option<Map<String, Value>>) {
    let lines: Vec<&str> = text.split('\n').collect();
    let Some(start) = lines.iter().position(|l| l.trim_start().starts_with("```nd-draft")) else { return (text.to_string(), None) };
    let end = super::blocks::block_end(&lines, start).unwrap_or(lines.len());
    let item = super::drafts::items_of(&lines[start + 1..end].join("\n")).into_iter().find(|o| o.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty()));
    let rest = [&lines[..start], &lines[(end + 1).min(lines.len())..]].concat().join("\n").trim().to_string();
    match item {
        Some(o) => {
            let card = take_card(&o);
            (if rest.is_empty() { card } else { format!("{rest}\n\n{card}") }, Some(o))
        }
        None => (rest, None),
    }
}

fn take_field(o: &Map<String, Value>, k: &str) -> String {
    match o.get(k) {
        Some(Value::String(t)) => t.trim().to_string(),
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "),
        _ => String::new(),
    }
}

/// An entity as plain readable text (no markers): what a take card shows
pub(super) fn take_card(o: &Map<String, Value>) -> String {
    let mut out = format!("**{}**", take_field(o, "name"));
    let kind = take_field(o, "kind");
    if !kind.is_empty() { out.push_str(&format!(" ({kind})")); }
    for (k, label) in [("summary", ""), ("body", ""), ("tags", "Tags: "), ("aliases", "Also known as: "), ("secrets", "GM-only: ")] {
        let t = take_field(o, k);
        if !t.is_empty() { out.push_str(&format!("\n\n{label}{t}")); }
    }
    out
}

/// What the extra takes of a creation turn are told: the entity goes in one nd-draft block, with a name none of the earlier takes used
fn create_take_text(names: &[String], two_step: bool) -> String {
    let used = names.iter().filter(|n| !n.is_empty()).map(|n| format!("“{n}”")).collect::<Vec<_>>().join(", ");
    let how = if two_step { "Write one entry in the format above (`# Name` first)" } else { "Write the entity in one nd-draft block (the format above)" };
    format!(" {how}. Give it a name different from every earlier take ({used}); do not reuse a name, and make the idea itself different too.")
}

/// The n answers of one question, one request after another. The first has already been streamed into
/// `p.text`; a failed slot is kept as an error tab and the loop goes on, because the GM may want the rest.
async fn variants_sequential(cfg: &Config, db: &Db, wid: i64, pid: i64, req: &Req, p: &mut Progress, prompt: &super::compose::Layout) -> Result<(), String> {
    let sync = |p: &mut Progress, force: bool| -> Result<(), String> { if p.flush(&db.c(), force) { Ok(()) } else { Err("gone".into()) } };
    let n = req.variants.clamp(2, 4);
    let first_ms = p.started.elapsed().as_millis() as i64;
    let asks_ok = asks_allowed(req);
    let mut found: Vec<super::ask::Ask> = Vec::new();
    repair_blocks(cfg, db, wid, p, 0).await?;
    let (label, body) = take_label(std::mem::take(&mut p.text), 1);
    // (WB-01) a take may end with an ask block: it is lifted out of the take (kept when the GM wants questions, dropped otherwise, never shown as JSON)
    let (body, got) = lift_ask(&body, asks_ok);
    if let (true, Some(a)) = (asks_ok, got) { found.push(a); }
    // (WB-20) a creation take is an entity: its block becomes `draft`, its text a readable card, its tab the entity's name
    let (body, mut draft1) = if req.create { lift_draft(&body) } else { (body, None) };
    if p.two_step && draft1.is_none() {
        draft1 = take_draft(cfg, db, wid, req, p, &body).await?;
    }
    let label = match &draft1 { Some(d) => take_field(d, "name").chars().take(60).collect(), None => label };
    let mut names: Vec<String> = draft1.iter().map(|d| take_field(d, "name")).collect();
    let mut earlier: Vec<(String, String)> = vec![(label.clone(), body.chars().take(200).collect())];
    let mut v1 = json!({"n": 1, "label": label, "content": body, "sampling": super::settings::line(&variant_sampling(&req.sampling, req.variant_base, 1)), "ms": first_ms, "state": if req.create && draft1.is_none() { "error" } else { "done" }, "source": if req.create { "create" } else { "sequential" }});
    if let Some(d) = draft1 { v1["draft"] = Value::Object(d); } else if req.create { v1["error"] = json!("The take held no entity"); }
    p.variants.push(v1);
    p.variant_at = 2;
    p.dirty = true;
    p.variants_dirty = true;
    sync(p, true)?;
    for k in 2..=n {
        let started = Instant::now();
        let approach = format!("{}{}", variant_text(k, n, &earlier, req.variant_hints.get(k - 1).map(|s| s.as_str()).unwrap_or("")), if req.create { create_take_text(&names, p.two_step) } else { String::new() });
        p.text.clear();
        p.note = format!("Writing variant {k} of {n}…");
        p.phase = "writing".into();
        sync(p, true)?;
        let sampling = variant_sampling(&req.sampling, req.variant_base, k);
        let line = super::settings::line(&sampling);
        let body = body_for(&prompt.messages(&approach, ""), &prompt.system, req.level != "off", &req.level, req.preserve, &sampling);
        let error = stream_answer(cfg, db, body, p).await?;
        hold_back_blocks(req, p, 0);
        if error.is_empty() { repair_blocks(cfg, db, wid, p, 0).await?; }
        let raw = std::mem::take(&mut p.text);
        let mut draft: Option<Map<String, Value>> = None;
        let (label, content, state) = if error.is_empty() && !raw.trim().is_empty() {
            let (l, c) = take_label(raw, k);
            let (c, got) = lift_ask(&c, asks_ok);
            if let (true, Some(a)) = (asks_ok, got) { found.push(a); }
            let (c, l) = if req.create {
                let (c, mut d) = lift_draft(&c);
                if p.two_step && d.is_none() {
                    d = take_draft(cfg, db, wid, req, p, &c).await?;
                }
                let l = d.as_ref().map(|d| take_field(d, "name").chars().take(60).collect()).unwrap_or(l);
                draft = d;
                (c, l)
            } else { (c, l) };
            let st = if c.trim().is_empty() || (req.create && draft.is_none()) { "error" } else { "done" };
            (l, c, st)
        } else if error.is_empty() {
            (format!("Variant {k}"), String::new(), "error")
        } else {
            (format!("Variant {k}"), format!("⚠ {error}"), "error")
        };
        earlier.push((label.clone(), content.chars().take(200).collect()));
        names.push(draft.as_ref().map(|d| take_field(d, "name")).unwrap_or_default());
        let mut v = json!({"n": k, "label": label, "content": content, "sampling": line, "ms": started.elapsed().as_millis() as i64, "state": state, "source": if req.create { "create" } else { "sequential" }});
        if let Some(d) = draft { v["draft"] = Value::Object(d); }
        if !error.is_empty() {
            v["error"] = json!(error);
        } else if req.create && state == "error" {
            v["error"] = json!("The take held no entity");
        }
        p.variants.push(v);
        p.variant_at = k + 1;
        p.dirty = true;
        p.variants_dirty = true;
        sync(p, true)?;
    }
    if p.variants.iter().all(|v| v["state"] == json!("error")) {
        return Err("Every variant failed".into());
    }
    // until the GM chooses, the bubble shows the first take, so the answer reads without the tabs too
    p.text = p.variants.iter().find(|v| v["state"] == json!("done")).and_then(|v| v.get("content")).and_then(Value::as_str).unwrap_or_default().to_string();
    p.dirty = true;
    // one card for all the takes: the take question first, then the lifted questions without repeats
    if !found.is_empty() {
        let earlier: Vec<super::ask::Ask> = earlier_asks(&db.c(), p.cid).into_iter().map(|e| e.0).collect();
        let (mut kept, _) = super::ask::dedupe(super::ask::merge(found, super::ask::MAX_QUESTIONS - 1), &earlier);
        let _ = super::ask::quality(&mut kept, &p.lang.script_sample(&req.question));
        let kept = super::ask::answered_by_world(&db.c(), wid, kept);
        if !kept.questions.is_empty() {
            let takes: Vec<(i64, String)> = p.variants.iter().filter(|v| v["state"] == json!("done")).map(|v| (v["n"].as_i64().unwrap_or(0), v["label"].as_str().unwrap_or("").to_string())).collect();
            let ask = super::ask::with_take(kept, &takes);
            let preface = p.text.clone();
            park_ask(db, wid, pid, req, p, &preface, &ask)?;
        }
    }
    Ok(())
}

// ── the routes ─────────────────────────────────────────────────────────────────────────────────────────────────────

/// What `begin` takes besides the page's input: a continuation of a waiting turn brings its own text, extra fields for the user message, and the options of the turn it continues
#[derive(Default)]
struct Begin {
    text: Option<String>,
    user_extra: Option<Map<String, Value>>,
    req: Option<Req>,
    parent_id: i64,
    kind: &'static str,
    /// read the chat for its history, write nothing into it (a rewrite of one variant)
    no_chat: bool,
    /// the interface language of the page that asks
    page: String,
}

/// `POST /api/ai/projects/{pid}/turns`: save the question into the chat and start the turn. `{turn_id, chat_id}`.
pub(super) fn start(cfg: &Config, db: &Connection, wid: i64, pid: i64, input: &Map<String, Value>, page: &str) -> Response<Body> {
    begin(cfg, db, wid, pid, input, Begin { page: page.to_string(), ..Default::default() })
}

/// Was the last finished answer an image prompt? Then "now for Flux" goes on from it.
fn history_has_guide(msgs: &[Value]) -> bool {
    msgs.iter().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("assistant")).is_some_and(|m| m.get("image_guide").is_some())
}

/// Save the user's message into the chat and run a turn for it (`start`, and the answer to a question)
fn begin(cfg: &Config, db: &Connection, wid: i64, pid: i64, input: &Map<String, Value>, a: Begin) -> Response<Body> {
    if !project_exists(db, wid, pid) {
        return detail(StatusCode::NOT_FOUND, "No such project in this world");
    }
    if !ensure_table(db) {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the turns table");
    }
    let key = clean(input.get("client_key").and_then(Value::as_str).unwrap_or(""), 64);
    if !key.is_empty() {
        // the same question sent again (a retry after the connection dropped): the turn it already started
        if let Some((tid, cid)) = db.query_row("SELECT id, chat_id FROM ai_chat_turns WHERE project_id=?1 AND client_key=?2", params![pid, key], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).optional().ok().flatten() {
            return reply(StatusCode::OK, &json!({"ok": true, "turn_id": tid, "chat_id": cid, "resumed": true}));
        }
    }
    let base = a.req.clone();
    // a new answer takes what the request leaves out from the project's remembered choices (a continued answer keeps its own options)
    let filled;
    let input = if base.is_none() {
        let earlier = input.get("continue_of").and_then(Value::as_i64)
            .and_then(|t| db.query_row("SELECT req_json FROM ai_chat_turns WHERE id=?1 AND project_id=?2 AND world_id=?3", params![t, pid, wid], |r| r.get::<_, String>(0)).ok())
            .and_then(|j| serde_json::from_str::<Req>(&j).ok())
            .map(|r| r.choices())
            .unwrap_or_default();
        filled = super::settings::remembered(db, wid, pid, input, &earlier);
        &filled
    } else {
        input
    };
    let over = match super::language::override_of(input) { Ok(o) => o, Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, &e) };
    let page = if a.page.is_empty() { "en".to_string() } else { a.page.clone() };
    let level = if let Some(b) = &base { b.level.clone() } else { let l = clean(input.get("think").and_then(Value::as_str).unwrap_or("off"), 24); if l.is_empty() || l.eq_ignore_ascii_case("none") { "off".to_string() } else { l } }; // `none` is Off, never a level
    // a level saved for another model runs as this model's nearest one (higher on a tie); a list nobody stated ("default") is only a guess, so it changes nothing
    let level = match super::settings::backend_for(db, wid, pid) {
        Some(b) if base.is_none() && level != "off" => {
            let (levels, source) = super::model_levels_from(&b, &b.model);
            match super::Think::level(&level, &levels) { Some(t) if source != "default" && t.on => t.effort, _ => level }
        }
        _ => level,
    };
    let tier = match input.get("tier").and_then(Value::as_str) { Some(t @ ("off" | "low" | "medium" | "high")) => t.to_string(), _ => if level == "off" { "off".into() } else { "medium".into() } };
    let regenerate = input.get("regenerate").and_then(Value::as_bool).unwrap_or(false);
    let look = input.get("look").and_then(Value::as_str).unwrap_or("").to_string();
    if !look.is_empty() && !super::entity_pictures::SETTINGS.contains(&look.as_str()) {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, "look must be auto, tagged or off");
    }
    let flag = |k: &str| input.get(k).and_then(Value::as_bool).unwrap_or(false);
    let mut text = a.text.clone().unwrap_or_else(|| clean(input.get("text").and_then(Value::as_str).unwrap_or(""), 60000));
    let attachments = kept_attachments(input.get("attachments"));
    if !regenerate && text.is_empty() && attachments.is_empty() {
        return detail(StatusCode::BAD_REQUEST, "Write a question first");
    }
    if text.is_empty() {
        text = "Look at what I attached and tell me what matters for this world.".into();
    }
    let template = clean(input.get("system_template").and_then(Value::as_str).unwrap_or(""), 40000);
    let window = input.get("window").and_then(Value::as_i64).unwrap_or(0).clamp(0, 4_000_000);
    let chat_id = input.get("chat_id").and_then(Value::as_i64).filter(|n| *n > 0);

    let mut prior_sampling: Option<Value> = input.get("sampling").filter(|v| !v.is_null()).cloned();
    if let Some(v) = &prior_sampling {
        if let Err(e) = super::settings::validate(v) { return detail(StatusCode::UNPROCESSABLE_ENTITY, &e); }
    }
    let ask_cfg = super::settings::project_ask(db, wid, pid);
    let script_followup = input.get("script_followup").and_then(Value::as_bool).unwrap_or_else(|| super::settings::project_followup(db, wid, pid));
    let _ = db.execute_batch("BEGIN IMMEDIATE");
    let made = (|| -> Result<(i64, i64, Req), (StatusCode, &'static str)> {
        let mut msgs = match chat_id {
            Some(cid) => chat_messages(db, wid, pid, cid).ok_or((StatusCode::NOT_FOUND, "No such chat"))?,
            None => vec![],
        };
        if let Some(cid) = chat_id {
            let running: Vec<i64> = db.prepare("SELECT id FROM ai_chat_turns WHERE chat_id=?1 AND status='running'").and_then(|mut s| s.query_map(params![cid], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
            for t in running {
                if alive(db, t) {
                    return Err((StatusCode::CONFLICT, "An answer is already being written in this chat: wait for it, or stop it first"));
                }
                // its server went away without finishing it: it is over
                let _ = db.execute("UPDATE ai_chat_turns SET status='interrupted', error='Stopped by a server restart.' WHERE id=?1 AND status='running'", params![t]);
            }
        }
        // a new message while a question waits: the question is dropped (the model still sees it in the history), the card is greyed out
        if a.parent_id == 0 {
            for m in msgs.iter_mut() {
                if m.get("state").and_then(Value::as_str) == Some("waiting") {
                    m["state"] = json!("superseded");
                    if let Some(ask) = m.get_mut("ask").and_then(Value::as_object_mut) { ask.insert("status".into(), json!("superseded")); }
                    if let Some(t) = m.get("turn").and_then(Value::as_i64) {
                        let _ = db.execute("UPDATE ai_asks SET status='superseded' WHERE turn_id=?1 AND status='waiting'", params![t]);
                        let _ = db.execute("UPDATE ai_chat_turns SET status='superseded', updated_at=?1 WHERE id=?2 AND status='waiting'", params![now_secs(), t]);
                    }
                }
            }
        }
        // an answer left "running" in the chat by a turn that is no longer running is an interrupted one
        for m in msgs.iter_mut() {
            if m.get("state").and_then(Value::as_str) == Some("running") {
                m["state"] = json!("interrupted");
            }
        }
        if regenerate {
            let n = msgs.len();
            if n < 2 || msgs[n - 1].get("role").and_then(Value::as_str) != Some("assistant") || msgs[n - 2].get("role").and_then(Value::as_str) != Some("user") {
                return Err((StatusCode::BAD_REQUEST, "There is no answer to ask again"));
            }
            // asking again keeps the sampling the answer had, unless this request brings its own
            if prior_sampling.is_none() { prior_sampling = msgs[n - 1].get("sampling_opts").cloned(); }
            // (WB-12) the drafts the discarded answer staged and nobody touched are discarded with it
            if let Some(old) = msgs[n - 1].get("turn").and_then(Value::as_i64) {
                let _ = db.execute("UPDATE ai_project_changes SET status='discarded', updated_at=?1 WHERE project_id=?2 AND world_id=?3 AND status='draft' AND operation_id LIKE ?4", params![now_secs(), pid, wid, format!("chat-{old}-%")]);
            }
            msgs.pop();
            text = msgs[n - 2].get("content").and_then(Value::as_str).unwrap_or("").to_string();
        } else {
            let mut u = json!({"role": "user", "content": text});
            if !attachments.is_empty() {
                u["attachments"] = json!(attachments);
            }
            for (k, v) in a.user_extra.iter().flatten() {
                u[k] = v.clone();
            }
            msgs.push(u);
        }
        let mut one_off = Map::new();
        one_off.insert("sampling".into(), prior_sampling.clone().unwrap_or(Value::Null));
        let sampling = super::settings::explicit(db, wid, pid, &one_off);
        let effective = match super::settings::backend_for(db, wid, pid) {
            Some(b) if base.is_none() => {
                let project = super::settings::project_sampling(db, wid, pid);
                let one = super::settings::validate(prior_sampling.as_ref().unwrap_or(&Value::Null)).unwrap_or_default();
                super::settings::effective(&b, &b.model, level != "off", &one, &project)
            }
            _ => Map::new(),
        };
        // a continuation is sampled as the turn it continues was
        let sampling_line = match &base {
            Some(b) => b.sampling_line.clone(),
            None if effective.is_empty() => String::new(),
            None => super::settings::line(&effective),
        };
        // extra variants rise from the temperature that is really in force (D4): what this request or the
        // project set, else what the effective layers give, else a plain 0.7
        let variant_base = sampling.get("temperature").and_then(Value::as_f64)
            .or_else(|| effective.get("temperature").and_then(Value::as_f64))
            .unwrap_or(0.7);
        let now = now_secs();
        // a continuation rewrites one answer, it does not start a new set of variants
        let variants = match &base { Some(b) => b.variants, None => input.get("variants").and_then(Value::as_i64).unwrap_or(ask_cfg.variants).clamp(1, 4) as usize };
        let variant_hints: Vec<String> = match &base {
            Some(b) => b.variant_hints.clone(),
            None => input.get("variant_hints").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(|s| clean(s, 60)).filter(|s| !s.is_empty()).take(4).collect()).unwrap_or_default(),
        };
        let sampling = match &base { Some(b) => b.sampling.clone(), None => sampling };
        let sampling_json = json!({"line": sampling_line, "opts": sampling}).to_string();
        let kind = if a.kind.is_empty() { "answer" } else { a.kind };
        db.execute("INSERT INTO ai_chat_turns (world_id, project_id, chat_id, client_key, status, phase, note, think, created_at, updated_at, sampling_json, parent_id, kind) VALUES (?1,?2,?3,?4,'running','sources','Looking through the sources…',?5,?6,?6,?7,?8,?9)", params![wid, pid, chat_id.unwrap_or(0), key, level, now, sampling_json, a.parent_id, kind]).map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Could not start the turn"))?;
        let tid = db.last_insert_rowid();
        let history = msgs.clone();
        // "Ask me first" is the GM's own choice for this message: it asks even where the project says never or assume, or has no rounds left
        let ticked = base.is_none() && flag("ask_first");
        let asks_left = (ask_cfg.max_asks - asks_used(&history)).max(i64::from(ticked));
        let cid = if a.no_chat {
            // a rewrite of one variant: the chat is only read, for the history this answer needs
            chat_id.unwrap_or(0)
        } else {
        msgs.push(json!({"role": "assistant", "content": "", "citations": [], "think": level, "turn": tid, "state": "running"}));
        // a heavy chat is compacted (old messages lose their bulk, never their text) before anything is refused
        if nd_render::py_dumps_compact(&Value::Array(msgs.clone())).len() > CHAT_SOFT {
            compact_chat(&mut msgs, KEEP_RECENT, false);
        }
        if nd_render::py_dumps_compact(&Value::Array(msgs.clone())).len() > CHAT_MAX {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "This chat is too long to continue. Compact the old messages, or start a new chat with a summary."));
        }
        match chat_id {
            Some(cid) => {
                if !store_chat(db, cid, &msgs) { return Err((StatusCode::NOT_FOUND, "No such chat")); }
                cid
            }
            None => {
                let title = clean(&text, 80).replace('\n', " ");
                db.execute("INSERT INTO ai_project_chats (world_id, project_id, title, messages_json, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?5)", params![wid, pid, title, nd_render::py_dumps_compact(&Value::Array(msgs)), now]).map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Could not save the chat"))?;
                db.last_insert_rowid()
            }
        }
        };
        let _ = db.execute("UPDATE ai_chat_turns SET chat_id=?1 WHERE id=?2", params![cid, tid]);
        // (SM-12) the one format of this answer
        let create_flag = input.get("create").and_then(Value::as_bool);
        let paste_flag = input.get("paste_ready").and_then(Value::as_bool);
        let asks_to_create = super::create_ctx::is_creation_request(&text);
        // a prompt for a picture model, a picture, a file: not an entry, whatever the switches say
        // an image prompt: the guide of the model named, picked or picked before (a continuation keeps the one it had)
        let image = match &base {
            Some(b) => b.image.clone(),
            None => super::image_guides::decide(&super::image_guides::Ask {
                text: &text,
                mode: flag("image_mode"),
                picker: input.get("image_model").and_then(Value::as_str).unwrap_or(""),
                last: &super::settings::project_image_last(db, wid, pid),
                follows: history_has_guide(&history),
            }, &super::image_guides::all(db)),
        };
        let prompt = image.is_some() || super::create_ctx::wants_a_prompt(&text);
        let other = image.is_some() || super::create_ctx::wants_other_product(&text);
        // with the 🖼 switch on, ✨ Create and "Write as entity text" still count: the answer is the entry, then the picture prompt. A message that only asks
        // for a prompt stays a prompt, whatever those switches say.
        let image_on = flag("image_mode") && image.is_some();
        let (create_flag, paste_flag) = if prompt { (Some(image_on && create_flag == Some(true)), Some(image_on && paste_flag == Some(true))) } else { (create_flag, paste_flag) };
        let asks_to_create = asks_to_create && !other;
        // (notes.rs) a message that asks for a note gets one, whatever the switches say: "add a note to the Iron Guild" is not a new faction
        let note = !prompt && super::notes::wants_note(&text);
        let (create_flag, paste_flag, asks_to_create) = if note { (Some(false), Some(false), false) } else { (create_flag, paste_flag, asks_to_create) };
        let output = choose_output(paste_flag, create_flag, super::paste::wants_entity_text(&text) && !prompt && !note, !other && !note && (ask_cfg.mode == "creation" || asks_to_create), &text);
        let output = if note { Output::Note } else { output };
        let mode_only = output == Output::Draft && create_flag.is_none() && !asks_to_create;
        let req = if let Some(b) = &base {
            Req { messages: history, question: text.clone(), asks_left, ask_first: false, ask_mode: ask_cfg.mode.clone(), inline_variants: ask_cfg.inline, image: image.clone(), ..b.clone() }
        } else {
            // (OD-3) ✨ Create answers at once and lists what it assumed, unless "Ask me first" (or the project asks before creating) was chosen
            let creating = create_flag.unwrap_or_else(|| !other && (ask_cfg.mode == "creation" || asks_to_create));
            let variants = if note { 1 } else { variants };
            let mode = if creating && !ticked && ask_cfg.mode == "when_needed" && variants <= 1 { "assume".to_string() } else if ticked && matches!(ask_cfg.mode.as_str(), "never" | "assume") { "when_needed".to_string() } else { ask_cfg.mode.clone() };
            Req { messages: history, question: text.clone(), level: level.clone(), tier, native: flag("native") || super::settings::backend_for(db, wid, pid).is_some_and(|b| crate::model_profile::active(&b.per_model, &b.model).is_some_and(|p| p.native_reasoning())), extra_passes: flag("extra_passes"), length_cap: false, preserve: flag("preserve"), deep: flag("deep"), web: flag("web"), web_lang: clean(input.get("web_lang").and_then(Value::as_str).unwrap_or(""), 5).to_lowercase(), window, template, add_files: flag("add_files_to_sources") || flag("add_to_project"), script_followup, sampling, sampling_line,
            ask_mode: mode, asks_left, ask_first: flag("ask_first"), paste_ready: output == Output::EntityText,
            paste_format: input.get("paste_format").and_then(Value::as_str).filter(|f| super::paste::FORMATS.contains(f)).unwrap_or(super::paste::FORMAT_STRUCTURED).to_string(),
            paste_kind: clean(input.get("paste_kind").and_then(Value::as_str).unwrap_or(""), 40).to_lowercase(),
            creativity: super::tune::creativity_of(input.get("creativity").and_then(Value::as_str)).to_string(),
                light: input.get("light").and_then(Value::as_str).unwrap_or("auto").to_string(),
            length_words: super::tune::clamp_words(input.get("length_words").and_then(Value::as_i64).unwrap_or(0)),
            create: output == Output::Draft, create_kind: clean(input.get("create_kind").and_then(Value::as_str).unwrap_or(""), 40).to_lowercase(), confirm: false, mode_only, inline_variants: ask_cfg.inline, variants, variant_hints, variant_base, regen_of: 0, regen_slot: 0, regen_label: String::new(), image, primary: vec![], mentioned: vec![], not_these: vec![], look: look.clone(), out_lang: None,
            note, note_shown: note && super::notes::wants_players(&text), author: input.get("_actor").and_then(Value::as_i64).unwrap_or(0) } };
        let mut req = req;
        // (Pass 1b) a new answer (and a regenerated one) takes the current choice; one that continues an answer keeps that answer's language
        if base.is_none() {
            let continued = input.get("continue_of").and_then(Value::as_i64).and_then(|t| db.query_row("SELECT req_json FROM ai_chat_turns WHERE id=?1 AND project_id=?2 AND world_id=?3", params![t, pid, wid], |r| r.get::<_, String>(0)).ok()).and_then(|j| serde_json::from_str::<Req>(&j).ok()).and_then(|r| r.out_lang);
            req.out_lang = Some(continued.unwrap_or_else(|| {
                let names = super::language::known_names(db, wid);
                // a short message ("yes, go on") says nothing about its language: the GM's earlier messages do
                let said: Vec<&str> = std::iter::once(req.question.as_str()).chain(req.messages.iter().rev().filter(|m| m["role"] == "user").skip(1).take(3).filter_map(|m| m["content"].as_str())).collect();
                let setting = super::settings::output_language(db, wid, pid).unwrap_or_else(|| "auto".into());
                let mut found = super::language::resolve(&setting, over.as_deref(), &req.question, &page, &names);
                for earlier in said.iter().skip(1) {
                    if found.named() { break; }
                    found = super::language::resolve(&setting, over.as_deref(), earlier, &page, &names);
                }
                found
            }));
        }
        // the tagged entities: what this message brings (saved with the chat), else what the chat has
        req.primary = match super::primary::ids_of(input.get("primary")) {
            Some(ids) => {
                if !super::primary::all_here(db, wid, &ids) { return Err((StatusCode::NOT_FOUND, "No such entry in this world")); }
                super::primary::save(db, wid, pid, cid, &ids);
                ids
            }
            None => super::primary::saved(db, wid, pid, cid),
        };
        // the entries the message names are read as well; an answer that continues one keeps those it had
        req.not_these = super::focus::chat_skips(db, wid, pid, cid);
        let mut skip = req.not_these.clone();
        skip.extend(&req.primary);
        let mut named = std::mem::take(&mut req.mentioned);
        named.extend(super::focus::named(db, wid, &req.question, &skip));
        for id in named {
            if !skip.contains(&id) && !req.mentioned.contains(&id) && req.mentioned.len() < super::focus::MAX_NAMED {
                req.mentioned.push(id);
            }
        }
        // (WB-42) the creativity level nudges the temperature, below what the GM set (an explicit temperature is never changed); a length target sets the output budget
        if base.is_none() && (req.paste_ready || req.create) {
            if !req.sampling.contains_key("temperature") {
                if let Some(t) = super::tune::nudged_temperature(&req.creativity, effective.get("temperature").and_then(Value::as_f64).unwrap_or(0.7)) {
                    req.sampling.insert("temperature".into(), json!(t));
                    req.variant_base = t;
                }
            }
            if req.length_words > 0 && !req.sampling.contains_key("num_predict") {
                let tier = super::settings::backend_for(db, wid, pid).map_or(super::light::Tier::Large, |b| super::light::caps_for(&b, &b.model, Some(&req.light), req.window).tier);
                let russian = req.out_lang.as_ref().map_or_else(|| super::tune::is_russian(&req.question), |l| l.russian());
                let est = super::tune::estimate(req.length_words, russian, req.window, 0, &req.level, tier);
                req.sampling.insert("num_predict".into(), json!(est.answer_tokens));
                req.length_cap = true;
            }
        }
        let _ = db.execute("UPDATE ai_chat_turns SET req_json=?1 WHERE id=?2", params![serde_json::to_string(&req).unwrap_or_default(), tid]);
        // what this answer is really being written with, shown under the question it belongs to
        if base.is_none() && !regenerate && !a.no_chat {
            if let Some(mut saved) = chat_messages(db, wid, pid, cid) {
                if let Some(question) = saved.iter_mut().rev().find(|m| m["role"] == "user") {
                    question["used"] = req.used(super::settings::project_prefs(db, wid, pid).len());
                    store_chat(db, cid, &saved);
                }
            }
        }
        Ok((tid, cid, req))
    })();
    match made {
        Err((status, msg)) => {
            let _ = db.execute_batch("ROLLBACK");
            if status == StatusCode::PAYLOAD_TOO_LARGE { return reply(status, &json!({"detail": msg, "code": "chat_too_long"})); }
            detail(status, msg)
        }
        Ok((tid, cid, req)) => {
            let _ = db.execute_batch("COMMIT");
            let _ = db.execute("DELETE FROM ai_chat_turns WHERE status NOT IN ('running','waiting') AND updated_at < ?1", params![now_secs() - 14 * 86400]);
            let Ok(handle) = tokio::runtime::Handle::try_current() else {
                let _ = db.execute("UPDATE ai_chat_turns SET status='error', error='The server could not start the turn' WHERE id=?1", params![tid]);
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the turn");
            };
            let cfg = cfg.clone();
            let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
            // (LM-11) background jobs stand aside from here until the turn's task ends
            let chat = super::priority::chat_turn(&cfg.db_path);
            let task = handle.spawn(async move {
                let _chat = chat;
                run_turn(cfg, wid, pid, tid, cid, req).await
            });
            reg.insert(key_of(db, tid), task.abort_handle());
            drop(reg);
            reply(StatusCode::OK, &json!({"ok": true, "turn_id": tid, "chat_id": cid}))
        }
    }
}

struct Row {
    id: i64,
    chat_id: i64,
    status: String,
    phase: String,
    note: String,
    text: String,
    notes: String,
    cites: Vec<Value>,
    think: String,
    error: String,
    ms: i64,
    created_at: i64,
    sampling: Value,
    /// the questions this turn stopped on (`{id, status, questions, reason}`), when it has any
    ask: Option<Value>,
    /// the answers written for one question (`{n, label, content, …}`), when there are several
    variants: Vec<Value>,
    /// (QC-1) why the questions of the answer were not, or only partly, a card
    diag: Vec<String>,
    tier_note: String,
    speed_note: String,
    style_note: String,
    /// the request as it was saved: the image guide is read from it
    image: Option<super::image_guides::Pick>,
    primary: Value,
    pictures: Value,
    web: Value,
    lang: Value,
}

/// the sampling line and the explicit options kept with an answer, put on its message
fn with_sampling(mut m: Value, s: &Value) -> Value {
    if let Some(l) = s.get("line").and_then(Value::as_str).filter(|l| !l.is_empty()) { m["sampling"] = json!(l); }
    if let Some(o) = s.get("opts").filter(|o| o.as_object().is_some_and(|o| !o.is_empty())) { m["sampling_opts"] = o.clone(); }
    m
}

/// The saved questions with the id and the status they have now
fn ask_value(db: &Connection, ask_id: i64) -> Option<Value> {
    if ask_id <= 0 {
        return None;
    }
    let (q, status, answers, round): (String, String, String, i64) = db.query_row("SELECT questions_json, status, answers_json, round FROM ai_asks WHERE id=?1", params![ask_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional().ok().flatten()?;
    let ask = super::ask::Ask::from_value(&serde_json::from_str::<Value>(&q).ok()?)?;
    let mut v = super::ask::message_ask(ask_id, &status, &ask);
    if round == 0 && ask.kind != "confirm" { v["assumed"] = json!(true); }
    if let Ok(a) = serde_json::from_str::<Value>(&answers) {
        v["answers"] = a;
    }
    Some(v)
}

fn load(db: &Connection, wid: i64, pid: i64, tid: i64) -> Option<Row> {
    db.query_row(
        "SELECT id, chat_id, status, phase, note, text, notes, citations_json, think, error, ms, created_at, sampling_json, ask_id, variants_json, diag_json, tier_note, speed_note, req_json, primary_json, style_note, web_json, lang_json, pictures_json FROM ai_chat_turns WHERE id=?1 AND project_id=?2 AND world_id=?3",
        params![tid, pid, wid],
        |r| Ok(Row { id: r.get(0)?, chat_id: r.get(1)?, status: r.get(2)?, phase: r.get(3)?, note: r.get(4)?, text: r.get(5)?, notes: r.get(6)?, cites: serde_json::from_str::<Value>(&r.get::<_, String>(7)?).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default(), think: r.get(8)?, error: r.get(9)?, ms: r.get(10)?, created_at: r.get(11)?, sampling: serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or(Value::Null), ask: ask_value(db, r.get(13)?), variants: serde_json::from_str::<Value>(&r.get::<_, String>(14)?).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default(), diag: serde_json::from_str::<Vec<String>>(&r.get::<_, String>(15)?).unwrap_or_default(), tier_note: r.get(16)?, speed_note: r.get(17)?, style_note: r.get(20)?, image: serde_json::from_str::<Value>(&r.get::<_, String>(18).unwrap_or_default()).ok().and_then(|v| serde_json::from_value(v["image"].clone()).ok()), primary: serde_json::from_str(&r.get::<_, String>(19).unwrap_or_default()).unwrap_or(Value::Null), web: serde_json::from_str(&r.get::<_, String>(21).unwrap_or_default()).unwrap_or(Value::Null), lang: serde_json::from_str(&r.get::<_, String>(22).unwrap_or_default()).unwrap_or(Value::Null), pictures: serde_json::from_str(&r.get::<_, String>(23).unwrap_or_default()).unwrap_or(Value::Null) }),
    ).optional().ok().flatten()
}

fn view(row: &Row, from: usize, known_cites: usize, known_notes: usize, known_variants: usize) -> Value {
    let total = row.text.chars().count();
    let (from, reset) = if from > total { (0, true) } else { (from, false) };
    let delta: String = if from == 0 { row.text.clone() } else { row.text.chars().skip(from).collect() };
    let running = row.status == "running";
    let mut v = json!({
        "ok": true, "id": row.id, "chat_id": row.chat_id, "status": row.status, "phase": row.phase, "note": row.note,
        "offset": total, "from": from, "reset": reset, "text": delta, "think": row.think, "error": row.error,
        "elapsed_ms": if running { (now_secs() - row.created_at).max(0) * 1000 } else { row.ms }, "ms": row.ms,
        "variant_at": row.variants.len() + usize::from(running && !row.variants.is_empty()),
    });
    if row.cites.len() != known_cites || !running {
        v["citations"] = json!(row.cites);
    }
    if row.notes.chars().count() != known_notes {
        v["notes"] = json!(row.notes);
    }
    // the finished tabs are sent when they appeared, not with every second's poll
    if row.variants.len() != known_variants || !running {
        v["variants"] = json!(row.variants);
    }
    if !running {
        let mut m = json!({"role": "assistant", "content": row.text, "citations": row.cites, "think": row.think, "ms": row.ms, "turn": row.id, "state": row.status});
        if !row.notes.is_empty() { m["notes"] = json!(row.notes); }
        if !row.diag.is_empty() { m["ask_diag"] = json!(row.diag); }
        if !row.tier_note.is_empty() { m["model_tier"] = json!(row.tier_note); }
        if !row.speed_note.is_empty() { m["speed"] = json!(row.speed_note); }
        if let Some(pick) = &row.image { m["image_guide"] = json!(pick); }
        if !row.style_note.is_empty() { m["style_guide"] = json!(row.style_note); }
        if !row.primary.is_null() { m["primary"] = row.primary.clone(); }
        if !row.pictures.is_null() { m["pictures"] = row.pictures.clone(); }
        if !row.web.is_null() { m["web"] = row.web.clone(); }
        crate::sources::describe(&mut m, &row.text, &row.cites);
        if !row.lang["out_lang"].is_null() { m["out_lang"] = row.lang["out_lang"].clone(); }
        if !row.lang["drift"].is_null() { m["drift"] = row.lang["drift"].clone(); }
        if !row.error.is_empty() {
            m["error"] = json!(row.error);
            m["content"] = json!(if row.text.is_empty() { format!("⚠ {}", row.error) } else { format!("{}\n\n⚠ {}", row.text, row.error) });
        }
        if let Some(a) = &row.ask {
            m["ask"] = a.clone();
            m["ask_id"] = a.get("id").cloned().unwrap_or(json!(0));
            v["ask"] = a.clone();
        }
        if !row.variants.is_empty() {
            m["variants"] = json!(row.variants);
            m["chosen"] = Value::Null;
        }
        v["message"] = with_sampling(m, &row.sampling);
    }
    v
}

/// `GET /api/ai/projects/{pid}/turns/{tid}?from=N&cites=K&notes=L`: the state of a turn and the text written after offset N (what the page already has: N characters, K citations, L characters of notes)
pub(super) fn get(db: &Connection, wid: i64, pid: i64, tid: i64, uri: &Uri) -> Response<Body> {
    let n = |k: &str| crate::pages::query_param(uri, k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    let Some(row) = load(db, wid, pid, tid) else { return detail(StatusCode::NOT_FOUND, "No such turn") };
    // a turn that says "running" but whose task is gone (the server restarted since, and the sweep has not run) is over
    if row.status == "running" && !alive(db, tid) {
        let _ = db.execute("UPDATE ai_chat_turns SET status='interrupted', error='Stopped by a server restart.' WHERE id=?1 AND status='running'", params![tid]);
        sweep_one(db, tid);
        if let Some(row) = load(db, wid, pid, tid) {
            return reply(StatusCode::OK, &view(&row, n("from"), n("cites"), n("notes"), n("variants")));
        }
    }
    reply(StatusCode::OK, &view(&row, n("from"), n("cites"), n("notes"), n("variants")))
}

/// `POST /api/ai/projects/{pid}/turns/{tid}/cancel`: stop the turn (and the model call at Studio); what was written so far stays in the chat
pub(super) fn cancel(db: &Connection, wid: i64, pid: i64, tid: i64) -> Response<Body> {
    let Some(row) = load(db, wid, pid, tid) else { return detail(StatusCode::NOT_FOUND, "No such turn") };
    // Stop on a turn that waits for an answer: nobody will answer now, the card is greyed out
    if row.status == "waiting" {
        let _ = db.execute("UPDATE ai_chat_turns SET status='cancelled', updated_at=?1 WHERE id=?2 AND status='waiting'", params![now_secs(), tid]);
        let _ = db.execute("UPDATE ai_asks SET status='cancelled' WHERE turn_id=?1 AND status='waiting'", params![tid]);
        mark_message(db, row.chat_id, tid, "cancelled", "cancelled", None);
        return match load(db, wid, pid, tid) { Some(row) => reply(StatusCode::OK, &view(&row, 0, 0, 0, 0)), None => detail(StatusCode::NOT_FOUND, "No such turn") };
    }

    if row.status != "running" {
        return reply(StatusCode::OK, &view(&row, 0, 0, 0, 0));
    }
    if let Some(h) = registry().lock().ok().and_then(|mut r| r.remove(&key_of(db, tid))) {
        h.abort();
    }
    let _ = db.execute_batch("BEGIN IMMEDIATE");
    let ms = ((now_secs() - row.created_at).max(0)) * 1000;
    let changed = db.execute("UPDATE ai_chat_turns SET status='cancelled', note='', ms=?1, updated_at=?2 WHERE id=?3 AND status='running'", params![ms, now_secs(), tid]).unwrap_or(0);
    if changed > 0 {
        // what was written so far is kept; nothing written is no answer at all
        let msg = if row.text.is_empty() { None } else {
            let mut m = json!({"role": "assistant", "content": row.text, "citations": row.cites, "think": row.think, "ms": ms, "turn": tid, "state": "cancelled"});
            if !row.notes.is_empty() { m["notes"] = json!(row.notes); }
            crate::sources::describe(&mut m, &row.text, &row.cites);
            Some(with_sampling(m, &row.sampling))
        };
        put_message(db, row.chat_id, tid, msg);
    }
    let _ = db.execute_batch("COMMIT");
    match load(db, wid, pid, tid) {
        Some(row) => reply(StatusCode::OK, &view(&row, 0, 0, 0, 0)),
        None => detail(StatusCode::NOT_FOUND, "No such turn"),
    }
}

/// Resume an interrupted Chat turn with the saved request and partial answer. The GM triggers this;
/// a server restart never starts another model call without confirmation.
pub(super) fn resume(cfg: &Config, db: &Connection, wid: i64, pid: i64, tid: i64, input: &Map<String, Value>) -> Response<Body> {
    let Some(row) = load(db, wid, pid, tid) else {
        return detail(StatusCode::NOT_FOUND, "No such turn");
    };
    if row.status != "interrupted" {
        return detail(StatusCode::CONFLICT, "Only an interrupted Chat turn can be resumed");
    }
    let Some(req): Option<Req> = db
        .query_row(
            "SELECT req_json FROM ai_chat_turns WHERE id=?1 AND project_id=?2 AND world_id=?3",
            params![tid, pid, wid],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    else {
        return detail(StatusCode::CONFLICT, "The saved request cannot be resumed");
    };
    let text = if row.text.is_empty() {
        "Continue the answer that the server restart interrupted. Begin from the original question.".to_string()
    } else {
        "Continue the interrupted answer. Keep its wording, do not repeat the saved partial, and finish a cut-off sentence first.".to_string()
    };
    let fallback = format!("resume-{tid}");
    let key = clean(input.get("client_key").and_then(Value::as_str).unwrap_or(&fallback), 64);
    let key = if key.is_empty() { fallback } else { key };
    let mut next = Map::new();
    next.insert("chat_id".into(), json!(row.chat_id));
    next.insert("client_key".into(), json!(key));
    begin(
        cfg,
        db,
        wid,
        pid,
        &next,
        Begin {
            text: Some(text),
            req: Some(req),
            parent_id: tid,
            kind: "resume",
            ..Default::default()
        },
    )
}

/// The saved message of turn `tid` gets a new state and its card a new status (and the answers it was given)
fn mark_message(db: &Connection, cid: i64, tid: i64, state: &str, ask_status: &str, answers: Option<&Value>) {
    let Some(mut msgs) = db.query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1", params![cid], |r| r.get::<_, String>(0)).optional().ok().flatten().and_then(|raw| serde_json::from_str::<Value>(&raw).ok()).and_then(|v| v.as_array().cloned()) else { return };
    if let Some(m) = msgs.iter_mut().find(|m| m.get("turn").and_then(Value::as_i64) == Some(tid)) {
        m["state"] = json!(state);
        if let Some(ask) = m.get_mut("ask").and_then(Value::as_object_mut) {
            ask.insert("status".into(), json!(ask_status));
            if let Some(a) = answers { ask.insert("answers".into(), a.clone()); }
        }
        store_chat(db, cid, &msgs);
    }
}

/// `POST /api/ai/projects/{pid}/turns/{tid}/answer` (`skip` false) or `.../skip`: the GM answers the questions a turn stopped on, and the chat goes on in a new turn
/// that continues it (same options, the answers as the next message). `{ok, turn_id, chat_id}`.
fn settle_answer_intent(db: &Connection, tid: i64) -> bool {
    let Some((ask_id, blob)) = db
        .query_row(
            "SELECT id, answers_json FROM ai_asks WHERE turn_id=?1 AND status='answering'",
            params![tid],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .ok()
        .flatten()
    else {
        return false;
    };
    let intent = serde_json::from_str::<Value>(&blob).unwrap_or(Value::Null);
    let Some(status) = intent["answer_status"].as_str().filter(|s| *s == "answered" || *s == "skipped") else { return false };
    let answers = intent.get("answers").cloned().unwrap_or(json!({}));
    let chat_id = db
        .query_row("SELECT chat_id FROM ai_chat_turns WHERE id=?1", params![tid], |r| r.get::<_, i64>(0))
        .unwrap_or(0);
    let changed = db
        .execute(
            "UPDATE ai_asks SET status=?1,answers_json=?2 WHERE id=?3 AND status='answering'",
            params![status, answers.to_string(), ask_id],
        )
        .unwrap_or(0);
    if changed == 0 {
        return false;
    }
    let _ = db.execute(
        "UPDATE ai_chat_turns SET status='answered',updated_at=?1 WHERE id=?2",
        params![now_secs(), tid],
    );
    mark_message(db, chat_id, tid, "answered", status, Some(&answers));
    true
}

pub(super) fn answer(cfg: &Config, db: &Connection, wid: i64, pid: i64, tid: i64, user_id: i64, input: &Map<String, Value>, skip: bool) -> Response<Body> {
    if !ensure_table(db) {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the turns table");
    }
    let Some(row) = load(db, wid, pid, tid) else { return detail(StatusCode::NOT_FOUND, "No such turn") };
    let key = clean(input.get("client_key").and_then(Value::as_str).unwrap_or(""), 64);
    let cont_key = if key.is_empty() { String::new() } else { format!("answer{tid}-{key}") };
    if !cont_key.is_empty() {
        // the same answer sent again (a retry after the connection dropped): the continuation it already started
        if let Some((ntid, cid)) = db.query_row("SELECT id, chat_id FROM ai_chat_turns WHERE project_id=?1 AND client_key=?2", params![pid, cont_key], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).optional().ok().flatten() {
            settle_answer_intent(db, tid);
            return reply(StatusCode::OK, &json!({"ok": true, "turn_id": ntid, "chat_id": cid, "resumed": true}));
        }
    }
    // (WB-22) an assumed card: changing an answer revises the finished answer; leaving everything as assumed starts nothing
    if row.status == "done" && row.ask.as_ref().and_then(|a| a.get("status")).and_then(Value::as_str) == Some("assumed") {
        return revise(cfg, db, wid, pid, tid, user_id, input, skip, &row, &cont_key);
    }
    let (Some(ask_val), "waiting") = (row.ask.clone(), row.status.as_str()) else { return detail(StatusCode::CONFLICT, "These questions were already answered, or are no longer waiting") };
    let Some(ask) = super::ask::Ask::from_value(&ask_val) else { return detail(StatusCode::CONFLICT, "These questions can no longer be answered") };
    let ask_id = ask_val.get("id").and_then(Value::as_i64).unwrap_or(0);
    let mut chosen_take = 0i64;
    let (text, answers_value) = if skip {
        (super::ask::skip_text_for(&ask), json!({"skipped": true}))
    } else {
        match super::ask::validate_answers(&ask, &Value::Object(input.clone())) {
            Ok(a) => {
                // (WB-18) the questions the GM ticked "Remember" on become this project's remembered choices
                let ids: Vec<String> = input.get("remember").and_then(Value::as_array).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                super::settings::remember(db, wid, pid, &super::ask::pref_lines(&ask, &a, &ids));
                // exactly one take ticked: it becomes the answer of the turn, as "Use this" does
                if let [n] = super::ask::take_numbers(&ask, &a)[..] { chosen_take = n; }
                (super::ask::answer_text(&ask, &a), serde_json::to_value(&a).unwrap_or(Value::Null))
            }
            Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, &e),
        }
    };
    let status = if skip { "skipped" } else { "answered" };
    let intent = json!({"answer_status": status, "answers": answers_value, "client_key": cont_key});
    // Claim once, but keep a durable intent until the continuation turn exists and commits.
    let n = db
        .execute(
            "UPDATE ai_asks SET status='answering',answers_json=?1,answered_by=?2,answered_at=?3 WHERE id=?4 AND status='waiting'",
            params![intent.to_string(), user_id, now_secs(), ask_id],
        )
        .unwrap_or(0);
    if n == 0 {
        let same = db
            .query_row(
                "SELECT answers_json FROM ai_asks WHERE id=?1 AND status='answering'",
                params![ask_id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|blob| serde_json::from_str::<Value>(&blob).ok())
            .is_some_and(|saved| saved["client_key"].as_str() == Some(cont_key.as_str()));
        if !same {
            return detail(StatusCode::CONFLICT, "These questions were already answered");
        }
    }
    let mut base: Req = db.query_row("SELECT req_json FROM ai_chat_turns WHERE id=?1", params![tid], |r| r.get::<_, String>(0)).ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    // the continuation is one answer built on the chosen take(s), not a new set of takes
    base.variants = 1;
    // (WB-35) questions about something to create are followed by "what I understood" before the entity text (never after skipping, never after the confirm card itself)
    base.confirm = base.create && !skip && ask.kind != "confirm" && base.ask_mode != "assume";
    if chosen_take > 0 {
        let mut one = Map::new();
        one.insert("n".into(), json!(chosen_take));
        let _ = choose(cfg, db, wid, pid, tid, &one);
    }
    let mut extra = Map::new();
    extra.insert("answers".into(), answers_value);
    extra.insert("ask_id".into(), json!(ask_id));
    let mut next = Map::new();
    next.insert("chat_id".into(), json!(row.chat_id));
    if !cont_key.is_empty() {
        next.insert("client_key".into(), json!(cont_key));
    }
    let resp = begin(cfg, db, wid, pid, &next, Begin { text: Some(text), user_extra: Some(extra), req: Some(base), parent_id: tid, kind: "answer", no_chat: false, ..Default::default() });
    if resp.status() != StatusCode::OK {
        if let Some((ntid, cid)) = db
            .query_row(
                "SELECT id,chat_id FROM ai_chat_turns WHERE project_id=?1 AND client_key=?2",
                params![pid, cont_key],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        {
            settle_answer_intent(db, tid);
            return reply(StatusCode::OK, &json!({"ok":true,"turn_id":ntid,"chat_id":cid,"resumed":true}));
        }
        // the chat could not go on (another answer is being written, the chat is too long): the questions wait again
        let _ = db.execute("UPDATE ai_asks SET status='waiting', answers_json='', answered_at=0 WHERE id=?1 AND status='answering'", params![ask_id]);
        let _ = db.execute("UPDATE ai_chat_turns SET status='waiting' WHERE id=?1 AND status='answered'", params![tid]);
        mark_message(db, row.chat_id, tid, "waiting", "waiting", None);
    } else {
        settle_answer_intent(db, tid);
    }
    resp
}

/// (WB-34) `POST …/turns/{tid}/answer/change {answers}`: the GM changes answers they already gave. Only a real change starts anything: one continuation asks
/// the model to revise its last answer with exactly the answers that changed. The card then shows the new answers.
pub(super) fn change_answer(cfg: &Config, db: &Connection, wid: i64, pid: i64, tid: i64, user_id: i64, input: &Map<String, Value>) -> Response<Body> {
    let Some(row) = load(db, wid, pid, tid) else { return detail(StatusCode::NOT_FOUND, "No such turn") };
    let ask_val = row.ask.clone().unwrap_or(Value::Null);
    if ask_val.get("status").and_then(Value::as_str) != Some("answered") || ask_val.get("assumed").and_then(Value::as_bool) == Some(true) {
        return detail(StatusCode::CONFLICT, "Only answers you have given can be changed");
    }
    let Some(ask) = super::ask::Ask::from_value(&ask_val) else { return detail(StatusCode::CONFLICT, "These answers can no longer be changed") };
    let ask_id = ask_val.get("id").and_then(Value::as_i64).unwrap_or(0);
    let new = match super::ask::validate_answers(&ask, &Value::Object(input.clone())) {
        Ok(a) => a,
        Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, &e),
    };
    let old: super::ask::Answers = ask_val.get("answers").and_then(|a| serde_json::from_value(a.clone()).ok()).unwrap_or_default();
    let changes = super::ask::changed_answers(&ask, &old, &new);
    if changes.is_empty() { return reply(StatusCode::OK, &json!({"ok": true, "unchanged": true})); }
    let new_value = serde_json::to_value(&new).unwrap_or(Value::Null);
    let old_value = ask_val.get("answers").cloned().unwrap_or(Value::Null);
    let n = db.execute("UPDATE ai_asks SET answers_json=?1, answered_by=?2, answered_at=?3 WHERE id=?4 AND status='answered'", params![new_value.to_string(), user_id, now_secs(), ask_id]).unwrap_or(0);
    if n == 0 { return detail(StatusCode::CONFLICT, "These answers were just changed"); }
    mark_message(db, row.chat_id, tid, &row_state(db, wid, pid, row.chat_id, tid), "answered", Some(&new_value));
    let mut base: Req = db.query_row("SELECT req_json FROM ai_chat_turns WHERE id=?1", params![tid], |r| r.get::<_, String>(0)).ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    base.variants = 1;
    let mut extra = Map::new();
    extra.insert("answers".into(), new_value);
    extra.insert("ask_id".into(), json!(ask_id));
    let mut next = Map::new();
    next.insert("chat_id".into(), json!(row.chat_id));
    let text = format!("Revise your last answer: these answers changed:\n{}\nKeep everything else as it was, and write the whole revised answer.", changes.join("\n"));
    let earlier = continuations_of(db, pid, tid);
    let resp = begin(cfg, db, wid, pid, &next, Begin { text: Some(text), user_extra: Some(extra), req: Some(base), parent_id: tid, kind: "answer", no_chat: false, ..Default::default() });
    if resp.status() != StatusCode::OK {
        let _ = db.execute("UPDATE ai_asks SET answers_json=?1 WHERE id=?2", params![old_value.to_string(), ask_id]);
        mark_message(db, row.chat_id, tid, &row_state(db, wid, pid, row.chat_id, tid), "answered", Some(&old_value));
    } else {
        // the answers written for the old choices are replaced by the revised one: they stay in the chat, greyed, with a note
        mark_replaced(db, row.chat_id, &earlier);
    }
    resp
}

/// The turns that continued `tid` so far (the answers written after its questions were answered or its assumptions changed)
fn continuations_of(db: &Connection, pid: i64, tid: i64) -> Vec<i64> {
    db.prepare("SELECT id FROM ai_chat_turns WHERE project_id=?1 AND parent_id=?2 AND kind='answer' ORDER BY id")
        .and_then(|mut st| st.query_map(params![pid, tid], |r| r.get::<_, i64>(0)).map(|it| it.flatten().collect()))
        .unwrap_or_default()
}

/// Mark the saved messages of these turns `replaced: true` (the page greys them and says a revised answer follows)
fn mark_replaced(db: &Connection, cid: i64, turns: &[i64]) {
    if turns.is_empty() { return; }
    let Some(mut msgs) = db.query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1", params![cid], |r| r.get::<_, String>(0)).optional().ok().flatten().and_then(|raw| serde_json::from_str::<Value>(&raw).ok()).and_then(|v| v.as_array().cloned()) else { return };
    let mut any = false;
    for m in msgs.iter_mut() {
        if m.get("turn").and_then(Value::as_i64).is_some_and(|t| turns.contains(&t)) { m["replaced"] = json!(true); any = true; }
    }
    if any { store_chat(db, cid, &msgs); }
}

/// The state of the saved message of a turn ("answered", "done", …), so `mark_message` can rewrite its card without changing it
fn row_state(db: &Connection, wid: i64, pid: i64, cid: i64, tid: i64) -> String {
    chat_messages(db, wid, pid, cid).and_then(|m| m.iter().find(|x| x.get("turn").and_then(Value::as_i64) == Some(tid)).and_then(|x| x.get("state").and_then(Value::as_str).map(str::to_string))).unwrap_or_else(|| "answered".into())
}

/// (WB-22) The GM changed some of the assumptions a finished answer listed: one continuation asks the model to revise that answer with exactly those changes.
#[allow(clippy::too_many_arguments)]
fn revise(cfg: &Config, db: &Connection, wid: i64, pid: i64, tid: i64, user_id: i64, input: &Map<String, Value>, skip: bool, row: &Row, cont_key: &str) -> Response<Body> {
    let unchanged = || reply(StatusCode::OK, &json!({"ok": true, "unchanged": true}));
    if skip { return unchanged(); }
    let ask_val = row.ask.clone().unwrap_or(Value::Null);
    let Some(ask) = super::ask::Ask::from_value(&ask_val) else { return detail(StatusCode::CONFLICT, "These assumptions can no longer be changed") };
    let ask_id = ask_val.get("id").and_then(Value::as_i64).unwrap_or(0);
    let answers = match super::ask::validate_answers(&ask, &Value::Object(input.clone())) {
        Ok(a) => a,
        Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, &e),
    };
    let changes = super::ask::assumed_changes(&ask, &answers);
    if changes.is_empty() { return unchanged(); }
    let answers_value = serde_json::to_value(&answers).unwrap_or(Value::Null);
    let ids: Vec<String> = input.get("remember").and_then(Value::as_array).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let n = db.execute("UPDATE ai_asks SET status='answered', answers_json=?1, answered_by=?2, answered_at=?3 WHERE id=?4 AND status='assumed'", params![answers_value.to_string(), user_id, now_secs(), ask_id]).unwrap_or(0);
    if n == 0 { return detail(StatusCode::CONFLICT, "These assumptions were already changed"); }
    super::settings::remember(db, wid, pid, &super::ask::pref_lines(&ask, &answers, &ids));
    mark_message(db, row.chat_id, tid, "done", "answered", Some(&answers_value));
    let mut base: Req = db.query_row("SELECT req_json FROM ai_chat_turns WHERE id=?1", params![tid], |r| r.get::<_, String>(0)).ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    base.variants = 1;
    let mut extra = Map::new();
    extra.insert("answers".into(), answers_value);
    extra.insert("ask_id".into(), json!(ask_id));
    let mut next = Map::new();
    next.insert("chat_id".into(), json!(row.chat_id));
    if !cont_key.is_empty() { next.insert("client_key".into(), json!(cont_key)); }
    let text = format!("Revise your last answer with these changes:\n{}\nKeep everything else as it was, and write the whole revised answer.", changes.join("\n"));
    let earlier = continuations_of(db, pid, tid);
    let resp = begin(cfg, db, wid, pid, &next, Begin { text: Some(text), user_extra: Some(extra), req: Some(base), parent_id: tid, kind: "answer", no_chat: false, ..Default::default() });
    if resp.status() == StatusCode::OK { mark_replaced(db, row.chat_id, &earlier); }
    if resp.status() != StatusCode::OK {
        let _ = db.execute("UPDATE ai_asks SET status='assumed', answers_json='', answered_at=0 WHERE id=?1", params![ask_id]);
        mark_message(db, row.chat_id, tid, "done", "assumed", None);
    }
    resp
}

/// The saved chat of an interrupted turn says so (the written part stays)
fn sweep_one(db: &Connection, tid: i64) {
    let Some((cid, text, notes, cites, think, created)) = db.query_row("SELECT chat_id, text, notes, citations_json, think, created_at FROM ai_chat_turns WHERE id=?1", params![tid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, i64>(5)?))).optional().ok().flatten() else { return };
    let why = "The server restarted while this answer was being written. Resume the saved partial, or regenerate it.";
    let mut m = json!({"role": "assistant", "content": if text.is_empty() { format!("⚠ {why}") } else { format!("{text}\n\n⚠ {why}") }, "citations": serde_json::from_str::<Value>(&cites).unwrap_or(json!([])), "think": think, "ms": (now_secs() - created).max(0) * 1000, "turn": tid, "state": "interrupted", "error": why});
    if !notes.is_empty() { m["notes"] = json!(notes); }
    let read = m["citations"].as_array().cloned().unwrap_or_default();
    crate::sources::describe(&mut m, &text, &read);
    put_message(db, cid, tid, Some(m));
}

/// At start-up: the turns that were running when the server stopped did not finish (their tasks are gone). Their rows and their saved chats say so.
/// (Only `running` turns are touched: a `waiting` turn is a question for the GM that is meant to outlive a restart.)
pub(crate) fn sweep(db: &Connection) -> usize {
    // A connection or process may disappear after the answer intent was claimed but before the
    // continuation turn was committed. Reconcile it by the saved client key.
    if let Ok(mut st) = db.prepare(
        "SELECT a.turn_id,a.id,a.answers_json,t.project_id,t.chat_id
         FROM ai_asks a JOIN ai_chat_turns t ON t.id=a.turn_id
         WHERE a.status='answering'",
    ) {
        let pending: Vec<(i64, i64, Value, i64, i64)> = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or(Value::Null),
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        for (turn_id, ask_id, intent, pid, chat_id) in pending {
            let key = intent["client_key"].as_str().unwrap_or("");
            let made = !key.is_empty()
                && db
                    .query_row(
                        "SELECT id FROM ai_chat_turns WHERE project_id=?1 AND client_key=?2 LIMIT 1",
                        params![pid, key],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    .is_some();
            if made {
                settle_answer_intent(db, turn_id);
            } else {
                let _ = db.execute(
                    "UPDATE ai_asks SET status='waiting',answers_json='',answered_at=0 WHERE id=?1 AND status='answering'",
                    params![ask_id],
                );
                mark_message(db, chat_id, turn_id, "waiting", "waiting", None);
            }
        }
    }
    let ids: Vec<i64> = match db.prepare("SELECT id FROM ai_chat_turns WHERE status='running'").and_then(|mut s| s.query_map([], |r| r.get(0)).map(|it| it.flatten().collect())) {
        Ok(v) => v,
        Err(_) => return 0, // the table is not there yet: nothing was running
    };
    for id in &ids {
        let _ = db.execute("UPDATE ai_chat_turns SET status='interrupted', error='Stopped by a server restart.', note='', updated_at=?1 WHERE id=?2", params![now_secs(), id]);
        sweep_one(db, *id);
    }
    ids.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_take_s_label_may_be_bold() {
        for first in ["Label: Grim one", "**Label:** Grim one", "**Label**: Grim one", "**Label: Grim one**", "## Label: Grim one"] {
            assert_eq!(take_label(format!("{first}\nThe body."), 2), ("Grim one".to_string(), "The body.".to_string()), "{first}");
        }
        assert_eq!(take_label("Labels are sewn on.\nMore.".into(), 2).1, "Labels are sewn on.\nMore.");
    }

    #[test]
    fn assume_mode_is_told_to_end_with_the_block_of_choices() {
        for output in [Output::Answer, Output::EntityText, Output::Draft] {
            assert!(closing_line(output, false, false, true, false, &Default::default(), false).contains("then the one ```nd-ask block"));
            assert!(!closing_line(output, false, false, false, false, &Default::default(), false).contains("nd-ask"));
        }
    }

    #[test]
    fn a_turn_has_one_output_format() {
        use Output::{Answer, Draft, EntityText};
        // (paste switch, create switch, paste guess, create guess, message) -> format
        for (p, c, pg, cg, text, want) in [
            (None, None, false, false, "Who rules?", Answer),
            (None, None, true, false, "Write the text", EntityText),
            (None, None, false, true, "Нужен кузнец", Draft),
            (None, None, true, true, "Опиши гильдию воров", EntityText),
            (None, None, true, true, "Опиши новую фракцию в гавани", Draft),
            (None, None, true, true, "Создай и опиши таверну", Draft),
            (None, None, true, true, "Draft a description of the tavern and make it grim", Draft),
            (None, None, true, true, "Write the newsletter for the guild", EntityText),
            (Some(true), None, false, true, "Create a new smith", EntityText),
            (None, Some(true), true, false, "Write the text", Draft),
            (Some(true), Some(true), true, true, "Write the text", Draft),
            (Some(false), None, true, true, "Опиши гильдию воров", Draft),
            (None, Some(false), true, true, "Create a new smith", EntityText),
            (Some(false), Some(false), true, true, "Create a new smith", Answer),
        ] {
            assert_eq!(choose_output(p, c, pg, cg, text), want, "{p:?} {c:?} {text}");
        }
    }

    #[test]
    fn the_sentences_the_server_takes_out_are_the_pages() {
        let page = include_str!("../../../../static/js/workbench-chat.js");
        // as the page's source writes them
        for sentence in [PAGE_CANON, PAGE_CITE, PAGE_THINK] {
            let js = sentence.replace('\n', "\\n");
            assert!(page.contains(&js), "{js}");
        }
        assert!(page.contains("_wbNative)) s +="), "the page leaves the written <think> block out for a model that thinks by itself");
    }

    #[test]
    fn the_pages_own_language_line_is_taken_out() {
        for line in ["Reply in the language the user writes in.", "Reply in Russian (the user's interface language) unless the user asks for another language; keep names, quotes and terms from the world as written."] {
            assert_eq!(without_page_language(&format!("Be brief.\n\n{line}")), "Be brief.", "{line}");
        }
        let page = include_str!("../../../../static/js/nd-i18n.js");
        assert!(page.contains("\"Reply in the language the user writes in.\"") && page.contains("(the user's interface language) unless the user asks for another language"), "the sentences the server takes out are the page's");
    }

    #[test]
    fn the_pages_opening_text_follows_the_output() {
        let template = format!("Hello. {PAGE_CITE}{PAGE_CANON}Rest.\n\nEVIDENCE for the latest question:\n{{{{EVIDENCE}}}}{PAGE_THINK}");
        let text = |paste_ready, create, confirm, native, mode_only| page_text(&Req { template: template.clone(), paste_ready, create, confirm, native, mode_only, ..Default::default() });
        // the system message is the same whatever the format and the model
        for (p, c, cf, n, m) in [(false, false, false, false, false), (true, false, false, false, false), (false, true, false, true, false), (false, true, true, false, false), (false, true, false, false, true)] {
            assert_eq!(text(p, c, cf, n, m).0, "Hello. Rest.");
        }
        let all = text(false, false, false, false, false).1;
        assert!(all.contains(PAGE_CITE) && all.contains(PAGE_CANON.trim_end()) && all.contains("<think>"), "a plain answer keeps everything: {all}");
        assert!(!text(false, false, false, true, false).1.contains("<think>"), "a model that thinks by itself");
        for (_, out) in [text(true, false, false, false, false), text(false, true, false, false, false)] {
            assert!(!out.contains("canon") && !out.contains("Cite") && out.contains("<think>"), "{out}");
        }
        let confirm = text(false, true, true, false, false).1;
        assert!(!confirm.contains("canon") && confirm.contains(PAGE_CITE.trim_end()), "{confirm}");
        assert_eq!(text(false, true, false, false, true).1, all, "a draft only by the project's ask mode: the request asked for nothing new");
    }

    #[test]
    fn a_small_model_reads_less_and_a_large_one_as_much_as_it_can_in_time() {
        use super::super::light::caps;
        let (small, compact, large) = (caps(Some("on"), "", None, 0, None), caps(Some("compact"), "", None, 0, None), caps(Some("off"), "", None, 0, None));
        let of = |c: &super::super::light::Caps, shared, tier, speed, deep| evidence_budget_of(c, shared, tier, 3, speed, deep);
        assert_eq!(of(&small, Some(40_000), "off", None, false), (Some(4_000), 2));
        assert_eq!(of(&small, Some(40_000), "high", Some(10.0), true), (Some(6_000), 2));
        assert_eq!(of(&small, Some(3_000), "high", None, false), (Some(3_000), 2));
        assert_eq!(of(&compact, Some(40_000), "low", None, false), (Some(12_000), 3));
        assert_eq!(of(&compact, None, "medium", None, false), (Some(20_000), 3));
        assert_eq!(of(&large, Some(57_600), "high", None, false), (Some(57_600), 3), "no measured speed: the share");
        assert_eq!(of(&large, Some(57_600), "high", Some(1_000.0), false), (Some(20_000), 3), "what 20 seconds read");
        assert_eq!(of(&large, Some(57_600), "high", Some(100.0), false), (Some(8_000), 3), "at least 8,000");
        assert_eq!(of(&large, Some(57_600), "high", Some(100.0), true), (Some(57_600), 3), "the Deep read waits");
        assert_eq!(of(&large, Some(4_915), "off", Some(100.0), false), (Some(4_915), 3), "never above the share");
        assert_eq!(of(&large, None, "high", Some(100.0), false), (None, 3));
    }

    #[test]
    fn the_budget_matches_the_pages() {
        assert!(!plan(4096, "high").dynamic);
        let (low, high) = (plan(65536, "low"), plan(65536, "high"));
        assert!(low.dynamic && high.evidence_tokens > low.evidence_tokens && high.evidence_tokens <= 60000);
        assert_eq!((low.per_source, plan(16384, "low").per_source), (3, 2));
        assert_eq!(estimate(&"a".repeat(400)), 100);
        assert_eq!(estimate(&"é".repeat(400)), 200, "text that is mostly not plain letters costs more per character");
        assert_eq!(estimate(""), 0);
    }

    #[test]
    fn older_turns_are_condensed_not_dropped() {
        let mut msgs = vec![];
        for i in 0..20 {
            msgs.push(json!({"role": "user", "content": format!("Question {i} {}", "x".repeat(200))}));
            msgs.push(json!({"role": "assistant", "content": format!("Answer {i} {}", "y".repeat(2000))}));
        }
        let (kept, digest, dropped) = fit_history(&msgs, 4000);
        assert!(kept.len() >= 2 && kept.len() < msgs.len() && kept.last() == msgs.last());
        assert_eq!(dropped, msgs.len() - kept.len());
        assert!(digest.contains("Q: Question") && digest.len() < 4000);
        let (tiny, none, _) = fit_history(&msgs[..2], 10);
        assert_eq!((tiny.len(), none.as_str()), (2, ""));
    }

    #[test]
    fn citations_link_to_where_they_live() {
        assert_eq!(url_for("entity", "12"), "/entity/12");
        assert_eq!(url_for("entity", "abc"), "");
        assert_eq!(url_for("web", "https://a.test/x"), "https://a.test/x");
        assert_eq!(url_for("fact", ""), "/facts");
    }
}

// ── choosing among variants ────────────────────────────────────────────────────

/// How many takes one hand-staging call may stage
const MAX_STAGE_TAKES: usize = 4;
/// The fields a mix can take from different takes
const MIX_FIELDS: [&str; 7] = ["name", "kind", "summary", "body", "tags", "aliases", "secrets"];

/// Stage entity items for a turn's takes and answer `{ok, staged: [{id, name, kind, flag}], errors: [..]}`; the drafts are GM-only like every draft.
fn stage_takes(db: &Connection, wid: i64, pid: i64, tid: i64, items: Vec<(usize, Map<String, Value>)>) -> Response<Body> {
    let mut staged: Vec<Value> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();
    for (block, item) in items {
        let lines = super::drafts::stage_block_as(db, wid, pid, &format!("take-{tid}"), block, &Value::Object(item).to_string(), 1);
        for l in lines {
            let chip = l.strip_prefix("[[draft:").and_then(|r| r.strip_suffix("]]")).map(|r| r.split('|').map(str::to_string).collect::<Vec<_>>());
            match chip {
                Some(c) if c.len() >= 3 => staged.push(json!({"id": c[0].parse::<i64>().unwrap_or(0), "name": c[1], "kind": c[2], "flag": c.get(3).cloned().unwrap_or_default()})),
                _ => errors.push(json!(l)),
            }
        }
    }
    reply(StatusCode::OK, &json!({"ok": errors.is_empty() || !staged.is_empty(), "staged": staged, "errors": errors}))
}

fn take_drafts(row: &Row) -> Vec<(i64, Map<String, Value>)> {
    row.variants.iter().filter(|v| v.get("state").and_then(Value::as_str) == Some("done")).filter_map(|v| Some((v.get("n")?.as_i64()?, v.get("draft")?.as_object()?.clone()))).collect()
}

/// `POST …/turns/{tid}/variants/stage` `{picks: [n], edits?: {n: {field: text}}}`: each picked entity take becomes its own draft (edits are applied first)
pub(super) fn stage_picks(db: &Connection, wid: i64, pid: i64, tid: i64, input: &Map<String, Value>) -> Response<Body> {
    let Some(row) = load(db, wid, pid, tid) else { return detail(StatusCode::NOT_FOUND, "No such turn") };
    if row.status == "running" { return detail(StatusCode::CONFLICT, "The takes are still being written"); }
    let picks: Vec<i64> = input.get("picks").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    if picks.is_empty() || picks.len() > MAX_STAGE_TAKES { return detail(StatusCode::BAD_REQUEST, "Pick between 1 and 4 takes"); }
    let drafts = take_drafts(&row);
    let mut items = Vec::new();
    for n in &picks {
        let Some((_, d)) = drafts.iter().find(|(k, _)| k == n) else { return detail(StatusCode::BAD_REQUEST, "That take holds no entity to stage") };
        let mut d = d.clone();
        if let Some(e) = input.get("edits").and_then(|e| e.get(n.to_string())).and_then(Value::as_object) {
            for (k, v) in e { if MIX_FIELDS.contains(&k.as_str()) && (v.is_string() || v.is_array()) { d.insert(k.clone(), v.clone()); } }
        }
        items.push((100 + *n as usize, d));
    }
    stage_takes(db, wid, pid, tid, items)
}

/// `POST …/turns/{tid}/variants/mix` `{fields: {field: n}, edits?: {field: text}}`: one draft whose every field comes from the take named for it
pub(super) fn mix_takes(db: &Connection, wid: i64, pid: i64, tid: i64, input: &Map<String, Value>) -> Response<Body> {
    let Some(row) = load(db, wid, pid, tid) else { return detail(StatusCode::NOT_FOUND, "No such turn") };
    if row.status == "running" { return detail(StatusCode::CONFLICT, "The takes are still being written"); }
    let Some(fields) = input.get("fields").and_then(Value::as_object).filter(|f| !f.is_empty()) else { return detail(StatusCode::BAD_REQUEST, "Say which take each field comes from") };
    let drafts = take_drafts(&row);
    let mut mixed = Map::new();
    for (field, n) in fields {
        if !MIX_FIELDS.contains(&field.as_str()) { return detail(StatusCode::BAD_REQUEST, "That field cannot be mixed"); }
        let Some((_, d)) = n.as_i64().and_then(|n| drafts.iter().find(|(k, _)| *k == n)) else { return detail(StatusCode::BAD_REQUEST, "That take holds no entity") };
        if let Some(v) = d.get(field) { mixed.insert(field.clone(), v.clone()); }
    }
    // what was not named comes from the first take that has it
    for field in MIX_FIELDS { if !mixed.contains_key(field) { if let Some(v) = drafts.iter().find_map(|(_, d)| d.get(field)) { mixed.insert(field.to_string(), v.clone()); } } }
    if let Some(e) = input.get("edits").and_then(Value::as_object) {
        for (k, v) in e { if MIX_FIELDS.contains(&k.as_str()) && (v.is_string() || v.is_array()) { mixed.insert(k.clone(), v.clone()); } }
    }
    if mixed.get("name").and_then(Value::as_str).is_none_or(|n| n.trim().is_empty()) { return detail(StatusCode::BAD_REQUEST, "The mix needs a name"); }
    stage_takes(db, wid, pid, tid, vec![(200, mixed)])
}

/// The tabs of a turn, with the slot replaced. Used by "regenerate this one" when its turn has written.
fn apply_regen(db: &Connection, wid: i64, pid: i64, req: &Req, p: &Progress) {
    let Ok((chat_id, blob)) = db.query_row("SELECT chat_id, variants_json FROM ai_chat_turns WHERE id=?1 AND project_id=?2 AND world_id=?3", params![req.regen_of, pid, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) else { return };
    let mut vs: Vec<Value> = serde_json::from_str::<Value>(&blob).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let (label, content) = take_label(p.text.clone(), req.regen_slot);
    // (WB-20) a rewritten entity take keeps its entity
    let (content, draft) = if req.create { lift_draft(&content) } else { (content, None) };
    let draft = draft.or_else(|| p.take_draft.clone());
    let label = draft.as_ref().map(|d| take_field(d, "name").chars().take(60).collect::<String>()).unwrap_or(label);
    let state = if content.trim().is_empty() || (req.create && draft.is_none()) { "error" } else { "done" };
    let mut slot = json!({"n": req.regen_slot, "label": label, "content": content, "sampling": super::settings::line(&variant_sampling(&req.sampling, req.variant_base, req.regen_slot)), "ms": p.started.elapsed().as_millis() as i64, "state": state, "source": if req.create { "create" } else { "sequential" }});
    if let Some(d) = draft { slot["draft"] = Value::Object(d); }
    let mut replaced = false;
    for s in vs.iter_mut() {
        if s.get("n").and_then(Value::as_i64) == Some(req.regen_slot as i64) {
            *s = slot.clone();
            replaced = true;
            break;
        }
    }
    if !replaced {
        vs.push(slot.clone());
        vs.sort_by_key(|s| s.get("n").and_then(Value::as_i64).unwrap_or(0));
    }
    let _ = db.execute("UPDATE ai_chat_turns SET variants_json=?1, updated_at=?2 WHERE id=?3", params![nd_render::py_dumps_compact(&Value::Array(vs.clone())), now_secs(), req.regen_of]);
    if chat_id > 0 {
        if let Some(mut msgs) = chat_messages(db, wid, pid, chat_id) {
            let mut touched = false;
            for m in msgs.iter_mut() {
                if m.get("turn").and_then(Value::as_i64) == Some(req.regen_of) {
                    m["variants"] = json!(vs.clone());
                    if m.get("chosen").and_then(Value::as_i64).unwrap_or(0) == req.regen_slot as i64 {
                        m["content"] = json!(slot.get("content").and_then(Value::as_str).unwrap_or(""));
                    }
                    touched = true;
                }
            }
            if touched {
                let _ = store_chat(db, chat_id, &msgs);
            }
        }
    }
}

/// `POST …/turns/{tid}/choose` `{n}`: this take becomes the answer. Its script blocks run and its file
/// blocks are made now — nothing of a variant was written while the GM was still reading them.
pub(super) fn choose(cfg: &Config, db: &Connection, wid: i64, pid: i64, tid: i64, input: &Map<String, Value>) -> Response<Body> {
    let Some(mut row) = load(db, wid, pid, tid) else { return detail(StatusCode::NOT_FOUND, "No such turn") };
    if row.status == "running" {
        return detail(StatusCode::CONFLICT, "The answers are still being written");
    }
    let n = input.get("n").and_then(Value::as_i64).unwrap_or(0);
    let Some(v) = row.variants.iter().find(|v| v.get("n").and_then(Value::as_i64) == Some(n)).cloned() else { return detail(StatusCode::BAD_REQUEST, "No such variant of this answer") };
    if v.get("state").and_then(Value::as_str) != Some("done") {
        return detail(StatusCode::BAD_REQUEST, "That answer failed — rewrite it or choose another");
    }
    // (WB-25) the GM may polish the take before using it: the edit becomes the take's text, and its blocks run as written
    let edited = match input.get("content") {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) => {
            if v.get("draft").is_some() {
                return detail(StatusCode::BAD_REQUEST, "This take is an entity: change it with Edit then stage, not with its text");
            }
            if t.trim().is_empty() {
                return detail(StatusCode::BAD_REQUEST, "The edited text is empty");
            }
            if t.chars().count() > MAX_EDITED_CHARS {
                return detail(StatusCode::BAD_REQUEST, &format!("The edited text is too long (at most {MAX_EDITED_CHARS} characters)"));
            }
            Some(t.trim().to_string())
        }
        Some(_) => return detail(StatusCode::BAD_REQUEST, "content must be text"),
    };
    let raw = edited.clone().unwrap_or_else(|| v.get("content").and_then(Value::as_str).unwrap_or("").to_string());
    if let Some(text) = &edited {
        keep_edit(db, wid, pid, row.chat_id, tid, n, text, &mut row.variants);
    }
    let mut applied = super::tools::apply_directives(cfg, db, wid, pid, &raw, "chat", tid, false);
    // (WB-20) the chosen entity take becomes its draft now (the same one "Stage this" makes, so choosing after staging adds nothing)
    if let Some(d) = v.get("draft").and_then(Value::as_object) {
        let lines = super::drafts::stage_block_as(db, wid, pid, &format!("take-{tid}"), 100 + n as usize, &Value::Object(d.clone()).to_string(), 1);
        applied.text = format!("{}\n\n{}", applied.text.trim_end(), lines.join("\n"));
    }
    let _ = db.execute("UPDATE ai_chat_turns SET text=?1, updated_at=?2 WHERE id=?3", params![applied.text, now_secs(), tid]);
    row.text = applied.text.clone();
    mark_chosen(db, wid, pid, row.chat_id, tid, n, &row.text);
    reply(StatusCode::OK, &json!({"ok": true, "chosen": n, "message": {"role": "assistant", "content": row.text, "citations": row.cites, "think": row.think, "ms": row.ms, "turn": tid, "state": row.status, "variants": row.variants, "chosen": n}}))
}

/// The longest text a take may be edited to (characters), as an answer may be long
pub(crate) const MAX_EDITED_CHARS: usize = 60_000;

/// (WB-25) An edited take: its text replaces the take's in the turn row and in the saved message, marked `edited`.
fn keep_edit(db: &Connection, wid: i64, pid: i64, cid: i64, tid: i64, n: i64, text: &str, variants: &mut [Value]) {
    for s in variants.iter_mut() {
        if s.get("n").and_then(Value::as_i64) == Some(n) {
            s["content"] = json!(text);
            s["edited"] = json!(true);
        }
    }
    let _ = db.execute("UPDATE ai_chat_turns SET variants_json=?1, updated_at=?2 WHERE id=?3", params![nd_render::py_dumps_compact(&Value::Array(variants.to_vec())), now_secs(), tid]);
    if cid > 0 {
        if let Some(mut msgs) = chat_messages(db, wid, pid, cid) {
            for m in msgs.iter_mut() {
                if m.get("turn").and_then(Value::as_i64) == Some(tid) {
                    m["variants"] = json!(variants.to_vec());
                }
            }
            let _ = store_chat(db, cid, &msgs);
        }
    }
}

/// The saved chat's message says which take was chosen and carries its text.
fn mark_chosen(db: &Connection, wid: i64, pid: i64, cid: i64, tid: i64, n: i64, text: &str) {
    if cid <= 0 {
        return;
    }
    let Some(mut msgs) = chat_messages(db, wid, pid, cid) else { return };
    for m in msgs.iter_mut() {
        if m.get("turn").and_then(Value::as_i64) == Some(tid) {
            m["chosen"] = json!(n);
            m["content"] = json!(text);
        }
    }
    let _ = store_chat(db, cid, &msgs);
}

/// `POST …/turns/{tid}/variants/{n}/regenerate`: a new turn of kind `regen` that reuses the parent's
/// evidence and request options and rewrites only slot n. It is not a message of its own.
pub(super) fn regenerate(cfg: &Config, db: &Connection, wid: i64, pid: i64, tid: i64, slot: i64, input: &Map<String, Value>) -> Response<Body> {
    let Some(row) = load(db, wid, pid, tid) else { return detail(StatusCode::NOT_FOUND, "No such turn") };
    if row.status == "running" {
        return detail(StatusCode::CONFLICT, "The answers are still being written");
    }
    if slot < 1 || slot > 4 {
        return detail(StatusCode::BAD_REQUEST, "No such variant of this answer");
    }
    let Some(v) = row.variants.iter().find(|v| v.get("n").and_then(Value::as_i64) == Some(slot)).cloned() else { return detail(StatusCode::BAD_REQUEST, "No such variant of this answer") };
    let label = v.get("label").and_then(Value::as_str).unwrap_or("").to_string();
    let mut base: Req = db.query_row("SELECT req_json FROM ai_chat_turns WHERE id=?1", params![tid], |r| r.get::<_, String>(0)).ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    base.variants = 1;
    base.ask_mode = "never".into();
    base.asks_left = 0;
    base.ask_first = false;
    base.inline_variants = false;
    base.regen_of = tid;
    base.regen_slot = slot as usize;
    base.regen_label = label.clone();
    base.variant_hints = input.get("hint").and_then(Value::as_str).map(|h| vec![clean(h, 60)]).unwrap_or_default();
    let mut next = Map::new();
    next.insert("chat_id".into(), json!(row.chat_id));
    next.insert("think".into(), json!(base.level.clone()));
    begin(cfg, db, wid, pid, &next, Begin { text: Some(format!("Rewrite “{label}” with a different take.")), user_extra: None, req: Some(base), parent_id: tid, kind: "regen", no_chat: true, ..Default::default() })
}

/// The effect tags (docs/TEXT_STYLES.md), told to the model only when the GM asks for such an effect, so no other prompt grows
pub(super) fn effects_note(asked: &str) -> &'static str {
    let low = asked.to_lowercase();
    let wanted = ["zalgo", "glitch", "text effect", "text style", "redact", "flicker", "runic", "залго", "глитч", "эффект текста"].iter().any(|k| low.contains(k));
    if !wanted { return ""; }
    "\nTEXT EFFECTS, when asked for: wrap words in [glitch] [whisper] [flicker] [bleed] [runic] [static] [holo] [fae] [eldritch] or [redacted] (closed with [/name]; redacted text is hidden from players). The words inside stay ordinary letters; do not type stacked marks yourself."
}

#[cfg(test)]
mod effects_tests {
    use super::effects_note;

    #[test]
    fn the_effect_tags_are_told_only_when_asked_for() {
        assert_eq!(effects_note("Who rules the north gate?"), "");
        assert_eq!(effects_note("Describe the eldritch god"), "");
        let note = effects_note("Write the god's warning with a Glitch effect");
        assert!(note.contains("[glitch]") && note.contains("[redacted]") && note.len() < 400);
    }
}
