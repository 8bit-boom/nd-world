//! Markdown catalogue import: a file of entries, one `### ID. Name` heading each (`### SC-01. Smoked-Glass Night Eye`), read with
//! no AI into entity drafts in the shape the import page already reviews (`kind`, `name`, `summary`, `body`, `tags`, `folder`).
//!
//! `POST /api/import/md-catalogue` (GM): `{text, kind?, folder?, visible_to_players?}` -> `{entities, replaced, ignored, count}`.
//! Nothing is written: the GM reviews the drafts and the page sends the checked ones to `/api/import/execute`.
//!
//! Rules: only headings that carry an ID (`AB-01.`) are entries when any exist (so a rules chapter's `### 2.1 ...` is not one);
//! without IDs every `###` heading is an entry. An ID that appears twice keeps its LAST appearance (a later revision of the
//! same file wins) and is listed in `replaced`. Prose between entries and before the first one is ignored (counted in `ignored`).

use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;

const MAX_TEXT: usize = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 1000;

pub fn handles(method: &Method, path: &str) -> bool {
    method == Method::POST && path == "/api/import/md-catalogue"
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub section: String,
    pub body: String,
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub entries: Vec<Entry>,
    pub replaced: Vec<String>,
    pub ignored: usize,
}

fn id_heading(line: &str) -> Option<(String, String)> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"^###\s+([A-Za-z]{1,5}-\d{1,4})\s*[.:\u{2014}-]\s*(.+?)\s*$").unwrap());
    let c = re.captures(line)?;
    // the importer stores ASCII names only: typographic quotes and dashes are written plainly
    let name = c[2].replace(['\u{2019}', '\u{2018}'], "'").replace(['\u{201c}', '\u{201d}'], "\"").replace(['\u{2013}', '\u{2014}'], "-");
    Some((c[1].to_uppercase(), name))
}

fn plain_heading(line: &str) -> Option<String> {
    let rest = line.strip_prefix("###")?;
    if rest.starts_with('#') || !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let t = rest.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// the name of a `##` section without its leading number ("4. Standard Cyber catalogue" -> "Standard Cyber catalogue")
fn section_name(line: &str) -> String {
    let t = line.trim_start_matches('#').trim();
    let t = t.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.').trim();
    t.to_string()
}

fn is_heading(line: &str, max_level: usize) -> bool {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    (1..=max_level).contains(&hashes) && line[hashes..].starts_with(char::is_whitespace)
}

pub fn parse(text: &str) -> Parsed {
    let lines: Vec<&str> = text.lines().collect();
    let with_ids = lines.iter().any(|l| id_heading(l).is_some());
    let mut out = Parsed::default();
    let mut section = String::new();
    let mut current: Option<Entry> = None;
    let mut in_fence = false;
    let mut flush = |cur: &mut Option<Entry>, out: &mut Parsed| {
        if let Some(mut e) = cur.take() {
            // the rule lines and blank lines that close an entry belong to nothing
            e.body = e.body.trim().trim_end_matches("---").trim().to_string();
            if let Some(pos) = out.entries.iter().position(|x| x.id == e.id && !e.id.is_empty()) {
                out.replaced.push(e.id.clone());
                out.entries.remove(pos);
            }
            out.entries.push(e);
        }
    };
    for line in lines {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        if !in_fence && is_heading(line, 3) {
            let entry = if with_ids { id_heading(line) } else { plain_heading(line).map(|n| (String::new(), n)) };
            if let Some((id, name)) = entry {
                flush(&mut current, &mut out);
                current = Some(Entry { id, name, section: section.clone(), body: String::new() });
                continue;
            }
            // any other heading ends the entry in progress
            flush(&mut current, &mut out);
            if line.starts_with("## ") {
                section = section_name(line);
            }
            out.ignored += 1;
            continue;
        }
        match current.as_mut() {
            Some(e) => {
                e.body.push_str(line);
                e.body.push('\n');
            }
            None => {
                if !line.trim().is_empty() && line.trim() != "---" {
                    out.ignored += 1;
                }
            }
        }
    }
    flush(&mut current, &mut out);
    out
}

fn prefix_label(id: &str) -> Option<&'static str> {
    Some(match id.split('-').next()? {
        "SC" => "Standard Cyber",
        "NB" => "Normal Bio",
        "EC" => "Extreme Cyber",
        "BB" => "Beast-Derived Bio",
        "UC" => "Unique Cyber",
        "UB" => "Unique Bio",
        _ => return None,
    })
}

