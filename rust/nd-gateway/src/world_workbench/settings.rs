//! A project's own Workbench settings, kept on the server (`ai_projects.wb_settings_json`) so they apply on every device and to the server-side turn job:
//! the SAMPLING the model is asked for (temperature, top_p, top_k, min_p, repetition penalty, max output tokens, seed) and whether a chat answer that ran
//! scripts gets a follow-up pass with their output (`script_followup`, default on).
//!
//! Sampling layers, strongest first: this request's one-off override > this project's setting > the active model profile's recommendation (`model_profile`, unless
//! switched off for the model) > the model's own override in Settings > the user's global AI sampling setting > nothing (the model's default). Empty = not set =
//! the next layer. A model without a profile (or with it switched off) has no profile layer, so Settings values apply as they always did.
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};

use super::{clean, detail, project_exists, reply};
use axum::body::Body;
use axum::http::{Response, StatusCode};

/// (key, label, whole number, lowest, highest)
pub(crate) const FIELDS: &[(&str, &str, bool, f64, f64)] = &[
    ("temperature", "Temperature", false, 0.0, 2.0),
    ("top_p", "Top P", false, 0.0, 1.0),
    ("top_k", "Top K", true, 0.0, 100_000.0),
    ("min_p", "Min P", false, 0.0, 1.0),
    ("presence_penalty", "Presence penalty", false, -2.0, 2.0),
    ("repeat_penalty", "Repetition penalty", false, 0.0, 5.0),
    ("num_predict", "Max output tokens", true, 1.0, 1_000_000.0),
    ("seed", "Seed", true, 0.0, 4_294_967_295.0),
];

/// The Workbench sampling from a request / form object: only the keys given and not empty, each checked. Err(message) names the field and the range.
pub(crate) fn validate(raw: &Value) -> Result<Map<String, Value>, String> {
    let Value::Object(o) = raw else {
        if raw.is_null() { return Ok(Map::new()); }
        return Err("sampling must be an object".into());
    };
    let mut out = Map::new();
    for (k, v) in o {
        let key = if k == "repetition_penalty" { "repeat_penalty" } else { k.as_str() };
        let Some(&(key, label, whole, lo, hi)) = FIELDS.iter().find(|f| f.0 == key) else { return Err(format!("{k} is not a sampling setting")) };
        let n: f64 = match v {
            Value::Null => continue,
            Value::String(s) if s.trim().is_empty() => continue,
            Value::String(s) => s.trim().parse().map_err(|_| format!("{label} must be a number"))?,
            Value::Number(n) => n.as_f64().ok_or_else(|| format!("{label} must be a number"))?,
            _ => return Err(format!("{label} must be a number")),
        };
        if !n.is_finite() { return Err(format!("{label} must be a number")); }
        if whole && n.fract() != 0.0 { return Err(format!("{label} must be a whole number")); }
        if n < lo || n > hi {
            let f = |x: f64| if x.fract() == 0.0 { format!("{}", x as i64) } else { format!("{x}") };
            return Err(format!("{label} must be between {} and {}", f(lo), f(hi)));
        }
        out.insert(key.into(), if whole { json!(n as i64) } else { json!(n) });
    }
    Ok(out)
}

