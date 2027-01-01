//! What the model proposes for a document part, read as data and made regular (docs/DOCUMENT_IMPORT.md).
//!
//! The model's answer is only ever parsed: its text is never run, never obeyed and never shown as HTML. `normalize` turns the shapes real models give
//! (`{"entities": [...]}`, a bare array, one entity object, `items`/`results`, aliases as a string, relations as `"Bob (ally)"`) into one shape;
//! `read_json` / `read_lines` plug that into the hardened ladder of `ai_stats::answer` (fenced JSON, prose around it, a cut-off answer closed at its last
//! complete entity, the plain list of the last try); `proposals_from` caps every field, maps the kind to one the GM asked for and checks the text against
//! the part it came from (a quote that is not in the document, a body whose words are not there, are flagged — never silently trusted).

use crate::ai_stats::answer::{parse_lenient_with, Parsed};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub const MAX_NAME: usize = 120;
pub const MAX_SUMMARY: usize = 500;
pub const MAX_BODY: usize = 60_000;
pub const LONG_BODY: usize = 8_000;
pub const MAX_QUOTE: usize = 300;
/// The warnings of the quote guard (docs/IMPORT_PLAN.md IM-21): an entry that has either starts unticked in the review.
pub const NO_QUOTE_WARNING: &str = "No quote from the document: check it against the source.";
pub const WORDING_WARNING: &str = "Much of the wording is not in the document text";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Relation {
    pub to: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// One entity the model found.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Proposal {
    pub name: String,
    pub kind: String,
    pub subtype: String,
    pub aliases: Vec<String>,
    pub summary: String,
    pub body: String,
    pub tags: Vec<String>,
    pub relations: Vec<Relation>,
    pub pages: Vec<u32>,
    pub sections: Vec<String>,
    pub quote: String,
    /// "high", "medium" or "low"
    pub confidence: String,
    pub warnings: Vec<String>,
    /// the answer that held this entry was cut off
    pub cut: bool,
    // ── what a structured reader (docs/IMPORT_PLAN.md IM-10) knows and a model never does; every field has a default so stored proposals still read ──
    /// the folder inside the archive the entry came from (empty = the job's folder)
    #[serde(default)]
    pub folder: String,
    /// the archive file (and line) the entry was read from
    #[serde(default)]
    pub source: Option<Source>,
    /// an id the source gave it (`nd_id` of an nd-world export, an `id` column), used by re-import tracking
    #[serde(default)]
    pub external_id: String,
    /// custom fields by template field id or label
    #[serde(default)]
    pub fields: Map<String, Value>,
    /// the archive items (pictures, clips) the entry names or sits beside
    #[serde(default)]
    pub media: Vec<MediaRef>,
    /// raw link targets (`[[Target]]`, relative `.md` links) resolved after everything exists
    #[serde(default)]
    pub links: Vec<LinkRef>,
    /// "" = follow the job (the GM-only default); an imported file never decides visibility on its own
    #[serde(default)]
    pub visibility: String,
    /// sha256 of the source text (a note, a table row), for re-import tracking
    #[serde(default)]
    pub content_sha256: String,
    /// the slug of the field template the entry used in the world it was exported from
    #[serde(default)]
    pub template: String,
    /// GM-only notes an nd-world export carried for the entry (imported as GM-only notes, once each)
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Where a structured entry was read from.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Source {
    pub item_idx: i64,
    pub path: String,
    #[serde(default)]
    pub line: u32,
}

/// A picture or clip a note or table row names: the archive item and how it was matched (`explicit` = the file says so, `name` = same name as the entity).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MediaRef {
    pub item_idx: i64,
    #[serde(default)]
    pub how: String,
}

/// A link a note makes: the target as written, and the frontmatter key it came from (the relation label), if any.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LinkRef {
    pub target: String,
    #[serde(default)]
    pub label: String,
}

// ── reading the model's answer ───────────────────────────────────────────────────────────────────────────────────────

const WRAPPERS: [&str; 5] = ["entities", "items", "results", "entries", "proposals"];

