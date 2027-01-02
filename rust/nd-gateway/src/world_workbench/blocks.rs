//! (SM-17) One repair path for the fenced blocks a chat answer may hold (`nd-draft`, `nd-stats`, `nd-file`, `nd-script`, `nd-text`, `nd-ask`, `chart`).
//!
//! * [`tidy`] puts a block that a small model wrote slightly wrong into the shape the readers expect: a fence after text on the same line, a literal `\n` after
//!   the info string, a closing fence glued to the JSON, a block left open at the end. No model is asked and nothing is added.
//! * [`block_end`] finds the closing fence, counting code fences written inside the block.
//! * [`unreadable`], [`repair_request`] and [`accept_repair`] are the one repair request for JSON that still cannot be read (`nd-draft`, `nd-stats`, `chart`).
//!   Scripts and files are never repaired.
use serde_json::{json, Value};

const KINDS: [&str; 8] = ["nd-note", "nd-draft", "nd-stats", "nd-file", "nd-script", "nd-text", "nd-ask", "chart"];
/// Blocks that hold one JSON value
const JSON_KINDS: [&str; 5] = ["nd-note", "nd-draft", "nd-stats", "nd-ask", "chart"];
/// The languages a fence written inside a block may name; a closing fence followed by other words is still the closing fence
const LANGUAGES: [&str; 24] = ["json", "js", "python", "py", "rust", "text", "txt", "md", "markdown", "yaml", "toml", "bash", "sh", "sql", "html", "css", "csv", "xml", "rhai", "c", "cpp", "java", "lua", "diff"];
/// The longest block a repair is asked for: a longer one could not be sent whole, or come back whole
pub(super) const REPAIR_MAX_CHARS: usize = 6000;
const FILE_FORMATS: [&str; 10] = ["pdf", "docx", "md", "html", "csv", "xlsx", "txt", "json", "zip", "svg"];
/// The most repair requests one answer may cost
pub(super) const MAX_REPAIRS: usize = 2;

/// The backticks a line starts with (however far it is indented) and what follows them; None when it is not a fence line
fn fence(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    let ticks = t.len() - t.trim_start_matches('`').len();
    (ticks >= 3).then(|| (ticks, t[ticks..].trim()))
}

fn kind_of(info: &str) -> Option<&'static str> {
    let word = info.split(|c: char| c.is_whitespace() || matches!(c, '{' | '[' | '\\')).next().unwrap_or("");
    KINDS.iter().copied().find(|k| *k == word)
}

/// Does a fence line inside a block open a code fence written there? In an entity text, a file or a script any bare language word does (`typescript`,
/// `mermaid`, `go`, `ini`): the block holds Markdown. Elsewhere only the known ones, so that words after a closing fence still close it.
fn opens_inner(kind: Option<&str>, line: &str, info: &str) -> bool {
    if LANGUAGES.contains(&info) { return true; }
    let glued = line.trim_start().trim_start_matches('`') == line.trim_start().trim_start_matches('`').trim_start();
    matches!(kind, Some("nd-text" | "nd-file" | "nd-script")) && glued && kind_of(info).is_none()
        && info.starts_with(|c: char| c.is_alphabetic()) && info.chars().all(|c| c.is_alphanumeric() || matches!(c, '+' | '-' | '#' | '_'))
}

/// The line that closes the block opened on `lines[open]`: a lone fence at least as long, not one that closes a fence written inside the block
pub(super) fn block_end(lines: &[&str], open: usize) -> Option<usize> {
    let (ticks, opening) = fence(lines[open])?;
    let kind = kind_of(opening);
    let mut inner = 0usize;
    for (j, line) in lines.iter().enumerate().skip(open + 1) {
        let Some((n, info)) = fence(line) else { continue };
        if info.is_empty() && n >= ticks {
            if inner == 0 { return Some(j); }
            inner -= 1;
        } else if opens_inner(kind, line, info) {
            inner += 1;
        }
    }
    None
}

