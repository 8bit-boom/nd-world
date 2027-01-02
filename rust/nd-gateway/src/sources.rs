//! Where an AI answer's words come from: a stable id and metadata for every source an answer was given, the per-answer ledger, and a
//! rule-based check of what the answer claims without one. No model is involved.
use regex::Regex;
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};
use std::sync::OnceLock;

/// Text that hides itself from players
fn has_markup(t: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)\[(?:gmonly|for=|reveal=|redacted)|:::\s*gm").unwrap()).is_match(t)
}

/// The same id for the same thing in every answer, whatever label ([S3], [E1]) it was read under.
pub fn source_key(kind: &str, reference: &str, source_id: Option<i64>) -> String {
    let kind = if kind.is_empty() { "source" } else { kind };
    match source_id {
        Some(id) if reference.is_empty() && id > 0 => format!("{kind}:source-{id}"),
        _ => format!("{kind}:{reference}"),
    }
}

/// Who may read it: "players", "some" (named players), "gm", "mixed" (players, but parts are hidden), "web" or "project" (a project's own file or text).
pub fn visibility(db: &Connection, wid: i64, kind: &str, reference: &str) -> &'static str {
    let id = reference.parse::<i64>().unwrap_or(0);
    let row = |sql: &str| -> Option<(bool, String)> {
        db.query_row(sql, params![id, wid], |r| Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(1) != 0, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).ok()
    };
    let shown = |found: Option<(bool, String)>| match found {
        Some((true, text)) if has_markup(&text) => "mixed",
        Some((true, _)) => "players",
        _ => "gm",
    };
    match kind {
        "entity" => {
            let found = row("SELECT visible_to_players, coalesce(summary,'') || coalesce(body,'') || coalesce(custom_fields_json,'') FROM entities WHERE id = ?1 AND world_id = ?2");
            let granted = matches!(found, Some((false, _))) && db.query_row("SELECT 1 FROM entity_player_access WHERE entity_id = ?1", [id], |_| Ok(())).is_ok();
            if granted { "some" } else { shown(found) }
        }
        "quest" => shown(row("SELECT visible_to_players, coalesce(summary,'') || coalesce(body,'') FROM quests WHERE id = ?1 AND world_id = ?2")),
        "fact" => shown(row("SELECT visible_to_players, content FROM facts WHERE id = ?1 AND world_id = ?2")),
        // a session's source text holds the GM's preparation
        "session" => "gm",
        "rule" => {
            let md: String = db.query_row("SELECT coalesce(rules_md,'') FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).unwrap_or_default();
            if has_markup(&md) { "mixed" } else { "players" }
        }
        "web" => "web",
        _ => "project",
    }
}

/// Give each citation its stable `source` key, `world` and `visibility`. Labels and order are kept; one already done is left as it is.
pub fn annotate(db: &Connection, wid: i64, cites: &mut [Value]) {
    for c in cites.iter_mut() {
        let Some(o) = c.as_object_mut() else { continue };
        if o.contains_key("source") {
            continue;
        }
        // an entry read by the agent or looked at is named by its id only: without this every such entry would share one source id
        if let Some(id) = o.get("entity_id").and_then(Value::as_i64).filter(|_| !o.contains_key("kind")) {
            o.insert("kind".into(), json!("entity"));
            o.insert("ref".into(), json!(id.to_string()));
        }
        let g = |o: &Map<String, Value>, k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let (kind, reference) = (g(o, "kind"), g(o, "ref"));
        let source_id = o.get("source_id").and_then(Value::as_i64);
        o.insert("source".into(), json!(source_key(&kind, &reference, source_id)));
        o.insert("world".into(), json!(wid));
        o.insert("visibility".into(), json!(visibility(db, wid, &kind, &reference)));
        o.insert("origin".into(), json!(crate::world_workbench::policy::origin(&kind).name()));
    }
}