/// Is this the object we want: the wrapper, or a single entity?
pub fn is_shape(v: &Value) -> bool {
    v.as_object().is_some_and(|o| WRAPPERS.iter().any(|k| o.get(*k).is_some_and(Value::is_array)) || (o.contains_key("name") && (o.contains_key("kind") || o.contains_key("body") || o.contains_key("summary"))))
}

/// Find the object in an answer; a bare array (`[ {...}, {...} ]`) is wrapped first.
pub fn read_json(raw: &str) -> Option<Parsed> {
    // a bare array (`[ {...}, {...} ]`, the `[` coming before any `{`) is wrapped first, or its first element would be read as the answer
    let (t, _) = crate::ai::strip_leaked_reasoning(raw);
    if let Some(open) = t.find('[') {
        if t.find('{').is_none_or(|b| open < b) {
            let wrapped = format!("{{\"entities\": {}}}", &t[open..]);
            if let Some(p) = parse_lenient_with(&wrapped, &is_shape).filter(|p| is_shape(&p.value)) {
                return Some(p);
            }
        }
    }
    parse_lenient_with(raw, &is_shape).filter(|p| is_shape(&p.value))
}

pub(crate) fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(a) => a.iter().map(text_of).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"),
        other => other.to_string(),
    }
}

fn list_of(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().map(text_of).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        Some(Value::String(s)) => s.split([',', ';', '\n']).map(|x| x.trim().trim_start_matches(['-', '*', '#']).trim().to_string()).filter(|x| !x.is_empty()).collect(),
        _ => vec![],
    }
}

pub(crate) fn relations_of(v: Option<&Value>) -> Vec<Value> {
    let items: Vec<Value> = match v {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(s)) => s.split([';', '\n']).map(|x| json!(x)).collect(),
        Some(Value::Object(m)) => m.iter().map(|(k, v)| json!({"to": k, "type": text_of(v)})).collect(),
        _ => vec![],
    };
    items
        .into_iter()
        .filter_map(|r| match r {
            Value::Object(m) => {
                let to = m.get("to").or_else(|| m.get("target")).or_else(|| m.get("name")).or_else(|| m.get("entity")).map(text_of).unwrap_or_default();
                let ty = m.get("type").or_else(|| m.get("relation")).or_else(|| m.get("kind")).or_else(|| m.get("label")).map(text_of).unwrap_or_default();
                (!to.trim().is_empty()).then(|| json!({"to": to.trim(), "type": ty.trim()}))
            }
            Value::String(s) => {
                let s = s.trim();
                if s.is_empty() {
                    return None;
                }
                // "Bob (ally of)" / "ally of: Bob" / "Bob - ally of"
                if let (Some(a), Some(b)) = (s.find('('), s.rfind(')')) {
                    if a < b {
                        return Some(json!({"to": s[..a].trim(), "type": s[a + 1..b].trim()}));
                    }
                }
                if let Some((x, y)) = s.split_once(':') {
                    return Some(json!({"to": y.trim(), "type": x.trim()}));
                }
                if let Some((x, y)) = s.split_once(" - ") {
                    return Some(json!({"to": x.trim(), "type": y.trim()}));
                }
                Some(json!({"to": s, "type": ""}))
            }
            _ => None,
        })
        .collect()
}

fn pages_of(v: Option<&Value>) -> Vec<Value> {
    match v {
        Some(Value::Number(n)) => n.as_u64().map(|n| vec![json!(n)]).unwrap_or_default(),
        Some(Value::String(s)) => s.split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse::<u64>().ok()).take(40).map(|n| json!(n)).collect(),
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok()))).take(40).map(|n| json!(n)).collect(),
        _ => vec![],
    }
}