/// The text after the literal `\n`s it starts with
fn after_newlines(mut s: &str) -> &str {
    while let Some(rest) = s.trim_start().strip_prefix("\\n") {
        s = rest;
    }
    s
}

fn before_newlines(mut s: &str) -> &str {
    while let Some(rest) = s.trim_end().strip_suffix("\\n") {
        s = rest;
    }
    s.trim_end()
}

/// An opening line with its body on it: `(info, body, what follows a fence that closes on the same line)`. A literal `\n` ends the info string; a JSON block
/// may also start its value right after the info string.
fn split_opening<'a>(info: &'a str, kind: &str) -> Option<(&'a str, &'a str, Option<&'a str>)> {
    let newline = info.find("\\n");
    let brace = JSON_KINDS.contains(&kind).then(|| info.find(['{', '['])).flatten();
    let at = match (newline, brace) { (Some(n), Some(b)) => n.min(b), (n, b) => n.or(b)? };
    let (head, rest) = (info[..at].trim_end(), after_newlines(&info[at..]).trim());
    Some(match rest.rfind("```") {
        Some(end) => (head, before_newlines(rest[..end].trim_end_matches('`')), Some(after_newlines(rest[end + 3..].trim_start_matches('`')).trim())),
        None => (head, rest, None),
    })
}

/// Where a known block starts after text on the same line, when the lines that follow make it clear that a block was meant and not only named
fn fence_after_text(line: &str, rest: &[&str]) -> Option<usize> {
    let at = line.find("```")?;
    let (before, from) = (&line[..at], &line[at..]);
    if before.trim().is_empty() || before.contains('`') { return None; }
    let info = from.trim_start_matches('`');
    let kind = kind_of(info)?;
    let tail = &info[kind.len()..];
    let glued = tail.starts_with("\\n") || (JSON_KINDS.contains(&kind) && tail.trim_start().starts_with(['{', '[']));
    if glued { return Some(at); }
    let next = rest.iter().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or("");
    let closed_later = rest.iter().any(|l| fence(l).is_some_and(|(_, i)| i.is_empty()));
    let meant = if kind == "nd-file" {
        closed_later && tail.split_whitespace().next().is_some_and(|f| FILE_FORMATS.contains(&f))
    } else if JSON_KINDS.contains(&kind) {
        tail.trim().is_empty() && next.starts_with(['{', '['])
    } else {
        (tail.trim().is_empty() || (kind == "nd-text" && tail.trim_start().starts_with("field:"))) && closed_later
    };
    meant.then_some(at)
}