/// Everything an answer was given, once per source, in the order first read: `{source, ids:[labels], title, kind, url, visibility}`.
pub fn ledger(cites: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for c in cites {
        let g = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("");
        let key = match g("source") {
            "" => source_key(g("kind"), g("ref"), c.get("source_id").and_then(Value::as_i64)),
            k => k.to_string(),
        };
        let label = g("id").to_string();
        if let Some(row) = out.iter_mut().find(|r| r["source"] == key.as_str()) {
            if let Some(ids) = row["ids"].as_array_mut() {
                if !label.is_empty() && !ids.iter().any(|i| i == label.as_str()) {
                    ids.push(json!(label));
                }
            }
            continue;
        }
        out.push(json!({"source": key, "ids": if label.is_empty() { json!([]) } else { json!([label]) }, "title": g("title"), "kind": g("kind"), "url": match g("url") { "" => crate::world_workbench::url_for(g("kind"), g("ref")), u => u.to_string() }, "visibility": g("visibility"), "origin": g("origin")}));
    }
    out
}

/// The labels written in a text: `[S1]`, `[S2, E4]`
fn labels_in(text: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"\[((?:[SEWF]\d{1,4})(?:\s*,\s*[SEWF]\d{1,4})*)\]").unwrap());
    re.captures_iter(text).flat_map(|c| c[1].split(',').map(|s| s.trim().to_string()).collect::<Vec<_>>()).collect()
}