fn load_raw(db: &Connection, wid: i64, pid: i64) -> Value {
    let raw: String = db.query_row("SELECT COALESCE(wb_settings_json,'{}') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default();
    match serde_json::from_str::<Value>(&raw) { Ok(v @ Value::Object(_)) => v, _ => json!({}) }
}

/// The project's saved sampling (already valid; a damaged entry reads as none)
pub(crate) fn project_sampling(db: &Connection, wid: i64, pid: i64) -> Map<String, Value> {
    validate(load_raw(db, wid, pid).get("sampling").unwrap_or(&Value::Null)).unwrap_or_default()
}

/// Whether a chat answer that ran scripts gets the follow-up pass: the project's setting, on when never set
pub(crate) fn project_followup(db: &Connection, wid: i64, pid: i64) -> bool {
    load_raw(db, wid, pid).get("script_followup").and_then(Value::as_bool).unwrap_or(true)
}

/// OWNER DECISION OD-1/OD-9/OD-12: these are the shipped defaults of the question and variant settings (the plan's recommended values); each project can change them.
pub(crate) const DEFAULT_ASK_MODE: &str = "when_needed";
pub(crate) const DEFAULT_MAX_ASKS: i64 = 2;
pub(crate) const DEFAULT_VARIANTS: i64 = 1;
pub(crate) const DEFAULT_INLINE_VARIANTS: bool = true;

/// How the model may ask questions and offer variants in this project's chats
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AskCfg {
    /// `never`, `when_needed` or `creation`
    pub mode: String,
    /// ask rounds allowed per task (0-3)
    pub max_asks: i64,
    /// variants written per answer (1-4)
    pub variants: i64,
    /// the model may offer `::: variant` sections in one answer
    pub inline: bool,
}

pub(crate) fn project_ask(db: &Connection, wid: i64, pid: i64) -> AskCfg {
    let raw = load_raw(db, wid, pid);
    let mode = raw.get("ask_mode").and_then(Value::as_str).filter(|m| ["never", "when_needed", "creation", "assume"].contains(m)).unwrap_or(DEFAULT_ASK_MODE).to_string();
    let num = |k: &str, lo: i64, hi: i64, d: i64| raw.get(k).and_then(Value::as_i64).filter(|n| (lo..=hi).contains(n)).unwrap_or(d);
    AskCfg { mode, max_asks: num("max_asks", 0, 3, DEFAULT_MAX_ASKS), variants: num("variants", 1, 4, DEFAULT_VARIANTS), inline: raw.get("inline_variants").and_then(Value::as_bool).unwrap_or(DEFAULT_INLINE_VARIANTS) }
}

/// (WB-46) "Auto-compact long chats": on unless the project turned it off; when it starts and how many of the newest messages always stay whole
pub(crate) fn project_compact(db: &Connection, wid: i64, pid: i64) -> super::compact::CompactCfg {
    use super::compact as c;
    let raw = load_raw(db, wid, pid);
    let num = |k: &str, (lo, hi): (i64, i64), d: i64| raw.get(k).and_then(Value::as_i64).filter(|n| (lo..=hi).contains(n)).unwrap_or(d);
    c::CompactCfg { enabled: raw.get("auto_compact").and_then(Value::as_bool).unwrap_or(c::DEFAULT_AUTO_COMPACT), at: num("compact_at", c::COMPACT_AT_RANGE, c::DEFAULT_COMPACT_AT), keep: num("compact_keep", c::KEEP_RECENT_RANGE, c::DEFAULT_KEEP_RECENT) as usize }
}

/// (WB-18) Remembered choices of a project: at most this many lines of at most this many characters
pub(crate) const MAX_PREFS: usize = 30;
pub(crate) const MAX_PREF_CHARS: usize = 200;

/// The project's remembered choices, one short line each ("Tone: grim")
pub(crate) fn project_prefs(db: &Connection, wid: i64, pid: i64) -> Vec<String> {
    load_raw(db, wid, pid).get("prefs").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// The prompt block of the remembered choices; empty when there are none
pub(crate) fn prefs_text(prefs: &[String]) -> String {
    if prefs.is_empty() { return String::new(); }
    format!("\n\nGM PREFERENCES (decided for this project; follow them and do not ask about these again):\n{}", prefs.iter().map(|p| format!("- {p}")).collect::<Vec<_>>().join("\n"))
}

/// The lines of a `prefs` value (a list of strings, or text with one choice per line), checked: Err names the limit
fn read_prefs(v: &Value) -> Result<Vec<String>, String> {
    let raw: Vec<String> = match v {
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| "prefs must be a list of text lines".to_string())).collect::<Result<_, _>>()?,
        Value::String(t) => t.lines().map(str::to_string).collect(),
        Value::Null => vec![],
        _ => return Err("prefs must be a list of text lines".into()),
    };
    let mut out: Vec<String> = Vec::new();
    for l in raw {
        let l = l.trim().trim_start_matches(['-', '*']).trim().to_string();
        if l.is_empty() { continue; }
        if l.chars().count() > MAX_PREF_CHARS { return Err(format!("A remembered choice is too long ({MAX_PREF_CHARS} characters at most)")); }
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&l)) { out.push(l); }
    }
    if out.len() > MAX_PREFS { return Err(format!("At most {MAX_PREFS} remembered choices")); }
    Ok(out)
}