/// The blocks of an answer in the shape the readers expect. `cut`: the answer did not finish (length limit or an error), so a file, a script or a statistics
/// request that is still open is left as written rather than run half made. An open `nd-ask` is left for the question repair.
pub(super) fn tidy(text: &str, cut: bool) -> String {
    if !text.contains("```") { return text.to_string(); }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 4);
    // the open block: its backticks, its kind ("" for any other code fence), the fences open inside it
    let mut open: Option<(usize, &str, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        let mut line: &str = line;
        if let Some((ticks, kind, inner)) = open {
            if let Some((n, info)) = fence(line).filter(|f| f.0 >= ticks) {
                if info.is_empty() {
                    open = (inner > 0).then(|| (ticks, kind, inner - 1));
                    out.push(line.to_string());
                    continue;
                }
                if kind.is_empty() {
                    out.push(line.to_string());
                    continue;
                }
                if opens_inner(Some(kind), line, info) {
                    open = Some((ticks, kind, inner + 1));
                    out.push(line.to_string());
                    continue;
                }
                // a new block, or words after the closing fence: the open block ends here
                out.push("`".repeat(ticks));
                open = None;
                if kind_of(info).is_none() {
                    out.push(line.trim_start()[n..].trim().to_string());
                    continue;
                }
            } else {
                if JSON_KINDS.contains(&kind) && kind != "nd-ask" && inner == 0 {
                    if let Some(body) = line.trim_end().strip_suffix("```").map(before_newlines).filter(|b| b.ends_with(['}', ']'])) {
                        out.push(body.to_string());
                        out.push("`".repeat(ticks));
                        open = None;
                        continue;
                    }
                }
                out.push(line.to_string());
                continue;
            }
        }
        if fence(line).is_none() {
            if let Some(at) = fence_after_text(line, &lines[i + 1..]) {
                out.push(line[..at].trim_end().to_string());
                line = &line[at..];
            }
        }
        let Some((ticks, info)) = fence(line) else {
            out.push(line.to_string());
            continue;
        };
        let Some(kind) = kind_of(info) else {
            open = Some((ticks, "", 0));
            out.push(line.to_string());
            continue;
        };
        match split_opening(info, kind) {
            Some((head, body, after)) => {
                out.push(format!("{}{head}", "`".repeat(ticks)));
                if !body.is_empty() { out.push(body.to_string()); }
                match after {
                    Some(after) => {
                        out.push("`".repeat(ticks));
                        if !after.is_empty() { out.push(after.to_string()); }
                    }
                    None => open = Some((ticks, kind, 0)),
                }
            }
            None => {
                open = Some((ticks, kind, 0));
                out.push(line.to_string());
            }
        }
    }
    if let Some((ticks, kind, _)) = open {
        let run_half_made = cut && matches!(kind, "nd-file" | "nd-script" | "nd-stats");
        // the page offers "Continue writing" for an entity text left open, so one that stops mid-sentence (or was cut) stays open
        let unfinished = kind == "nd-text" && (cut || !out.last().map_or("", |l| l.trim_end()).ends_with(['.', '!', '?', '…', '»', '"', '”', ')', '|', '。']));
        if !kind.is_empty() && kind != "nd-ask" && !run_half_made && !unfinished {
            while out.last().is_some_and(|l| l.trim().is_empty()) { out.pop(); }
            out.push("`".repeat(ticks));
        }
    }
    out.join("\n")
}

/// A closed `nd-draft`, `nd-stats` or `chart` block whose JSON the lenient readers cannot make sense of
pub(super) struct Broken {
    pub kind: &'static str,
    pub body: String,
    /// the lines between the fences: `from..to`
    from: usize,
    to: usize,
}

fn readable(kind: &str, body: &str) -> bool {
    match kind {
        "nd-draft" => super::drafts::items_of(body).iter().any(|o| ["name", "update", "entity_id", "id"].iter().any(|k| o.contains_key(*k))),
        "nd-note" => !super::notes::items_of(body).is_empty() && super::notes::items_of(body).iter().all(|o| o.contains_key("text") || o.contains_key("note") || o.contains_key("content")),
        "nd-stats" => crate::ai_stats::run::parse_object(body).is_some(),
        _ => super::chart::parse_spec(body).is_ok(),
    }
}

/// A chart that only the lenient parser reads (comments, bare keys), complete: written back as strict JSON, which the page can draw
fn strict_chart(body: &str) -> Option<String> {
    let p = crate::ai_stats::answer::parse_lenient_with(body, &|v| v.get("series").is_some()).filter(|p| !p.cut && p.value.get("series").is_some())?;
    Some(p.value.to_string())
}

/// The unreadable JSON blocks of `text`; `text` itself is rewritten where no model is needed
pub(super) fn unreadable(text: &mut String) -> Vec<Broken> {
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some((_, info)) = fence(&lines[i]) else {
            i += 1;
            continue;
        };
        let kind = ["nd-draft", "nd-note", "nd-stats", "chart"].into_iter().find(|k| info == *k);
        let view: Vec<&str> = lines.iter().map(String::as_str).collect();
        let Some(end) = block_end(&view, i) else {
            i += 1;
            continue;
        };
        if let Some(kind) = kind {
            let body = view[i + 1..end].join("\n");
            if !body.trim().is_empty() && !readable(kind, &body) {
                match (kind == "chart").then(|| strict_chart(&body)).flatten() {
                    Some(json) => {
                        lines.splice(i + 1..end, [json]);
                        i += 3;
                        continue;
                    }
                    None => found.push(Broken { kind, body, from: i + 1, to: end }),
                }
            }
        }
        i = end + 1;
    }
    *text = lines.join("\n");
    found
}