/// A paragraph's sentences; labels written after a sentence's stop belong to that sentence
fn sentences(text: &str) -> Vec<&str> {
    static R: OnceLock<Regex> = OnceLock::new();
    let end = R.get_or_init(|| Regex::new(r#"[.!?…]+["”’»)]*(?:\s*\[[SEWF]\d[^\]\n]*\]\.?)*\s+|[。！？]"#).unwrap());
    let (mut out, mut from) = (vec![], 0);
    for m in end.find_iter(text) {
        out.push(text[from..m.end()].trim());
        from = m.end();
    }
    out.push(text[from..].trim());
    out
}

/// The answer's prose as separate statements: the sentences of paragraphs, list items and table rows; code blocks, headings and questions are not claims.
fn statements(text: &str) -> Vec<String> {
    let (mut out, mut current, mut fence) = (vec![], String::new(), false);
    let mut end = |current: &mut String| {
        out.extend(sentences(&current).into_iter().filter(|s| !s.is_empty() && !s.ends_with('?') && !s.ends_with('？')).map(str::to_string));
        current.clear();
    };
    static ITEM: OnceLock<Regex> = OnceLock::new();
    let item = ITEM.get_or_init(|| Regex::new(r"^\s*(?:[-*+]|\d{1,3}[.)]|\|)\s*").unwrap());
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with(":::") {
            fence = if t.starts_with("```") { !fence } else { fence };
            end(&mut current);
        } else if fence || t.is_empty() || t.starts_with('#') {
            end(&mut current);
        } else if item.is_match(line) {
            end(&mut current);
            current.push_str(t);
            end(&mut current);
        } else {
            current.push(' ');
            current.push_str(t);
        }
    }
    end(&mut current);
    out
}

/// What is wrong with an answer's evidence, or `Null`: labels that name no source (`unknown`), statements that name a source that was read but
/// cite nothing (`uncited`), a long answer citing none of what was read (`cites_none`), or nothing read at all (`no_sources`).
pub fn check_answer(text: &str, cites: &[Value]) -> Value {
    if text.trim().is_empty() {
        return Value::Null;
    }
    let known: Vec<&str> = cites.iter().filter_map(|c| c.get("id").and_then(Value::as_str)).collect();
    let used = labels_in(text);
    let mut unknown: Vec<String> = vec![];
    for l in &used {
        if !known.contains(&l.as_str()) && !unknown.contains(l) {
            unknown.push(l.clone());
        }
    }
    let titles: Vec<String> = cites.iter().filter_map(|c| c.get("title").and_then(Value::as_str))
        // a source's title carries its kind in brackets: statements name the thing itself
        .map(|t| t.rsplit_once(" (").map_or(t, |(name, _)| name).to_lowercase()).filter(|t| t.chars().count() >= 4).collect();
    let uncited: Vec<String> = statements(text).into_iter()
        .filter(|s| labels_in(s).is_empty() && titles.iter().any(|t| s.to_lowercase().contains(t.as_str())))
        .collect();
    // text the AI wrote earlier is not the world's own word for anything
    let generated: Vec<String> = used.iter().filter(|l| cites.iter().any(|c| c["id"] == l.as_str() && c["origin"] == "generated"))
        .fold(vec![], |mut out, l| { if !out.contains(l) { out.push(l.clone()); } out });
    let draft = text.contains("```");
    let cites_none = !cites.is_empty() && !draft && text.chars().count() >= 160 && !used.iter().any(|l| known.contains(&l.as_str()));
    let no_sources = cites.is_empty() && !draft;
    if unknown.is_empty() && uncited.is_empty() && !cites_none && !no_sources && generated.is_empty() {
        return Value::Null;
    }
    json!({"unknown": unknown, "uncited_count": uncited.len(), "uncited": uncited.iter().take(3).map(|s| s.chars().take(100).collect::<String>()).collect::<Vec<_>>(),
        "cites_none": cites_none, "no_sources": no_sources, "generated": generated})
}

/// A finished answer's `ledger` and `evidence_check`, added to the message or view that shows it.
pub fn describe(message: &mut Value, text: &str, cites: &[Value]) {
    if !cites.is_empty() {
        message["ledger"] = json!(ledger(cites));
    }
    let check = check_answer(text, cites);
    if !check.is_null() {
        message["evidence_check"] = check;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cite(id: &str, title: &str, reference: &str) -> Value {
        json!({"id": id, "title": format!("{title} (organization)"), "kind": "entity", "ref": reference, "url": format!("/entity/{reference}")})
    }

    #[test]
    fn entries_named_by_id_only_stay_apart_and_keep_their_links() {
        let db = Connection::open_in_memory().unwrap();
        let mut cites = vec![json!({"id": "E1", "entity_id": 1, "title": "A"}), json!({"id": "E2", "entity_id": 2, "title": "B"})];
        annotate(&db, 1, &mut cites);
        let l = ledger(&cites);
        assert_eq!(l.iter().map(|r| (r["source"].as_str().unwrap(), r["url"].as_str().unwrap())).collect::<Vec<_>>(), [("entity:1", "/entity/1"), ("entity:2", "/entity/2")]);
    }

    #[test]
    fn a_ledger_keeps_the_order_and_lists_a_source_once_with_all_its_labels() {
        let cites = [cite("E1", "Iron Guild", "1"), cite("S1", "Saltmere", "2"), cite("S2", "Iron Guild", "1"), cite("S2", "Iron Guild", "1")];
        let l = ledger(&cites);
        assert_eq!(l.len(), 2);
        assert_eq!((l[0]["source"].as_str(), &l[0]["ids"]), (Some("entity:1"), &json!(["E1", "S2"])));
        assert_eq!(l[1]["source"], "entity:2");
        assert_eq!(source_key("file", "", Some(7)), "file:source-7");
    }

    #[test]
    fn claims_without_a_source_and_labels_without_a_source_are_named() {
        let cites = [cite("S1", "Iron Guild", "1")];
        assert!(check_answer("The Iron Guild rules the docks [S1].", &cites).is_null());
        let one = check_answer("The Iron Guild rules the docks. [S1] The Iron Guild also owns a ship.", &cites);
        assert_eq!(one["uncited"], json!(["The Iron Guild also owns a ship."]), "a label after the stop belongs to the sentence before it: {one}");
        let v = check_answer("The Iron Guild rules the docks.\n\n- The Iron Guild has a ship [S9]\n\nWho leads the Iron Guild?\n\n## Iron Guild", &cites);
        assert_eq!(v["unknown"], json!(["S9"]));
        assert_eq!(v["uncited_count"], 1, "the question, the heading and the cited line are not claims: {v}");
        let long = "Nothing here names anything, but it goes on long enough to be a real answer about the world, ".repeat(3);
        assert_eq!(check_answer(&long, &cites)["cites_none"], true);
        assert_eq!(check_answer("Ports are busy.", &[])["no_sources"], true);
        assert!(check_answer("```nd-create\n{\"name\":\"Iron Guild\"}\n```", &cites).is_null(), "a draft is not a claim");
        assert!(check_answer("", &[]).is_null());
    }

    #[test]
    fn citing_text_the_ai_wrote_is_said() {
        let cites = vec![json!({"id": "S1", "title": "Old report", "kind": "made_file", "origin": "generated"}), json!({"id": "S2", "title": "Harbour", "kind": "entity", "origin": "world"})];
        assert_eq!(check_answer("The harbour is closed [S1]. It has one gate [S1].", &cites)["generated"], json!(["S1"]));
        assert!(check_answer("The harbour is closed [S2].", &cites).is_null());
    }
}