/// Add remembered choices: a line whose label (before the colon) is already remembered replaces it; the oldest go first when there are too many.
pub(crate) fn remember(db: &Connection, wid: i64, pid: i64, lines: &[String]) -> bool {
    if lines.is_empty() { return true; }
    let mut saved = load_raw(db, wid, pid);
    let mut prefs = project_prefs(db, wid, pid);
    let label = |l: &str| l.split(':').next().unwrap_or("").trim().to_lowercase();
    for l in lines {
        let l: String = l.chars().take(MAX_PREF_CHARS).collect();
        prefs.retain(|p| label(p) != label(&l) || !l.contains(':'));
        prefs.push(l);
    }
    while prefs.len() > MAX_PREFS { prefs.remove(0); }
    saved["prefs"] = json!(prefs);
    db.execute("UPDATE ai_projects SET wb_settings_json=?1 WHERE id=?2 AND world_id=?3", params![nd_render::py_dumps_compact(&saved), pid, wid]).is_ok()
}

/// (WB-42) The composer's options as the GM left them (persisted per project so they survive sending, reloading and switching chats): only these keys, each checked.
/// Booleans: paste, ask_first, create. Choices: format, creativity, length_mode ("auto", "one", "sections"), kind (a short word), hints. Numbers: length_words
/// (0 or 10..10000), variants and takes (1..4).
pub(crate) fn read_composer(v: &Value) -> Result<Value, String> {
    let Some(o) = v.as_object() else { return Err("composer must be an object".into()) };
    let mut out = Map::new();
    for (k, val) in o {
        match k.as_str() {
            "paste" | "ask_first" | "create" | "image_mode" | "web" => { out.insert(k.clone(), json!(val.as_bool().ok_or_else(|| format!("composer.{k} must be true or false"))?)); }
            "format" => { let f = val.as_str().unwrap_or(""); if !super::paste::FORMATS.contains(&f) { return Err("composer.format must be structured, plain or short".into()); } out.insert(k.clone(), json!(f)); }
            "creativity" => { let f = val.as_str().unwrap_or(""); if !super::tune::LEVELS.contains(&f) { return Err("composer.creativity must be lore, gaps, inventive or wild".into()); } out.insert(k.clone(), json!(f)); }
            "light" => { let f = val.as_str().unwrap_or(""); if !["auto", "on", "compact", "off"].contains(&f) { return Err("composer.light must be auto, on, compact or off".into()); } out.insert(k.clone(), json!(f)); }
            "length_mode" => { let f = val.as_str().unwrap_or(""); if !["auto", "one", "sections"].contains(&f) { return Err("composer.length_mode must be auto, one or sections".into()); } out.insert(k.clone(), json!(f)); }
            "hints" => { let f = val.as_str().unwrap_or(""); if f.len() > 8 || !f.chars().all(|c| c.is_ascii_alphanumeric()) { return Err("composer.hints is not a known preset".into()); } out.insert(k.clone(), json!(f)); }
            "kind" => { let f = val.as_str().unwrap_or(""); if f.chars().count() > 40 || !f.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == ' ') { return Err("composer.kind is not a kind name".into()); } out.insert(k.clone(), json!(f)); }
            "length_words" => { let n = val.as_i64().ok_or("composer.length_words must be a whole number")?; if n != 0 && !(super::tune::MIN_WORDS..=super::tune::MAX_WORDS).contains(&n) { return Err(format!("composer.length_words must be 0 or {} to {}", super::tune::MIN_WORDS, super::tune::MAX_WORDS)); } out.insert(k.clone(), json!(n)); }
            "image_model" => { let f = val.as_str().unwrap_or(""); if f.is_empty() || f.len() > 40 || !f.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') { return Err("composer.image_model is not a guide".into()); } out.insert(k.clone(), json!(f)); }
            "variants" | "takes" => { let n = val.as_i64().filter(|n| (1..=4).contains(n)).ok_or_else(|| format!("composer.{k} must be 1 to 4"))?; out.insert(k.clone(), json!(n)); }
            _ => return Err(format!("composer.{k} is not an option")),
        }
    }
    Ok(Value::Object(out))
}

/// The image-prompt guide this project's GM last picked by hand ("" = never)
pub(crate) fn project_image_last(db: &Connection, wid: i64, pid: i64) -> String {
    load_raw(db, wid, pid).get("image_last").and_then(Value::as_str).unwrap_or("").to_string()
}

/// The saved composer options of a project (an empty object when none were saved)
pub(crate) fn project_composer(db: &Connection, wid: i64, pid: i64) -> Value {
    load_raw(db, wid, pid).get("composer").filter(|c| c.is_object()).cloned().unwrap_or_else(|| json!({}))
}