const REPAIR_SYSTEM: &str = "You repair a broken JSON block. The text was meant to be JSON but cannot be read. Reply with the corrected JSON only. Keep what is there; add nothing; drop a part that is cut off in the middle.";

/// The system prompt, the message and the schema of the repair request for one block
pub(super) fn repair_request(b: &Broken, kinds: &[String]) -> (String, String, Value) {
    let text = json!({"type": "string"});
    let (shape, schema) = match b.kind {
        "nd-draft" => {
            let mut schema = super::gen::entity_schema(kinds, &[]);
            let item = &mut schema["properties"]["entities"]["items"];
            item["properties"]["fields"] = json!({"type": "object"});
            item["properties"]["update"] = json!({"type": "integer"});
            item["required"] = json!(["name"]);
            // a repair gives back what was written: no length limit, which would cut it
            item["properties"]["body"] = json!({"type": "string"});
            (r#"{"entities": [{"name", "kind", "summary", "body", "secrets", "tags", "relations", "update"}]}"#, schema)
        }
        "nd-note" => (r#"{"notes": [{"to", "text", "visible_to_players"}]}"#, json!({"type": "object", "properties": {"notes": {"type": "array", "items": {"type": "object", "properties": {"to": text, "text": {"type": "string"}, "visible_to_players": {"type": "boolean"}}, "required": ["to", "text"]}}}, "required": ["notes"]})),
        "nd-stats" => (r#"{"entity_id": 12, "tier", "role", "party_size", "instruction"}"#, json!({"type": "object", "properties": {"entity_id": {"type": "integer"}, "tier": text, "power": text, "role": text, "party_size": {"type": "integer"}, "instruction": text, "read_media": {"type": "boolean"}}, "required": ["entity_id"]})),
        _ => (r#"{"type": "bar|line|area|pie|donut|scatter", "title", "x": {"label", "values": []}, "y": {"label"}, "series": [{"name", "values": []}], "unit"}"#, {
            let strings = json!({"type": "array", "items": {"type": "string"}});
            json!({"type": "object", "properties": {"type": {"type": "string", "enum": ["bar", "line", "area", "pie", "donut", "scatter"]}, "title": text, "x": {"type": "object", "properties": {"label": text, "values": strings}}, "y": {"type": "object", "properties": {"label": text}},
                "series": {"type": "array", "items": {"type": "object", "properties": {"name": text, "values": {"type": "array", "items": {"type": "number"}}}, "required": ["values"]}}, "unit": text}, "required": ["type", "series"]})
        }),
    };
    (format!("{REPAIR_SYSTEM} The shape: {shape}"), b.body.clone(), schema)
}

/// The answer length (`num_predict`) a repair of this block needs; None when the block is too long to repair
pub(super) fn repair_room(b: &Broken) -> Option<usize> {
    let chars = b.body.chars().count();
    (chars <= REPAIR_MAX_CHARS).then(|| (chars / 2 + 300).max(1500))
}

/// The words of a block's values, however they are escaped: what a repair must not lose
fn words(s: &str) -> std::collections::HashMap<String, usize> {
    const KEYS: [&str; 16] = ["entities", "items", "drafts", "name", "kind", "subtype", "summary", "body", "secrets", "tags", "aliases", "relations", "fields", "folder", "update", "type"];
    let s = s.replace("\\n", " ").replace("\\t", " ").replace("\\r", " ").to_lowercase();
    let mut out = std::collections::HashMap::new();
    for w in s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 1 && !KEYS.contains(w)) {
        *out.entry(w.to_string()).or_insert(0) += 1;
    }
    out
}

/// Does `items` still hold what the broken block held: as many entries, every `update` id, and (all but a few stray words of) its text
fn keeps(raw: &str, items: &[serde_json::Map<String, Value>], json: &str) -> bool {
    static NAME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static UPDATE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let names = NAME.get_or_init(|| regex::Regex::new(r#"(?i)["']?\bname["']?\s*:"#).expect("a fixed pattern")).find_iter(raw).count();
    let updates = UPDATE.get_or_init(|| regex::Regex::new(r#"(?i)\b(?:update|entity_id)["']?\s*[:=]\s*["']?(\d+)"#).expect("a fixed pattern"));
    let held: Vec<i64> = items.iter().filter_map(|o| ["update", "entity_id", "id"].iter().find_map(|k| o.get(*k).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))))).collect();
    let (before, after) = (words(raw), words(json));
    let total: usize = before.values().sum();
    let lost: usize = before.iter().map(|(w, n)| n.saturating_sub(after.get(w).copied().unwrap_or(0))).sum();
    items.len() >= names && updates.captures_iter(raw).all(|c| c[1].parse().is_ok_and(|id| held.contains(&id))) && lost <= total / 20
}

fn numbers(s: &str) -> Vec<f64> {
    s.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).filter_map(|n| n.trim_end_matches('.').parse().ok()).collect()
}

/// The repaired JSON, when it reads and holds nothing the broken block did not: an entity's name, a statistics request's entity id and a chart's numbers
/// must all be in the original text
pub(super) fn accept_repair(b: &Broken, reply: &str) -> Option<String> {
    let v = super::ask::parse_lenient(reply).filter(Value::is_object)?;
    let raw = b.body.to_lowercase();
    let known = numbers(&b.body);
    let ok = match b.kind {
        "nd-draft" => {
            let items = super::drafts::items_of(&v.to_string());
            !items.is_empty() && items.iter().all(|o| o.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty() && raw.contains(&n.trim().to_lowercase())))
                && items.iter().all(|o| o.get("update").and_then(Value::as_f64).is_none_or(|n| known.contains(&n)))
                && keeps(&b.body, &items, &v.to_string())
        }
        // a repair gives the notes back: every one to an entry the block named, its words the block's
        "nd-note" => {
            let items = super::notes::items_of(&v.to_string());
            let said = words(&b.body);
            !items.is_empty() && items.iter().all(|o| o.get("to").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty() && raw.contains(&n.trim().to_lowercase()))
                && o.get("text").and_then(Value::as_str).is_some_and(|t| words(t).keys().all(|w| said.contains_key(w)))
                && (o.get("visible_to_players") != Some(&Value::Bool(true)) || raw.contains("true")))
        }
        "nd-stats" => v.get("entity_id").and_then(Value::as_f64).is_some_and(|n| known.contains(&n)),
        _ => super::chart::normalize(&v).is_ok() && v["series"].as_array().is_some_and(|s| s.iter().all(|s| s["values"].as_array().is_some_and(|a| a.iter().all(|n| n.as_f64().is_some_and(|n| known.contains(&n)))))),
    };
    ok.then(|| v.to_string())
}