pub(crate) fn entity_object(o: &Map<String, Value>) -> Option<Value> {
    let name = o.get("name").or_else(|| o.get("title")).or_else(|| o.get("entity")).map(text_of).unwrap_or_default();
    if name.trim().is_empty() {
        return None;
    }
    let mut m = Map::new();
    m.insert("name".into(), json!(name.trim()));
    for k in ["kind", "subtype", "summary", "quote", "confidence", "section"] {
        let alias = match k {
            "kind" => o.get("kind").or_else(|| o.get("type")).or_else(|| o.get("category")),
            "summary" => o.get("summary").or_else(|| o.get("description")),
            "quote" => o.get("quote").or_else(|| o.get("source_quote")),
            other => o.get(other),
        };
        m.insert(k.into(), json!(alias.map(text_of).unwrap_or_default().trim()));
    }
    m.insert("body".into(), json!(o.get("body").or_else(|| o.get("text")).or_else(|| o.get("content")).or_else(|| o.get("details")).map(text_of).unwrap_or_default().trim_matches(['\n', '\r']).to_string()));
    m.insert("aliases".into(), json!(list_of(o.get("aliases").or_else(|| o.get("also_known_as")).or_else(|| o.get("alias")))));
    m.insert("tags".into(), json!(list_of(o.get("tags"))));
    m.insert("relations".into(), json!(relations_of(o.get("relations").or_else(|| o.get("related")))));
    m.insert("pages".into(), json!(pages_of(o.get("page").or_else(|| o.get("pages")))));
    Some(Value::Object(m))
}

/// The entries of an answer, however it was wrapped.
pub(crate) fn raw_list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => match WRAPPERS.iter().find_map(|k| o.get(*k).and_then(Value::as_array)) {
            Some(a) => a.clone(),
            None if o.contains_key("name") => vec![v.clone()],
            None => vec![],
        },
        _ => vec![],
    }
}

/// The answer as `{"entities": [regular objects]}`. Anything that is not an entity is dropped.
pub fn normalize(v: Value) -> Value {
    let list = raw_list(&v);
    json!({"entities": list.iter().filter_map(|e| e.as_object().and_then(entity_object)).collect::<Vec<_>>()})
}

// ── the plain list of the last try ───────────────────────────────────────────────────────────────────────────────────

/// `=== Name` blocks of `key: value` lines, with `body:` followed by Markdown until the next `===`. None when no block is found.
pub fn read_lines(raw: &str) -> Option<Value> {
    let (t, _) = crate::ai::strip_leaked_reasoning(raw);
    let mut ents: Vec<Value> = Vec::new();
    let mut cur: Option<Map<String, Value>> = None;
    let mut in_body = false;
    let mut body = String::new();
    let finish = |cur: &mut Option<Map<String, Value>>, body: &mut String, ents: &mut Vec<Value>| {
        if let Some(mut m) = cur.take() {
            m.insert("body".into(), json!(body.trim_matches(['\n', '\r']).to_string()));
            if let Some(e) = entity_object(&m) {
                ents.push(e);
            }
        }
        body.clear();
    };
    for line in t.lines() {
        let tl = line.trim_end();
        let tt = tl.trim();
        if tt.starts_with("```") && !in_body {
            continue;
        }
        if let Some(name) = tt.strip_prefix("===") {
            finish(&mut cur, &mut body, &mut ents);
            let name = name.trim().trim_matches('=').trim().trim_matches('*').trim();
            if !name.is_empty() {
                let mut m = Map::new();
                m.insert("name".into(), json!(name));
                cur = Some(m);
            }
            in_body = false;
            continue;
        }
        let Some(m) = cur.as_mut() else { continue };
        if in_body {
            body.push_str(tl);
            body.push('\n');
            continue;
        }
        let stripped = tt.trim_start_matches(['-', '*', '•']).trim().replace("**", "");
        if let Some((k, v)) = stripped.split_once(':') {
            let k = k.trim().to_lowercase().replace(' ', "_");
            let v = v.trim();
            match k.as_str() {
                "body" => {
                    in_body = true;
                    if !v.is_empty() {
                        body.push_str(v);
                        body.push('\n');
                    }
                }
                "kind" | "type" | "subtype" | "summary" | "quote" | "confidence" | "section" | "page" | "pages" | "aliases" | "tags" | "relations" => {
                    m.insert(if k == "type" { "kind".into() } else { k }, json!(v));
                }
                _ => {}
            }
        }
    }
    finish(&mut cur, &mut body, &mut ents);
    (!ents.is_empty()).then(|| json!({"entities": ents}))
}

// ── turning the regular answer into proposals ────────────────────────────────────────────────────────────────────────