/// The choices kept beside the composer's: the Think level and its switches. `think` is a level name as the model lists it.
fn read_run(v: &Value) -> Result<Map<String, Value>, String> {
    let Some(o) = v.as_object() else { return Err("run must be an object".into()) };
    for (k, val) in o {
        let ok = match k.as_str() {
            "think" => val.as_str().is_some_and(|t| !t.is_empty() && t.len() <= 24 && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')),
            "preserve" | "deep" | "extra_passes" => val.is_boolean(),
            _ => return Err(format!("run.{k} is not an option")),
        };
        if !ok { return Err(format!("run.{k} has a value that is not one of its choices")); }
    }
    Ok(o.clone())
}

pub(crate) fn project_run(db: &Connection, wid: i64, pid: i64) -> Map<String, Value> {
    load_raw(db, wid, pid).get("run").and_then(|v| read_run(v).ok()).unwrap_or_default()
}

/// What a request does not say is what the GM last chose for this project: the request itself first, then `earlier` (the answer it continues),
/// then the saved choices, then (for the Think level) the project's own default. Nothing a request says is ever replaced.
pub(crate) fn remembered(db: &Connection, wid: i64, pid: i64, input: &Map<String, Value>, earlier: &Map<String, Value>) -> Map<String, Value> {
    let mut out = input.clone();
    let composer = project_composer(db, wid, pid);
    let run = project_run(db, wid, pid);
    let instructions: Value = db.query_row("SELECT COALESCE(instructions_json,'{}') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get::<_, String>(0))
        .ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    // the Web switch is not among them: going on the internet is asked for by the request itself
    let keys: [(&str, Option<&Value>); 7] = [
        ("think", run.get("think").or_else(|| instructions.get("think").filter(|v| v.as_str().is_some_and(|s| !s.is_empty())))),
        ("preserve", run.get("preserve")), ("deep", run.get("deep")), ("extra_passes", run.get("extra_passes")),
        ("creativity", composer.get("creativity")), ("paste_format", composer.get("format")), ("length_words", composer.get("length_words")),
    ];
    for (key, saved) in keys {
        if out.get(key).is_none_or(Value::is_null) {
            if let Some(v) = earlier.get(key).or(saved) {
                out.insert(key.to_string(), v.clone());
            }
        }
    }
    for key in ["light", "ask_first"] {
        if out.get(key).is_none_or(Value::is_null) {
            if let Some(v) = composer.get(key) {
                out.insert(key.to_string(), v.clone());
            }
        }
    }
    out
}

/// (ET-11) The Entities tab's own options, apart from the composer's so the two never change each other
const ENTITY_WORDS: [i64; 4] = [120, 300, 700, 1500];

fn read_entity_tab(v: &Value) -> Result<Map<String, Value>, String> {
    let Some(o) = v.as_object() else { return Err("entity_tab must be an object".into()) };
    for (k, val) in o {
        let ok = match k.as_str() {
            "creativity" => val.as_str().is_some_and(|f| super::tune::LEVELS.contains(&f)),
            "words" => val.as_i64().is_some_and(|n| ENTITY_WORDS.contains(&n)),
            "language" => val.as_str().is_some_and(|f| ["page", "en", "ru"].contains(&f)),
            "questions" => val.is_boolean(),
            _ => return Err(format!("entity_tab.{k} is not an option")),
        };
        if !ok { return Err(format!("entity_tab.{k} has a value that is not one of its choices")); }
    }
    Ok(o.clone())
}

/// The saved options over the defaults: every key is there
pub(crate) fn project_entity_tab(db: &Connection, wid: i64, pid: i64) -> Value {
    let mut out = json!({"creativity": "gaps", "words": 300, "language": "page", "questions": true});
    let saved = load_raw(db, wid, pid);
    for (k, v) in saved.get("entity_tab").and_then(Value::as_object).cloned().unwrap_or_default() {
        if read_entity_tab(&json!({k.clone(): v.clone()})).is_ok() { out[k] = v; }
    }
    out
}

/// (Pass 1b) The project's saved "Answer in" choice, `auto` / a code / `other:<name>`; None when the GM never chose
pub(crate) fn output_language(db: &Connection, wid: i64, pid: i64) -> Option<String> {
    load_raw(db, wid, pid).get("output_language").and_then(Value::as_str).and_then(super::language::valid)
}

/// "Look at pictures" of this project: `auto` (the default), `tagged` or `off`
pub(crate) fn look_pictures(db: &Connection, wid: i64, pid: i64) -> String {
    load_raw(db, wid, pid).get("look_pictures").and_then(Value::as_str).filter(|l| super::entity_pictures::SETTINGS.contains(l)).unwrap_or("auto").to_string()
}

/// The choice the Entities tab goes by: the project's, else the tab's own old setting (`en` or `ru`), else Automatic
pub(crate) fn entity_output_language(db: &Connection, wid: i64, pid: i64) -> String {
    output_language(db, wid, pid).unwrap_or_else(|| match project_entity_tab(db, wid, pid)["language"].as_str() {
        Some(l @ ("en" | "ru")) => l.to_string(),
        _ => "auto".to_string(),
    })
}

/// Check and store the ask and variant keys of a settings POST into `saved`
fn save_ask_keys(saved: &mut Value, input: &Map<String, Value>) -> Result<(), String> {
    if let Some(v) = input.get("prefs") {
        saved["prefs"] = json!(read_prefs(v)?);
    }
    if let Some(v) = input.get("run") {
        // a partial update, like the composer's; null forgets them
        if v.is_null() { saved["run"] = json!({}); } else {
            let new = read_run(v)?;
            let mut cur = saved.get("run").and_then(Value::as_object).cloned().unwrap_or_default();
            cur.extend(new);
            saved["run"] = Value::Object(cur);
        }
    }
    if let Some(v) = input.get("composer") {
        // a partial update merges into what is saved; null clears everything ("Reset options")
        if v.is_null() { saved["composer"] = json!({}); } else {
            let new = read_composer(v)?;
            let mut cur = saved.get("composer").and_then(Value::as_object).cloned().unwrap_or_default();
            for (k, x) in new.as_object().cloned().unwrap_or_default() { cur.insert(k, x); }
            // the image model last picked by hand stays known after the list goes back to Automatic
            if let Some(m) = new.get("image_model").and_then(Value::as_str).filter(|m| *m != "auto") { saved["image_last"] = json!(m); }
            saved["composer"] = Value::Object(cur);
        }
    }
    if let Some(v) = input.get("entity_tab") {
        // a partial update, like the composer's; null goes back to the defaults
        if v.is_null() { saved["entity_tab"] = json!({}); } else {
            let new = read_entity_tab(v)?;
            let mut cur = saved.get("entity_tab").and_then(Value::as_object).cloned().unwrap_or_default();
            cur.extend(new);
            saved["entity_tab"] = Value::Object(cur);
        }
    }
    if let Some(v) = input.get("output_language") {
        match v.as_str().and_then(super::language::valid) {
            Some(l) => {
                saved["output_language"] = json!(l);
                // one choice from now on: the tab's old setting no longer counts
                if let Some(tab) = saved.get_mut("entity_tab").and_then(Value::as_object_mut) { tab.remove("language"); }
            }
            None => return Err("output_language must be auto, a language code or other:<name>".into()),
        }
    }
    if let Some(v) = input.get("look_pictures") {
        match v.as_str().filter(|l| super::entity_pictures::SETTINGS.contains(l)) {
            Some(l) => saved["look_pictures"] = json!(l),
            None => return Err("look_pictures must be auto, tagged or off".into()),
        }
    }
    if let Some(v) = input.get("auto_compact") {
        match v.as_bool() {
            Some(b) => saved["auto_compact"] = json!(b),
            None => return Err("auto_compact must be true or false".into()),
        }
    }
    for (k, (lo, hi)) in [("compact_at", super::compact::COMPACT_AT_RANGE), ("compact_keep", super::compact::KEEP_RECENT_RANGE)] {
        if let Some(v) = input.get(k) {
            match v.as_i64().filter(|n| (lo..=hi).contains(n)) {
                Some(n) => saved[k] = json!(n),
                None => return Err(format!("{k} must be a whole number from {lo} to {hi}")),
            }
        }
    }
    if let Some(v) = input.get("ask_mode") {
        match v.as_str() {
            Some(m) if ["never", "when_needed", "creation", "assume"].contains(&m) => saved["ask_mode"] = json!(m),
            _ => return Err("ask_mode must be never, when_needed, creation or assume".into()),
        }
    }
    for (k, lo, hi) in [("max_asks", 0, 3), ("variants", 1, 4)] {
        if let Some(v) = input.get(k) {
            match v.as_i64().filter(|n| (lo..=hi).contains(n)) {
                Some(n) => saved[k] = json!(n),
                None => return Err(format!("{k} must be a whole number from {lo} to {hi}")),
            }
        }
    }
    if let Some(v) = input.get("inline_variants") {
        match v.as_bool() {
            Some(f) => saved["inline_variants"] = json!(f),
            None => return Err("inline_variants must be true or false".into()),
        }
    }
    Ok(())
}

/// What a request explicitly asks for: its one-off `sampling` over the project's. A one-off that is not valid is ignored here (the route rejects it first).
pub(crate) fn explicit(db: &Connection, wid: i64, pid: i64, input: &Map<String, Value>) -> Map<String, Value> {
    let mut m = project_sampling(db, wid, pid);
    if let Some(one) = input.get("sampling") {
        for (k, v) in validate(one).unwrap_or_default() { m.insert(k, v); }
    }
    m
}

/// Each sampling value that will be used and the layer it came from (`request` / `project` / `profile` / `model` / `global`)
pub(crate) fn effective(b: &crate::ai::Backend, model: &str, think: bool, one_off: &Map<String, Value>, project: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let explicit = merged(one_off, project);
    let on = think && crate::ai::effort_for(b, model, &Map::new()) != "off";
    let lower = crate::model_profile::resolve(&b.options, &b.per_model, model, on, &Map::new());
    for (k, v, layer) in lower { out.insert(k.into(), json!({"value": v, "source": layer.name()})); }
    // repetition penalty, max output and seed have no profile: the model's override or the global setting
    let model_opts = b.per_model.get(model).and_then(|m| m.get("options")).and_then(Value::as_object);
    for k in ["repeat_penalty", "num_predict", "seed"] {
        if let Some(v) = model_opts.and_then(|m| m.get(k)).filter(|v| !v.is_null()) { out.insert(k.into(), json!({"value": v, "source": "model"})); }
        else if let Some(v) = b.options.get(k).filter(|v| !v.is_null()) { out.insert(k.into(), json!({"value": v, "source": "global"})); }
    }
    for (k, v) in &explicit {
        let source = if one_off.contains_key(k) { "request" } else { "project" };
        out.insert(k.clone(), json!({"value": v, "source": source}));
    }
    out
}

fn merged(one_off: &Map<String, Value>, project: &Map<String, Value>) -> Map<String, Value> {
    let mut m = project.clone();
    for (k, v) in one_off { m.insert(k.clone(), v.clone()); }
    m
}

/// The project's own model profile ("" = automatic): the Workbench selector
pub(crate) fn project_profile(db: &Connection, wid: i64, pid: i64) -> String {
    load_raw(db, wid, pid).get("profile").and_then(Value::as_str).filter(|p| crate::model_profile::by_id(p).is_some()).unwrap_or("").to_string()
}

/// The backend as this project's requests use it: with its chosen profile, when it chose one
pub(crate) fn backend_for(db: &Connection, wid: i64, pid: i64) -> Option<crate::ai::Backend> {
    let mut b = crate::ai::backend(db)?;
    let id = project_profile(db, wid, pid);
    if !id.is_empty() {
        b.per_model.insert(crate::model_profile::FORCED_KEY.into(), json!({"profile": id}));
    }
    Some(b)
}

/// Plain-words notices about values that lose to a stronger layer: a Settings value the profile replaces ("switch the profile off to use this"), and a profile
/// recommendation this project's own value replaces
pub(crate) fn notices(b: &crate::ai::Backend, model: &str, think: bool, one_off: &Map<String, Value>, project: &Map<String, Value>) -> Vec<Value> {
    if crate::model_profile::active(&b.per_model, model).is_none() { return vec![]; }
    let on = think && crate::ai::effort_for(b, model, &Map::new()) != "off";
    let explicit = merged(one_off, project);
    crate::model_profile::overridden(&b.options, &b.per_model, model, on, &explicit).into_iter()
        .filter(|o| matches!(o.layer, crate::model_profile::Layer::Model | crate::model_profile::Layer::Global | crate::model_profile::Layer::Profile))
        .map(|o| {
            let mut o = o;
            if o.winner == crate::model_profile::Layer::Request && !one_off.contains_key(o.key) { o.winner = crate::model_profile::Layer::Project; }
            json!({"key": o.key, "value": o.value, "source": o.layer.name(), "by": o.winner.name(), "by_value": o.winner_value, "message": crate::model_profile::overridden_text(&o)})
        }).collect()
}

fn short(v: &Value) -> String {
    match v.as_f64() {
        Some(f) if f.fract() == 0.0 && v.is_i64() => format!("{}", f as i64),
        Some(f) => { let s = format!("{f:.2}"); let s = s.trim_end_matches('0').trim_end_matches('.').to_string(); if s.contains('.') { s } else { format!("{s}.0") } }
        None => v.to_string(),
    }
}

/// "t1.0 p1.0 k0 m0.0" for the message's meta line
pub(crate) fn line(effective: &Map<String, Value>) -> String {
    let mut parts = vec![];
    for (k, tag) in [("temperature", "t"), ("top_p", "p"), ("top_k", "k"), ("min_p", "m"), ("repeat_penalty", "r"), ("num_predict", "n"), ("seed", "s")] {
        if let Some(v) = effective.get(k).and_then(|e| e.get("value")) {
            // top_k and seed print as whole numbers; the others with a decimal point
            let s = if matches!(k, "top_k" | "num_predict" | "seed") { v.as_f64().map(|f| format!("{}", f as i64)).unwrap_or_else(|| short(v)) } else { v.as_f64().map(|f| if f.fract() == 0.0 { format!("{f:.1}") } else { short(&json!(f)) }).unwrap_or_else(|| short(v)) };
            parts.push(format!("{tag}{s}"));
        }
    }
    parts.join(" ")
}

/// `GET|POST /api/ai/projects/{pid}/wb-settings`
pub(super) fn serve(cfg: &crate::config::Config, db: &Connection, wid: i64, pid: i64, post: bool, query_think: bool, input: &Map<String, Value>) -> Response<Body> {
    if !project_exists(db, wid, pid) {
        return detail(StatusCode::NOT_FOUND, "No such project in this world");
    }
    let mut b = backend_for(db, wid, pid);
    let model = b.as_ref().map(|b| b.model.clone()).unwrap_or_default();
    // what Studio really holds: its name is what the panel shows and what picks the profile
    let loaded = crate::model_profile::detected(&model);
    if post {
        let mut saved = load_raw(db, wid, pid);
        let think = input.get("think").and_then(Value::as_bool).unwrap_or(false);
        match input.get("action").and_then(Value::as_str).unwrap_or("") {
            "reset" => { saved["sampling"] = json!({}); }
            // "Use recommended": while the profile is on it already beats Settings, so the project's own values for the profile's keys are cleared and the profile's
            // apply live (and follow the thinking state); with the profile switched off the recommendation is stored as the project's own values
            "recommended" => {
                let prof = b.as_ref().and_then(|b| crate::model_profile::forced(&b.per_model)).or_else(|| crate::model_profile::for_model(&loaded));
                let Some(p) = prof else { return detail(StatusCode::UNPROCESSABLE_ENTITY, &format!("There is no recommendation for {}", if loaded.is_empty() { "this model" } else { &loaded })) };
                let off = b.as_ref().is_some_and(|b| crate::model_profile::forced(&b.per_model).is_none() && crate::model_profile::is_off(&b.per_model, &b.model));
                let quant = crate::model_profile::loaded_quant(&model);
                if off {
                    let mut m = saved.get("sampling").and_then(Value::as_object).cloned().unwrap_or_default();
                    m.extend(p.sampling_for(quant.as_deref(), think).to_options());
                    saved["sampling"] = Value::Object(m);
                } else if let Some(Value::Object(m)) = saved.get_mut("sampling") {
                    for k in crate::model_profile::SAMPLING_KEYS { m.remove(k); }
                }
            }
            "" => {}
            other => return detail(StatusCode::UNPROCESSABLE_ENTITY, &format!("Unknown action {}", clean(other, 40))),
        }
        if let Some(s) = input.get("sampling") {
            match validate(s) {
                Ok(m) => saved["sampling"] = Value::Object(m),
                Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, &e),
            }
        }
        if let Some(v) = input.get("profile") {
            match v.as_str() {
                Some("" | "auto") => { if let Some(o) = saved.as_object_mut() { o.remove("profile"); } }
                Some(id) if crate::model_profile::by_id(id).is_some() => saved["profile"] = json!(id),
                _ => return detail(StatusCode::UNPROCESSABLE_ENTITY, "There is no such model profile"),
            }
        }
        if let Some(v) = input.get("script_followup") {
            match v.as_bool() {
                Some(f) => saved["script_followup"] = json!(f),
                None => return detail(StatusCode::UNPROCESSABLE_ENTITY, "script_followup must be true or false"),
            }
        }
        if let Err(e) = save_ask_keys(&mut saved, input) {
            return detail(StatusCode::UNPROCESSABLE_ENTITY, &e);
        }
        let text = nd_render::py_dumps_compact(&saved);
        if db.execute("UPDATE ai_projects SET wb_settings_json=?1 WHERE id=?2 AND world_id=?3", params![text, pid, wid]).is_err() {
            return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the settings");
        }
    }
    b = backend_for(db, wid, pid);
    let think = if post { input.get("think").and_then(Value::as_bool).unwrap_or(false) } else { query_think };
    let project = project_sampling(db, wid, pid);
    let ask = project_ask(db, wid, pid);
    let compact = project_compact(db, wid, pid);
    let eff = b.as_ref().map(|b| effective(b, &model, think, &Map::new(), &project)).unwrap_or_default();
    let chosen = project_profile(db, wid, pid);
    let auto = crate::model_profile::for_model(&loaded);
    let prof = crate::model_profile::by_id(&chosen).or(auto);
    let off = chosen.is_empty() && b.as_ref().is_some_and(|b| crate::model_profile::is_off(&b.per_model, &b.model));
    reply(StatusCode::OK, &json!({
        "ok": true, "model": model, "writers": super::world_fit::writers(cfg, db), "kinds": super::entity_draft::kinds(db, wid), "detected": loaded, "automatic": auto.map(|p| p.name), "choice": if chosen.is_empty() { "auto" } else { &chosen },
        "profiles": crate::model_profile::all().into_iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
        "settings": {"sampling": project, "script_followup": project_followup(db, wid, pid), "ask_mode": ask.mode, "max_asks": ask.max_asks, "variants": ask.variants, "inline_variants": ask.inline, "auto_compact": compact.enabled, "compact_at": compact.at, "compact_keep": compact.keep, "prefs": project_prefs(db, wid, pid), "composer": project_composer(db, wid, pid), "run": project_run(db, wid, pid), "entity_tab": project_entity_tab(db, wid, pid), "output_language": output_language(db, wid, pid).unwrap_or_else(|| "auto".into()), "entity_output_language": entity_output_language(db, wid, pid), "look_pictures": look_pictures(db, wid, pid)},
        "effective": eff, "line": line(&eff), "notices": b.as_ref().map(|b| notices(b, &model, think, &Map::new(), &project)).unwrap_or_default(),
        "profile": prof.map(|p| json!({"id": p.id, "name": p.name, "off": off})),
        "recommended": prof.map(|p| Value::Object(p.sampling_for(crate::model_profile::loaded_quant(&model).as_deref(), think).to_options())),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_checked_and_empty_means_unset() {
        let ok = validate(&json!({"temperature": "0.8", "top_p": 1, "top_k": "", "min_p": null, "seed": 7, "repetition_penalty": 1.1})).unwrap();
        assert_eq!(ok.get("temperature"), Some(&json!(0.8)));
        assert_eq!(ok.get("repeat_penalty"), Some(&json!(1.1)));
        assert_eq!(ok.get("seed"), Some(&json!(7)));
        assert!(!ok.contains_key("top_k") && !ok.contains_key("min_p"));
        for (bad, word) in [(json!({"temperature": 3}), "Temperature must be between 0 and 2"), (json!({"top_p": 1.5}), "Top P"), (json!({"top_k": -1}), "Top K"),
            (json!({"min_p": 2}), "Min P"), (json!({"top_k": 1.5}), "whole number"), (json!({"temperature": "hot"}), "must be a number"), (json!({"bogus": 1}), "not a sampling setting")] {
            let e = validate(&bad).unwrap_err();
            assert!(e.contains(word), "{bad}: {e}");
        }
    }

    #[test]
    fn ask_keys_are_checked_and_defaults_are_the_recommended_ones() {
        let mut saved = json!({});
        assert!(save_ask_keys(&mut saved, json!({"ask_mode": "creation", "max_asks": 3, "variants": 4, "inline_variants": false}).as_object().unwrap()).is_ok());
        assert_eq!(saved, json!({"ask_mode": "creation", "max_asks": 3, "variants": 4, "inline_variants": false}));
        for bad in [json!({"ask_mode": "always"}), json!({"max_asks": 9}), json!({"max_asks": "2"}), json!({"variants": 0}), json!({"inline_variants": "yes"})] {
            assert!(save_ask_keys(&mut json!({}), bad.as_object().unwrap()).is_err(), "{bad}");
        }
        assert_eq!((DEFAULT_ASK_MODE, DEFAULT_MAX_ASKS, DEFAULT_VARIANTS, DEFAULT_INLINE_VARIANTS), ("when_needed", 2, 1, true));
    }

    #[test]
    fn the_meta_line_reads_compactly() {
        let e = json!({"temperature": {"value": 1.0, "source": "profile"}, "top_p": {"value": 1.0}, "top_k": {"value": 0}, "min_p": {"value": 0.05}});
        assert_eq!(line(e.as_object().unwrap()), "t1.0 p1.0 k0 m0.05");
        assert_eq!(line(&Map::new()), "");
    }
}