/// `text` with the lines between a block's fences replaced; blocks are replaced from the last to the first
pub(super) fn replaced(text: &str, b: &Broken, json: &str) -> String {
    let mut lines: Vec<&str> = text.split('\n').collect();
    lines.splice(b.from..b.to, [json]);
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_of_broken_blocks() {
        // (what the model wrote, the answer finished, what the readers get)
        let cases: &[(&str, bool, &str)] = &[
            // a block left open at the end of a finished answer
            ("Here.\n```nd-draft\n{\"name\":\"A\"}", false, "Here.\n```nd-draft\n{\"name\":\"A\"}\n```"),
            ("```nd-file md Notes\n# Camp", false, "```nd-file md Notes\n# Camp\n```"),
            ("```nd-script\nprint(1);\n\n", false, "```nd-script\nprint(1);\n```"),
            // a cut answer: nothing that would run half made is closed
            ("```nd-file md Notes\n# Camp", true, "```nd-file md Notes\n# Camp"),
            ("```nd-script\nprint(1);", true, "```nd-script\nprint(1);"),
            ("```nd-stats\n{\"entity_id\": 1", true, "```nd-stats\n{\"entity_id\": 1"),
            ("```nd-draft\n{\"name\":\"A\"", true, "```nd-draft\n{\"name\":\"A\"\n```"),
            // an open question block belongs to the question repair
            ("```nd-ask\n{\"questions\":[", false, "```nd-ask\n{\"questions\":["),
            // a fence after text on the same line
            ("Here is the draft: ```nd-draft\n{\"name\":\"A\"}\n```", false, "Here is the draft:\n```nd-draft\n{\"name\":\"A\"}\n```"),
            ("A file: ```nd-file pdf Camp\n# Camp\n```", false, "A file:\n```nd-file pdf Camp\n# Camp\n```"),
            // ...but not one that is only talked about
            ("I can write a ```nd-draft block for you.", false, "I can write a ```nd-draft block for you."),
            ("Use `code` or ```nd-script\nlike this", false, "Use `code` or ```nd-script\nlike this"),
            // a literal \n after the info string (the old prompt examples)
            ("```nd-stats\\n{\"entity_id\":12}\\n```", false, "```nd-stats\n{\"entity_id\":12}\n```"),
            ("Stats: ```nd-stats\\n{\"entity_id\":12}\\n``` done", false, "Stats:\n```nd-stats\n{\"entity_id\":12}\n```\ndone"),
            ("```nd-draft {\"name\":\"A\"}```", false, "```nd-draft\n{\"name\":\"A\"}\n```"),
            ("```chart\\n{\"type\":\"bar\"}", false, "```chart\n{\"type\":\"bar\"}\n```"),
            // escapes inside the JSON stay
            ("```nd-draft\n{\"name\":\"A\",\"body\":\"one\\ntwo\"}\n```", false, "```nd-draft\n{\"name\":\"A\",\"body\":\"one\\ntwo\"}\n```"),
            // the closing fence glued to the JSON, or followed by words
            ("```nd-draft\n{\"name\":\"A\"}```\nDone.", false, "```nd-draft\n{\"name\":\"A\"}\n```\nDone."),
            ("```nd-draft\n{\"name\":\"A\"}\n``` That is Anna.", false, "```nd-draft\n{\"name\":\"A\"}\n```\nThat is Anna."),
            // a second block starts before the first was closed
            ("```nd-draft\n{\"name\":\"A\"}\n```nd-script\nprint(1);\n```", false, "```nd-draft\n{\"name\":\"A\"}\n```\n```nd-script\nprint(1);\n```"),
            // code written inside a file
            ("```nd-file md Howto\n```python\nx = 1\n```\nend\n```", false, "```nd-file md Howto\n```python\nx = 1\n```\nend\n```"),
            // other code is left alone
            ("```python\nprint('```nd-draft')", false, "```python\nprint('```nd-draft')"),
        ];
        for (wrote, cut, want) in cases {
            assert_eq!(&tidy(wrote, *cut), want, "{wrote:?} cut={cut}");
            assert_eq!(&tidy(want, *cut), want, "tidying twice: {want:?}");
        }
    }

    #[test]
    fn an_entity_text_that_stops_mid_sentence_stays_open() {
        for (body, cut, closed) in [("The barracks hold soldiers who", false, false), ("They rotate at dusk.", false, true), ("They rotate at dusk.", true, false)] {
            let text = format!("```nd-text field: description\n{body}");
            assert_eq!(tidy(&text, cut), if closed { format!("{text}\n```") } else { text.clone() }, "{body} {cut}");
        }
    }

    #[test]
    fn the_closing_fence_is_the_one_after_the_inner_fences() {
        let lines: Vec<&str> = "```nd-file md Howto\n```python\nx = 1\n```\nend\n```\nafter".split('\n').collect();
        assert_eq!(block_end(&lines, 0), Some(5));
        assert_eq!(block_end(&["```nd-draft", "{}"], 0), None);
    }

    #[test]
    fn a_fence_in_any_language_stays_inside_a_text() {
        for lang in ["typescript", "mermaid", "go", "ini", "c++"] {
            for head in ["nd-file md Howto", "nd-text field: description"] {
                let text = format!("```{head}\n```{lang}\nx = 1\n```\nThe end.\n```");
                assert_eq!(tidy(&text, false), text, "{head} {lang}");
                assert_eq!(block_end(&text.split('\n').collect::<Vec<_>>(), 0), Some(5), "{head} {lang}");
            }
        }
        // words after a closing fence still close the block
        assert_eq!(tidy("```nd-file md N\nText.\n``` Done", false), "```nd-file md N\nText.\n```\nDone");
    }

    #[test]
    fn a_repair_that_loses_entries_text_or_an_id_is_refused() {
        let broken = |body: &str| Broken { kind: "nd-draft", body: body.into(), from: 0, to: 0 };
        let two = broken(r#"[{"name": "Anna", "body": "She forges swords for the guard."} {"name": "Boris", "update": 901, "body": "He sells them."}]"#);
        let anna = r#"{"name":"Anna","body":"She forges swords for the guard."}"#;
        let boris = r#"{"name":"Boris","update":901,"body":"He sells them."}"#;
        assert!(accept_repair(&two, &format!("{{\"entities\":[{anna},{boris}]}}")).is_some());
        for (why, reply) in [("an entry", format!("{{\"entities\":[{anna}]}}")), ("text", format!("{{\"entities\":[{{\"name\":\"Anna\",\"body\":\"She forges.\"}},{boris}]}}")),
            ("an id", format!("{{\"entities\":[{anna},{{\"name\":\"Boris\",\"body\":\"He sells them.\"}}]}}"))] {
            assert_eq!(accept_repair(&two, &reply), None, "{why} was lost");
        }
        // a long block is not sent in part, and the grammar puts no limit on what comes back
        assert!(repair_room(&two).is_some() && repair_room(&broken(&"word ".repeat(2000))).is_none());
        let (_, sent, schema) = repair_request(&two, &[]);
        assert_eq!(sent, two.body);
        assert!(schema["properties"]["entities"]["items"]["properties"]["body"].get("maxLength").is_none(), "{schema}");
    }

    #[test]
    fn only_unreadable_json_is_repaired_and_nothing_is_added() {
        let mut text = "```nd-script\nlet = ;\n```\n```nd-draft\n{\"name\":\"A\"}\n```\n```nd-stats\nentity twelve: 12\n```\n```chart\n{type: \"bar\", series: [{values: [1, 2]}]}\n```".to_string();
        let broken = unreadable(&mut text);
        assert_eq!(broken.iter().map(|b| b.kind).collect::<Vec<_>>(), ["nd-stats"], "{text}");
        assert!(text.contains("\"series\""), "the chart the lenient parser reads was rewritten without a model: {text}");
        assert_eq!(accept_repair(&broken[0], "{\"entity_id\": 12}"), Some("{\"entity_id\":12}".into()));
        assert_eq!(accept_repair(&broken[0], "{\"entity_id\": 13}"), None, "an id the block never named");
        assert_eq!(accept_repair(&broken[0], "Sorry."), None);
        assert!(replaced(&text, &broken[0], "{\"entity_id\":12}").contains("```nd-stats\n{\"entity_id\":12}\n```"));
        let draft = Broken { kind: "nd-draft", body: "name Anna, a smith".into(), from: 0, to: 0 };
        assert!(accept_repair(&draft, "{\"entities\":[{\"name\":\"Anna\",\"summary\":\"a smith\"}]}").is_some());
        assert!(accept_repair(&draft, "{\"entities\":[{\"name\":\"Boris\"}]}").is_none());
        let chart = Broken { kind: "chart", body: "bar a 3 b 4".into(), from: 0, to: 0 };
        assert!(accept_repair(&chart, "{\"type\":\"bar\",\"x\":{\"values\":[\"a\",\"b\"]},\"series\":[{\"values\":[3,4]}]}").is_some());
        assert!(accept_repair(&chart, "{\"type\":\"bar\",\"x\":{\"values\":[\"a\",\"b\"]},\"series\":[{\"values\":[3,5]}]}").is_none());
    }
}