/// At most `n` characters, never ending between a letter and its marks (nd-render plain.rs).
fn clip(s: &str, n: usize) -> String {
    let Some((end, _)) = s.char_indices().nth(n) else { return s.to_string() };
    use unicode_segmentation::UnicodeSegmentation;
    let whole = s.grapheme_indices(true).map(|(i, _)| i).take_while(|i| *i <= end).last().unwrap_or(0);
    // one letter longer than the whole limit is cut: the limit is what the database takes
    s[..if whole == 0 { end } else { whole }].to_string()
}

/// A line of text for a name, a tag: control characters out, spaces folded.
pub fn one_line(s: &str, n: usize) -> String {
    clip(&s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" "), n)
}

/// Body text: control characters except newlines and tabs out, `\r\n` as `\n`.
pub fn clean_body(s: &str, n: usize) -> String {
    clip(&s.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).collect::<String>(), n)
}

/// The kind the GM's list has for what the model wrote (it often says "npc", "place", "faction", "monster"); None when it is not one of `allowed`.
pub fn map_kind(raw: &str, allowed: &[String]) -> Option<(String, String)> {
    let k0 = raw.trim().to_lowercase();
    let singular = if k0.ends_with("ies") { format!("{}y", &k0[..k0.len() - 3]) } else if k0.ends_with('s') && !k0.ends_with("ss") { k0[..k0.len() - 1].to_string() } else { k0.clone() };
    let base = |k: &str| -> Option<(&'static str, &'static str)> {
        Some(match k {
            "npc" => ("character", "NPC"),
            "villain" => ("character", "villain"),
            "ally" => ("character", "ally"),
            "pc" | "player character" => ("character", "PC"),
            "person" | "people" | "character" | "figure" => ("character", ""),
            "place" | "location" | "city" | "town" | "region" | "site" | "building" | "district" | "area" | "settlement" => ("location", ""),
            "organization" | "organisation" | "faction" | "group" | "guild" | "company" | "corporation" | "gang" | "order" => ("organization", ""),
            "creature" | "monster" | "beast" | "animal" | "enemy" => ("creature", ""),
            "item" | "object" | "weapon" | "artifact" | "equipment" | "gear" | "treasure" => ("item", ""),
            "event" | "scene" | "happening" | "battle" | "incident" => ("event", ""),
            "note" | "quest" | "hook" | "plot" | "lore" | "rule" | "other" | "misc" | "idea" | "thread" | "secret" | "clue" => ("note", ""),
            "feat" => ("feat", ""),
            "race" | "species" | "ancestry" => ("race", ""),
            "profession" | "class" | "job" | "occupation" => ("profession", ""),
            _ => return None,
        })
    };
    match base(&k0).or_else(|| base(&singular)) {
        Some((kind, sub)) => allowed.iter().find(|a| a.as_str() == kind).map(|a| (a.clone(), sub.to_string())),
        None => allowed.iter().find(|a| a.to_lowercase() == k0).map(|a| (a.clone(), String::new())),
    }
}

fn norm_text(s: &str) -> String {
    s.chars().map(|c| match c { '“' | '”' | '„' | '«' | '»' => '"', '‘' | '’' | '‚' => '\'', '–' | '—' => '-', c => c }).collect::<String>().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn words(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 4).map(|w| w.to_lowercase()).collect()
}