fn field<'a>(body: &'a str, label: &str) -> Option<&'a str> {
    body.lines().find_map(|l| l.trim().strip_prefix(label)).map(str::trim).filter(|s| !s.is_empty())
}

fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n - 1).collect::<String>().trim_end()) }
}

/// A line or two that says what the entry does.
fn summary_of(body: &str) -> String {
    if let Some(s) = field(body, "Benefit:").or_else(|| field(body, "Governing principle:")) {
        return clip(s, 280);
    }
    // "Starting ability (Tier 1, free) — Name: text" and "Tradition: X. Governing principle: Y"
    if let Some(l) = body.lines().find(|l| l.trim_start().starts_with("Starting ability")) {
        return clip(l.split_once('\u{2014}').map(|x| x.1).unwrap_or(l), 280);
    }
    if let Some(l) = body.lines().find(|l| l.contains("Governing principle:")) {
        return clip(l.split_once("Governing principle:").map(|x| x.1).unwrap_or(l), 280);
    }
    clip(body.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), 280)
}

pub fn draft(e: &Entry, kind: &str, folder: &str, visible: bool) -> Value {
    let label = prefix_label(&e.id).map(str::to_string).or_else(|| (!e.section.is_empty()).then(|| e.section.clone())).unwrap_or_default();
    let mut tags: Vec<String> = Vec::new();
    for t in [e.id.clone(), label.clone(), field(&e.body, "Site:").map(|s| s.split('.').next().unwrap_or("").trim().to_string()).unwrap_or_default(),
              field(&e.body, "Tradition:").map(|s| s.split('.').next().unwrap_or("").trim().to_string()).unwrap_or_default()] {
        if !t.is_empty() && !tags.contains(&t) && t.chars().count() <= 40 {
            tags.push(t);
        }
    }
    json!({"kind": kind, "subtype": label, "name": e.name, "summary": summary_of(&e.body), "body": e.body,
           "tags": tags.join(", "), "folder": folder, "visible_to_players": visible})
}

fn reply(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder().status(status).header(header::CONTENT_TYPE, "application/json").header(header::CACHE_CONTROL, "private, no-store")
        .body(Body::from(nd_render::py_dumps_compact(value))).unwrap()
}