/// What the proposals of one part are, checked against the text of that part. `kinds` are the kinds the GM wants (non-empty), `default_kind` stands in for
/// a kind the model left out or got wrong, `known_subtypes` maps a kind to the subtypes the app offers. Returns the proposals and how many were left out
/// because their kind was not wanted.
pub fn proposals_from(v: &Value, chunk_text: &str, kinds: &[String], default_kind: &str, known_subtypes: &dyn Fn(&str) -> Vec<String>, chunk: &super::chunk::Chunk, base: usize) -> (Vec<Proposal>, usize) {
    let pages = (chunk.page, chunk.page_end);
    let lower = chunk_text.to_lowercase();
    let locate = |needle: &str| -> Option<usize> {
        let n = needle.trim().to_lowercase();
        if n.chars().count() < 3 {
            return None;
        }
        let n: String = n.chars().take(60).collect();
        lower.find(&n).map(|b| lower[..b].chars().count())
    };
    let mut out = Vec::new();
    let mut left_out = 0;
    let hay = norm_text(chunk_text);
    let hay_words = words(chunk_text);
    for e in v.get("entities").and_then(Value::as_array).cloned().unwrap_or_default() {
        let s = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let name = one_line(&s("name"), MAX_NAME);
        if name.is_empty() {
            continue;
        }
        let raw_kind = s("kind");
        let mapped = map_kind(&raw_kind, kinds);
        let (kind, mut subtype, mut warnings) = match mapped {
            Some((k, st)) => (k, st, vec![]),
            None if raw_kind.trim().is_empty() => (default_kind.to_string(), String::new(), vec!["The model gave no kind: the default kind was used.".to_string()]),
            None => {
                // a real kind the GM did not ask for is left out; a made-up one falls back to the default kind
                if map_kind(&raw_kind, &["character", "location", "organization", "creature", "event", "item", "note", "feat", "race", "profession"].map(String::from)).is_some() {
                    left_out += 1;
                    continue;
                }
                (default_kind.to_string(), String::new(), vec![format!("The kind “{}” is not one of this world's kinds: the default kind was used.", one_line(&raw_kind, 30))])
            }
        };
        let given_subtype = one_line(&s("subtype"), 64);
        if !given_subtype.is_empty() {
            if let Some(known) = known_subtypes(&kind).into_iter().find(|k| k.eq_ignore_ascii_case(&given_subtype)) {
                subtype = known;
            }
        }
        let body = clean_body(&s("body"), MAX_BODY);
        let summary = one_line(&s("summary"), MAX_SUMMARY);
        let mut quote = one_line(&s("quote"), MAX_QUOTE);
        if !quote.is_empty() && !hay.contains(&norm_text(&quote)) {
            warnings.push("The quote the model gave is not in the document text.".into());
            quote.clear();
        }
        if quote.is_empty() {
            warnings.push(NO_QUOTE_WARNING.into());
        }
        let confidence = match s("confidence").to_lowercase().as_str() {
            "high" => "high",
            "low" => "low",
            _ => "medium",
        }
        .to_string();
        if confidence == "low" {
            warnings.push("The model is not sure about this one.".into());
        }
        let bw = words(&body);
        if bw.len() >= 8 {
            let found = bw.iter().filter(|w| hay_words.contains(*w)).count();
            if (found as f64) < 0.6 * bw.len() as f64 {
                warnings.push(format!("{WORDING_WARNING}: check it against the source."));
            }
        }
        if body.chars().count() > LONG_BODY {
            warnings.push(format!("Very long ({} characters).", body.chars().count()));
        }
        if body.trim().is_empty() && summary.trim().is_empty() {
            warnings.push("Nothing but a name: the model found no text for it.".into());
        }
        // where in the document it is: the piece that holds its quote, else the start of its body, else its name
        let raw_quote = s("quote");
        let found = locate(&raw_quote).or_else(|| locate(&s("body"))).or_else(|| locate(&name)).and_then(|at| chunk.mark_at(base + at).cloned());
        let mut page_list: Vec<u32> = e.get("pages").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|n| n as u32).collect()).unwrap_or_default();
        if let (Some(a), Some(b)) = (pages.0, pages.1.or(pages.0)) {
            // a page the model made up (outside the part's own pages) is dropped; the piece it was found in says its page
            page_list.retain(|p| *p >= a && *p <= b);
            if let Some(pg) = found.as_ref().and_then(|m| m.page) {
                page_list = vec![pg];
            } else if page_list.is_empty() {
                page_list = if a == b { vec![a] } else { vec![a, b] };
            }
        } else {
            page_list.clear();
        }
        let section_text = one_line(&s("section"), 200);
        let located_path = found.as_ref().map(|m| m.path.join(" > ")).filter(|p| !p.is_empty()).or_else(|| Some(chunk.path.join(" > ")).filter(|p| !p.is_empty()));
        let sections = match located_path {
            Some(p) => vec![p],
            None if !section_text.is_empty() => vec![section_text],
            None => vec![],
        };
        out.push(Proposal {
            name,
            kind,
            subtype,
            aliases: dedup(list_strings(e.get("aliases"), 8, 80)),
            summary,
            body,
            tags: dedup(list_strings(e.get("tags"), 12, 40).into_iter().map(|t| t.to_lowercase()).collect()),
            relations: e
                .get("relations")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|r| Some(Relation { to: one_line(r.get("to")?.as_str()?, MAX_NAME), kind: one_line(r.get("type").and_then(Value::as_str).unwrap_or(""), 64) })).filter(|r| !r.to.is_empty()).take(12).collect())
                .unwrap_or_default(),
            pages: page_list,
            sections,
            quote,
            confidence,
            warnings,
            cut: false,
            ..Default::default()
        });
    }
    (out, left_out)
}