fn detail(status: StatusCode, msg: &str) -> Response<Body> {
    reply(status, &json!({"ok": false, "detail": msg}))
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_TEXT + 4096).await {
        Ok(b) => b,
        Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "That file is too large (2 MB at most)")),
    };
    tokio::task::spawn_blocking(move || {
        let Some(db) = writes::open(&cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let Some(actor) = writes::actor_for(&db, &cfg, "POST", &parts.uri, &parts.headers, now, None) else {
            return detail(StatusCode::UNAUTHORIZED, "Authentication required");
        };
        if !di::actor_is_gm(&db, actor.user_id) {
            return detail(StatusCode::FORBIDDEN, "Only the GM can import");
        }
        let Ok(Value::Object(input)) = serde_json::from_slice::<Value>(&bytes) else { return detail(StatusCode::BAD_REQUEST, "Send a JSON object") };
        let text = input.get("text").and_then(Value::as_str).unwrap_or("");
        if text.trim().is_empty() {
            return detail(StatusCode::BAD_REQUEST, "No text provided");
        }
        let kind = input.get("kind").and_then(Value::as_str).map(str::trim).filter(|k| !k.is_empty()).unwrap_or("item");
        let kinds = nd_render::app::data()["entity_kinds"].as_array().cloned().unwrap_or_default();
        if !kinds.iter().any(|k| k.as_str() == Some(kind)) {
            return detail(StatusCode::BAD_REQUEST, "Unknown kind");
        }
        let folder = input.get("folder").and_then(Value::as_str).unwrap_or("").trim().chars().take(120).collect::<String>();
        let visible = input.get("visible_to_players").and_then(Value::as_bool).unwrap_or(true);
        let parsed = parse(text);
        if parsed.entries.is_empty() {
            return detail(StatusCode::UNPROCESSABLE_ENTITY, "No entries found. Each entry needs its own \"### ID. Name\" heading.");
        }
        if parsed.entries.len() > MAX_ENTRIES {
            return detail(StatusCode::UNPROCESSABLE_ENTITY, "Too many entries in one file (1000 at most)");
        }
        let entities: Vec<Value> = parsed.entries.iter().map(|e| draft(e, kind, &folder, visible)).collect();
        reply(StatusCode::OK, &json!({"ok": true, "count": entities.len(), "entities": entities, "replaced": parsed.replaced, "ignored": parsed.ignored}))
    }).await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Catalogue\n\n## 2. Rules foundation\n\n### 2.1 Core roll\n\nIgnore me.\n\n---\n\n## 4. Standard Cyber catalogue\n\n### SC-01. Night Eye\n\nSite: Eye. Standard Cyber; +1 Alteration.\n\nBenefit: See in the dark.\n\nLimit: Bright light.\n\n### SC-02. Iris\n\nSite: Eye.\n\nBenefit: Judge distance.\n\n---\n\n## 6. Extreme\n\n### EC-01. Porcelain Body\n\nExtreme Cyber Augment Path; +3 Alteration.\n\nStarting ability (Tier 1, free) \u{2014} Detachable Hand: send one hand.\n\n## Unique\n\n### UC-01. Reaper v1\n\nTradition: Old. Governing principle: first version.\n\n## Unique again\n\n### UC-01. Reaper Chassis\n\nTradition: Execution. Governing principle: A black-iron war body.\n";

    #[test]
    fn only_id_headings_are_entries() {
        let p = parse(SAMPLE);
        let ids: Vec<&str> = p.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["SC-01", "SC-02", "EC-01", "UC-01"]);
        assert!(!p.entries.iter().any(|e| e.name.contains("Core roll")));
    }

    #[test]
    fn a_repeated_id_keeps_the_last_version() {
        let p = parse(SAMPLE);
        assert_eq!(p.replaced, ["UC-01"]);
        let uc = p.entries.iter().find(|e| e.id == "UC-01").unwrap();
        assert_eq!(uc.name, "Reaper Chassis");
        assert!(uc.body.contains("black-iron"));
    }

    #[test]
    fn body_stops_at_the_next_heading_and_drops_rules() {
        let p = parse(SAMPLE);
        let sc2 = p.entries.iter().find(|e| e.id == "SC-02").unwrap();
        assert_eq!(sc2.body, "Site: Eye.\n\nBenefit: Judge distance.");
        assert_eq!(sc2.section, "Standard Cyber catalogue");
    }

    #[test]
    fn drafts_carry_summary_tags_and_kind() {
        let p = parse(SAMPLE);
        let d = draft(&p.entries[0], "item", "Mods", false);
        assert_eq!(d["kind"], "item");
        assert_eq!(d["name"], "Night Eye");
        assert_eq!(d["summary"], "See in the dark.");
        assert_eq!(d["tags"], "SC-01, Standard Cyber, Eye");
        assert_eq!(d["folder"], "Mods");
        assert_eq!(d["visible_to_players"], false);
        let ec = draft(&p.entries[2], "item", "", true);
        assert_eq!(ec["summary"], "Detachable Hand: send one hand.");
        let uc = draft(&p.entries[3], "item", "", true);
        assert_eq!(uc["summary"], "A black-iron war body.");
        assert!(uc["tags"].as_str().unwrap().contains("Execution"));
    }

    #[test]
    fn without_ids_every_third_level_heading_is_an_entry() {
        let p = parse("## Gear\n\n### Rope\n\nHemp.\n\n### Torch\n\nBurns.\n");
        assert_eq!(p.entries.len(), 2);
        assert_eq!(p.entries[1].name, "Torch");
        assert_eq!(p.entries[1].id, "");
    }
}