fn list_strings(v: Option<&Value>, n: usize, each: usize) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(|s| one_line(s, each)).filter(|s| !s.is_empty()).take(n).collect()).unwrap_or_default()
}

fn dedup(v: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.into_iter().filter(|s| seen.insert(s.to_lowercase())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_proposal_json_still_reads() {
        // a proposal stored before the structured fields existed
        let old = r#"{"name":"Mira","kind":"character","subtype":"","aliases":[],"summary":"s","body":"b","tags":["x"],"relations":[],"pages":[1],"sections":[],"quote":"q","confidence":"high","warnings":[],"cut":false}"#;
        let p: Proposal = serde_json::from_str(old).unwrap();
        assert_eq!(p.name, "Mira");
        assert!(p.source.is_none() && p.fields.is_empty() && p.media.is_empty() && p.links.is_empty() && p.folder.is_empty() && p.external_id.is_empty());
        // and a new one round-trips
        let mut n = p.clone();
        n.source = Some(Source { item_idx: 3, path: "a/b.md".into(), line: 2 });
        n.fields.insert("hp".into(), json!("12"));
        n.media.push(MediaRef { item_idx: 4, how: "name".into() });
        let back: Proposal = serde_json::from_str(&serde_json::to_string(&n).unwrap()).unwrap();
        assert_eq!(back, n);
    }

    fn kinds() -> Vec<String> {
        ["character", "location", "organization", "creature", "event", "item", "note"].iter().map(|s| s.to_string()).collect()
    }
    fn subs(k: &str) -> Vec<String> {
        if k == "character" { vec!["NPC".into(), "PC".into(), "villain".into()] } else { vec![] }
    }

    #[test]
    fn the_usual_shapes_all_read() {
        let fenced = "```json\n{\"entities\":[{\"name\":\"Mira\",\"kind\":\"character\"}]}\n```";
        assert_eq!(normalize(read_json(fenced).unwrap().value)["entities"][0]["name"], "Mira");
        let prose = "Here you go:\n{\"entities\": [{\"name\": \"Mira\", \"kind\": \"npc\", \"aliases\": \"Cap, the Captain\"}]}\nHope that helps.";
        let n = normalize(read_json(prose).unwrap().value);
        assert_eq!(n["entities"][0]["aliases"], json!(["Cap", "the Captain"]));
        let bare = "[{\"name\":\"A\",\"kind\":\"item\"},{\"name\":\"B\",\"kind\":\"item\"}]";
        assert_eq!(normalize(read_json(bare).unwrap().value)["entities"].as_array().unwrap().len(), 2);
        let single = "{\"name\":\"Lone\",\"kind\":\"location\",\"description\":\"A rock.\"}";
        let n = normalize(read_json(single).unwrap().value);
        assert_eq!(n["entities"][0]["summary"], "A rock.");
        let rel = normalize(json!({"entities": [{"name": "A", "relations": ["Bob (ally of)", {"target": "Cy", "relation": "enemy"}, "member of: Guild"]}]}));
        assert_eq!(rel["entities"][0]["relations"], json!([{"to": "Bob", "type": "ally of"}, {"to": "Cy", "type": "enemy"}, {"to": "Guild", "type": "member of"}]));
        assert!(read_json("I found nothing to extract.").is_none());
    }

    #[test]
    fn a_cut_off_answer_keeps_the_entities_that_were_complete() {
        let cut = "{\"entities\":[{\"name\":\"Mira\",\"kind\":\"character\",\"summary\":\"Captain.\"},{\"name\":\"Pier\",\"kind\":\"location\",\"body\":\"The long pi";
        let p = read_json(cut).unwrap();
        assert!(p.cut);
        let n = normalize(p.value);
        assert_eq!(n["entities"][0]["name"], "Mira");
        assert!(n["entities"].as_array().unwrap().len() >= 1);
    }

    #[test]
    fn the_plain_list_reads_into_the_same_shape() {
        let raw = "=== Captain Mira\nkind: character\nsubtype: NPC\naliases: Cap; the Captain\ntags: ship, crew\nsummary: Commands the Gull.\npage: 2\nconfidence: high\nrelations: Bob (first mate); Gull (commands)\nbody:\nShe has run the Gull for ten years.\n\nShe distrusts the harbor master.\n\n=== Pier 9\nkind: location\nbody: Where the ferry ends.\n";
        let v = read_lines(raw).unwrap();
        let e = &v["entities"];
        assert_eq!(e.as_array().unwrap().len(), 2);
        assert_eq!(e[0]["name"], "Captain Mira");
        assert_eq!(e[0]["aliases"], json!(["Cap", "the Captain"]));
        assert_eq!(e[0]["relations"][0], json!({"to": "Bob", "type": "first mate"}));
        assert!(e[0]["body"].as_str().unwrap().contains("distrusts the harbor master"));
        assert_eq!(e[1]["body"], "Where the ferry ends.");
        assert!(read_lines("No entities here, sorry.").is_none());
    }

    #[test]
    fn proposals_are_capped_mapped_and_checked_against_the_text() {
        let text = "Captain Mira runs the ship Gull from Pier 9. She distrusts the harbor master and drinks only tea. “Never trust a smiling pilot,” she says.";
        let v = json!({"entities": [
            {"name": " Captain  Mira ", "kind": "NPC", "subtype": "npc", "summary": "Runs the Gull.", "body": "She distrusts the harbor master and drinks only tea.", "quote": "never trust a smiling pilot", "confidence": "high", "pages": [9, 2], "tags": ["Ship", "ship", "crew"]},
            {"name": "Pier 9", "kind": "place", "body": "A busy dock with orange dragons guarding invisible treasure under moonlight and singing walls.", "quote": "a quote that is not in the text"},
            {"name": "Dragon", "kind": "feat", "body": "x"},
            {"name": "", "kind": "item"},
            {"name": "Odd", "kind": "zorp"}]});
        let chunk = super::super::chunk::Chunk { text: text.into(), page: Some(2), page_end: Some(3), path: vec!["Harbor".into(), "Docks".into()], marks: vec![super::super::chunk::Mark { at: 0, path: vec!["Harbor".into(), "Docks".into()], page: Some(2) }], ..Default::default() };
        let (list, left_out) = proposals_from(&v, text, &kinds(), "note", &subs, &chunk, 0);
        assert_eq!(left_out, 1, "the feat is a real kind the GM did not ask for");
        assert_eq!(list.len(), 3);
        let m = &list[0];
        assert_eq!((m.name.as_str(), m.kind.as_str(), m.subtype.as_str()), ("Captain Mira", "character", "NPC"));
        assert_eq!(m.pages, vec![2], "a page outside the part is dropped");
        assert_eq!(m.tags, vec!["ship", "crew"]);
        assert_eq!(m.quote, "never trust a smiling pilot");
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        assert_eq!(m.sections, vec!["Harbor > Docks"]);
        let p = &list[1];
        assert_eq!(p.kind, "location");
        assert!(p.quote.is_empty());
        assert!(p.warnings.iter().any(|w| w.contains("quote")) && p.warnings.iter().any(|w| w.contains("wording")), "{:?}", p.warnings);
        assert_eq!(list[2].kind, "note", "an unknown kind falls back");
        assert!(list[2].warnings.iter().any(|w| w.contains("zorp")));
    }
}
