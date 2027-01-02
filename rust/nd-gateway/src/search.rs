//! `GET /search` (app/main.py `search` and its helpers, app/retrieval.py's FTS search): entities first (FTS5 with the same column
//! weights, or the substring scan for a query with no 2-letter word), then characters, quests, sessions and entity notes, each with a
//! highlighted snippet. A database whose FTS index fails is Python's (it falls back to its own scan). `None` = not sure.

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    body::Body,
    http::{HeaderMap, Response, Uri},
};
use regex::Regex;
use rusqlite::{Connection, ToSql};
use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::pages::{query_param, render_with, Pages};

const CAP: usize = 25;

fn py_lower(s: &str) -> String {
    s.to_lowercase()
}

/// `retrieval._stem`
fn stem(w: &str) -> String {
    if w.ends_with('s') && w.chars().count() > 3 {
        w[..w.len() - 1].to_string()
    } else {
        w.to_string()
    }
}

/// `retrieval._fts_term`
fn fts_term(w: &str) -> String {
    let esc = w.replace('"', "\"\"");
    let s = stem(w);
    if s == w {
        format!("\"{esc}\"*")
    } else {
        format!("(\"{esc}\"* OR \"{}\"*)", s.replace('"', "\"\""))
    }
}

/// `main._snippet`: up to 120 characters around the first match, escaped, the query marked
fn snippet(text: &str, q: &str) -> String {
    if text.is_empty() || q.is_empty() {
        return String::new();
    }
    use unicode_segmentation::UnicodeSegmentation;
    // counted by grapheme cluster and matched in the match form, so the excerpt keeps every letter with its marks
    let parts: Vec<&str> = text.graphemes(true).collect();
    let ql = nd_render::plain::skeleton(q);
    if ql.is_empty() {
        return String::new();
    }
    let mut low = String::new();
    let mut starts = Vec::with_capacity(parts.len());
    for g in &parts {
        starts.push(low.len());
        low.push_str(&nd_render::plain::skeleton(g));
    }
    let Some(at) = low.find(&ql) else { return String::new() };
    let first = starts.partition_point(|s| *s <= at).saturating_sub(1);
    let start = first.saturating_sub(60);
    let end = (first + 60).min(parts.len());
    let mid: String = parts[start..end].concat();
    let snip = format!("{}{}{}", if start > 0 { "…" } else { "" }, nd_render::text::py_strip(&mid), if end < parts.len() { "…" } else { "" });
    let escaped = nd_render::rules::html_escape(&snip);
    let pat = format!("(?i){}", regex::escape(&nd_render::rules::html_escape(q)));
    match Regex::new(&pat) {
        Ok(rx) => rx.replace_all(&escaped, |c: &regex::Captures| format!("<mark>{}</mark>", &c[0])).into_owned(),
        Err(_) => escaped,
    }
}

fn s<'a>(m: &'a Map<String, Value>, k: &str) -> &'a str {
    m.get(k).and_then(|v| v.as_str()).unwrap_or("")
}

fn rows(db: &Connection, sql: &str, params: &[&dyn ToSql]) -> Option<Vec<Map<String, Value>>> {
    let mut st = db.prepare_cached(sql).ok()?;
    let r = st.query_map(params, |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok();
    r
}

pub fn search_page(pages: &Pages, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let mut p = crate::layout::build(&db, cfg, "GET", uri, headers, now)?;
    let wid = p.world.as_ref()?.get("id")?.as_i64()?;
    let q = query_param(uri, "q").unwrap_or_default();
    let kind = query_param(uri, "kind").unwrap_or_default();
    let page = query_param(uri, "page").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).clamp(1, 10_000);
    let offset = (page - 1).saturating_mul(CAP);
    let is_gm = p.is_gm;
    let uid = p.user_id;
    let minute = nd_render::now_minute();
    let strip = |t: &str| -> Option<String> { nd_perm::gmonly::strip_gm_only(t, Some(uid), minute) };
    let mut results: Vec<Map<String, Value>> = vec![];
    let mut grouped: Vec<(String, Vec<Value>)> = vec![];
    let mut snippets = Map::new();
    let mut other: Vec<(String, Vec<Value>)> = vec![];
    let mut entity_total: i64 = 0;
    let mut other_total: i64 = 0;
    let mut other_has_next = false;
    if !q.is_empty() {
        let ql = py_lower(&q);
        let words: Vec<String> = Regex::new(r"\W+").ok()?.split(&ql).filter(|w| w.chars().count() >= 2).map(|w| w.to_string()).collect();
        let vis = " AND (entities.visible_to_players IS NOT 0 OR entities.id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?9))";
        let probe: Vec<String>;
        if !words.is_empty() {
            let fts: String = words.iter().map(|w| fts_term(w)).collect::<Vec<_>>().join(" OR ");
            let fetch: i64 = if is_gm { CAP as i64 } else { -1 };
            let mut sql = String::from("SELECT entities.* FROM entity_fts JOIN entities ON entities.id = entity_fts.rowid WHERE entity_fts MATCH ?1 AND entities.world_id = ?2 ");
            if !kind.is_empty() {
                sql.push_str("AND entities.kind = ?3 ");
            } else {
                sql.push_str("AND ?3 IS NOT NULL ");
            }
            if !is_gm {
                sql.push_str("AND (entities.visible_to_players IS NOT 0 OR entities.id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?6)) ");
            }
            sql.push_str("ORDER BY bm25(entity_fts, 10.0, 2.0, 1.0, 5.0, 8.0) LIMIT ?4 OFFSET ?5");
            let count_offset = if is_gm { offset as i64 } else { 0 };
            let mut count_sql = String::from("SELECT COUNT(*) FROM entity_fts JOIN entities ON entities.id = entity_fts.rowid WHERE entity_fts MATCH ?1 AND entities.world_id = ?2 ");
            if !kind.is_empty() {
                count_sql.push_str("AND entities.kind = ?3");
            } else {
                count_sql.push_str("AND ?3 IS NOT NULL");
            }
            if is_gm {
                entity_total = db.query_row(&count_sql, rusqlite::params![fts, wid, kind], |r| r.get(0)).ok()?;
            }
            // an FTS index that fails here makes Python fall back to its own scan: that page is Python's
            let found = if is_gm {
                rows(&db, &sql, &[&fts, &wid, &kind, &fetch, &count_offset])?
            } else {
                rows(&db, &sql, &[&fts, &wid, &kind, &fetch, &count_offset, &uid])?
            };
            results.extend(found);
            // the index holds text as written, so it cannot see a word under combining marks: look at styled entries by their match form (textfold.rs)
            if offset == 0 {
                let all = "(coalesce(name,'') || ' ' || coalesce(aliases,'') || ' ' || coalesce(tags,'') || ' ' || coalesce(summary,'') || ' ' || coalesce(body,''))";
                let seen = if is_gm { "" } else { " AND (visible_to_players IS NOT 0 OR id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?4))" };
                let sql = format!("SELECT * FROM entities WHERE world_id = ?1 AND (?2 = '' OR kind = ?2) AND nd_styled({all}) AND {all} LIKE ?3{seen} ORDER BY nd_sort(name) LIMIT {CAP}");
                let like = format!("%{q}%");
                let more = if is_gm { rows(&db, &sql, &[&wid, &kind, &like])? } else { rows(&db, &sql, &[&wid, &kind, &like, &uid])? };
                let have: std::collections::HashSet<i64> = results.iter().filter_map(|e| e.get("id").and_then(Value::as_i64)).collect();
                for e in more.into_iter().filter(|e| !e.get("id").and_then(Value::as_i64).is_some_and(|i| have.contains(&i))) {
                    results.insert(0, e);
                    if is_gm {
                        entity_total += 1;
                    }
                }
            }
            probe = words.clone();
        } else {
            let like = format!("%{q}%");
            let mut sql = String::from(
                "SELECT * FROM entities WHERE entities.world_id = ?1 AND (lower(entities.name) LIKE lower(?2) OR lower(entities.tags) LIKE lower(?2) \
                 OR lower(entities.summary) LIKE lower(?2) OR lower(entities.body) LIKE lower(?2))",
            );
            if !is_gm {
                sql.push_str(&vis.replace("?9", "?3"));
            } else {
                sql.push_str(" AND ?3 IS NOT NULL");
            }
            if !kind.is_empty() {
                sql.push_str(" AND entities.kind = ?4");
            } else {
                sql.push_str(" AND ?4 IS NOT NULL");
            }
            let count_sql = sql.replace("SELECT * FROM entities", "SELECT COUNT(*) FROM entities");
            entity_total = db.query_row(&count_sql, rusqlite::params![wid, like, uid, kind], |r| r.get(0)).ok()?;
            sql.push_str(" ORDER BY entities.kind, nd_sort(entities.name) LIMIT ?5 OFFSET ?6");
            let fetch: i64 = if is_gm { CAP as i64 } else { -1 };
            let count_offset = if is_gm { offset as i64 } else { 0 };
            results = rows(&db, &sql, &[&wid, &like, &uid, &kind, &fetch, &count_offset])?;
            probe = vec![ql.clone()];
        }
        // retrieval.drop_secret_only_matches: a player never sees an entity whose only match is text they cannot see
        if !is_gm {
            let tag = Regex::new(r"(?i)\[(?:gmonly|for=|reveal=|redacted)").ok()?;
            let mut keep = vec![];
            for e in results {
                let raw = format!("{}\n{}", s(&e, "summary"), s(&e, "body"));
                if !tag.is_match(&raw) {
                    keep.push(e);
                    continue;
                }
                let seen = py_lower(&[s(&e, "name").to_string(), s(&e, "tags").to_string(), s(&e, "aliases").to_string(), strip(s(&e, "summary"))?, strip(s(&e, "body"))?].join(" "));
                let plainly = nd_render::plain::skeleton(&seen);
                if probe.iter().any(|w| seen.contains(w.as_str()) || seen.contains(stem(w).as_str()) || plainly.contains(&nd_render::plain::skeleton(&stem(w)))) {
                    keep.push(e);
                }
            }
            results = keep;
        }
        if is_gm {
            results.truncate(CAP);
        } else {
            entity_total = results.len() as i64;
            results = results.into_iter().skip(offset).take(CAP).collect();
        }
        for e in &results {
            let k = s(e, "kind").to_string();
            match grouped.iter_mut().find(|(x, _)| *x == k) {
                Some(g) => g.1.push(Value::Object(e.clone())),
                None => grouped.push((k, vec![Value::Object(e.clone())])),
            }
            if !py_lower(s(e, "name")).contains(&ql) && !py_lower(s(e, "summary")).contains(&ql) {
                let body = if is_gm { s(e, "body").to_string() } else { strip(s(e, "body"))? };
                snippets.insert(e.get("id")?.as_i64()?.to_string(), json!(snippet(&body, &q)));
            }
        }
        if kind.is_empty() {
            let like = format!("%{q}%");
            // characters: a player sees their own, and the party's when the world lets them
            let mut chars = vec![];
            let mut sql = String::from(
                "SELECT * FROM player_characters WHERE player_characters.world_id = ?1 AND (lower(name) LIKE lower(?2) OR lower(player_name) LIKE lower(?2) \
                 OR lower(race) LIKE lower(?2) OR lower(char_class) LIKE lower(?2) OR lower(backstory) LIKE lower(?2) OR lower(notes) LIKE lower(?2))",
            );
            let see_party = p.world.as_ref()?.get("players_see_party").and_then(|v| v.as_i64()).unwrap_or(0) != 0;
            if !is_gm {
                sql.push_str(if see_party { " AND (owner_user_id = ?3 OR owner_user_id IS NOT NULL)" } else { " AND owner_user_id = ?3" });
            } else {
                sql.push_str(" AND ?3 IS NOT NULL");
            }
            let count_sql = sql.replace("SELECT * FROM player_characters", "SELECT COUNT(*) FROM player_characters");
            let char_total: i64 = db.query_row(&count_sql, rusqlite::params![wid, like, uid], |r| r.get(0)).ok()?;
            sql.push_str(" ORDER BY name LIMIT ?4 OFFSET ?5");
            for pc in rows(&db, &sql, &[&wid, &like, &uid, &(CAP as i64), &(offset as i64)])? {
                let sub: Vec<&str> = [s(&pc, "race"), s(&pc, "char_class")].into_iter().filter(|x| !x.is_empty()).collect();
                let snip = if py_lower(s(&pc, "name")).contains(&ql) {
                    String::new()
                } else {
                    let src = if !s(&pc, "backstory").is_empty() { s(&pc, "backstory") } else { s(&pc, "notes") };
                    snippet(src, &q)
                };
                chars.push(json!({"title": pc.get("name")?, "subtitle": sub.join(" / "), "url": format!("/characters/{}", pc.get("id")?), "icon": "🎲", "snippet": snip}));
            }
            other_total += char_total;
            other_has_next |= offset + chars.len() < char_total as usize;
            let mut sections = vec![("Characters".to_string(), chars)];
            if is_gm {
                let mut quests = vec![];
                let quest_base = "SELECT * FROM quests WHERE quests.world_id = ?1 AND (lower(title) LIKE lower(?2) OR lower(summary) LIKE lower(?2) OR lower(body) LIKE lower(?2))";
                let quest_total: i64 = db.query_row(&quest_base.replace("SELECT *", "SELECT COUNT(*)"), rusqlite::params![wid, like], |r| r.get(0)).ok()?;
                let quest_sql = format!("{quest_base} ORDER BY title LIMIT ?3 OFFSET ?4");
                for qu in rows(
                    &db,
                    &quest_sql,
                    &[&wid, &like, &(CAP as i64), &(offset as i64)],
                )? {
                    let snip = if py_lower(s(&qu, "title")).contains(&ql) {
                        String::new()
                    } else {
                        snippet(if !s(&qu, "body").is_empty() { s(&qu, "body") } else { s(&qu, "summary") }, &q)
                    };
                    let status = s(&qu, "status");
                    let mut cap: String = status.chars().take(1).flat_map(|c| c.to_uppercase()).collect();
                    cap.push_str(&status.chars().skip(1).collect::<String>().to_lowercase());
                    quests.push(json!({"title": qu.get("title")?, "subtitle": cap, "url": format!("/quests/{}", qu.get("id")?), "icon": "📜", "snippet": snip}));
                }
                other_total += quest_total;
                other_has_next |= offset + quests.len() < quest_total as usize;
                let mut sess = vec![];
                let session_base = "SELECT * FROM game_sessions WHERE game_sessions.world_id = ?1 AND (lower(title) LIKE lower(?2) OR lower(summary) LIKE lower(?2))";
                let session_total: i64 = db.query_row(&session_base.replace("SELECT *", "SELECT COUNT(*)"), rusqlite::params![wid, like], |r| r.get(0)).ok()?;
                let session_sql = format!("{session_base} ORDER BY session_num DESC LIMIT ?3 OFFSET ?4");
                for gs in rows(
                    &db,
                    &session_sql,
                    &[&wid, &like, &(CAP as i64), &(offset as i64)],
                )? {
                    let snip = if py_lower(s(&gs, "title")).contains(&ql) { String::new() } else { snippet(s(&gs, "summary"), &q) };
                    let num = crate::pages::py_str_value(gs.get("session_num")?)?;
                    let title = crate::pages::py_str_value(gs.get("title")?)?;
                    let date = gs.get("session_date").filter(|v| !v.is_null() && v.as_str() != Some("")).cloned().unwrap_or(json!(""));
                    sess.push(json!({"title": format!("Session #{num}: {title}"), "subtitle": date, "url": format!("/sessions/{}", gs.get("id")?), "icon": "📓", "snippet": snip}));
                }
                other_total += session_total;
                other_has_next |= offset + sess.len() < session_total as usize;
                let mut facts = vec![];
                let fact_base = "SELECT * FROM facts WHERE facts.world_id = ?1 AND (lower(content) LIKE lower(?2) OR lower(tags) LIKE lower(?2))";
                let fact_total: i64 = db.query_row(&fact_base.replace("SELECT *", "SELECT COUNT(*)"), rusqlite::params![wid, like], |r| r.get(0)).ok()?;
                let fact_sql = format!("{fact_base} ORDER BY id DESC LIMIT ?3 OFFSET ?4");
                for f in rows(&db, &fact_sql, &[&wid, &like, &(CAP as i64), &(offset as i64)])? {
                    let content = s(&f, "content");
                    let title: String = nd_render::plain::clip(content, 80).to_string();
                    let snip = snippet(content, &q);
                    facts.push(json!({"title": title, "subtitle": s(&f, "tags"), "url": format!("/facts#fact-view-{}", f.get("id")?), "icon": "📌", "snippet": snip}));
                }
                other_total += fact_total;
                other_has_next |= offset + facts.len() < fact_total as usize;
                let mut maps = vec![];
                let map_base = "SELECT * FROM schematics WHERE schematics.world_id = ?1 AND (lower(name) LIKE lower(?2) OR lower(description) LIKE lower(?2))";
                let map_total: i64 = db.query_row(&map_base.replace("SELECT *", "SELECT COUNT(*)"), rusqlite::params![wid, like], |r| r.get(0)).ok()?;
                let map_sql = format!("{map_base} ORDER BY name LIMIT ?3 OFFSET ?4");
                for m in rows(&db, &map_sql, &[&wid, &like, &(CAP as i64), &(offset as i64)])? {
                    let snip = if py_lower(s(&m, "name")).contains(&ql) { String::new() } else { snippet(s(&m, "description"), &q) };
                    maps.push(json!({"title": m.get("name")?, "subtitle": "", "url": format!("/maps/schematic/{}", s(&m, "slug")), "icon": "🗺", "snippet": snip}));
                }
                other_total += map_total;
                other_has_next |= offset + maps.len() < map_total as usize;
                let mut tables = vec![];
                let table_base = "SELECT * FROM random_tables WHERE (random_tables.world_id = ?1 OR random_tables.world_id IS NULL) AND (lower(name) LIKE lower(?2) OR lower(description) LIKE lower(?2))";
                let table_total: i64 = db.query_row(&table_base.replace("SELECT *", "SELECT COUNT(*)"), rusqlite::params![wid, like], |r| r.get(0)).ok()?;
                let table_sql = format!("{table_base} ORDER BY name LIMIT ?3 OFFSET ?4");
                for t in rows(&db, &table_sql, &[&wid, &like, &(CAP as i64), &(offset as i64)])? {
                    let snip = if py_lower(s(&t, "name")).contains(&ql) { String::new() } else { snippet(s(&t, "description"), &q) };
                    tables.push(json!({"title": t.get("name")?, "subtitle": "", "url": format!("/tables/{}/edit", t.get("id")?), "icon": "🎲", "snippet": snip}));
                }
                other_total += table_total;
                other_has_next |= offset + tables.len() < table_total as usize;
                sections.push(("Quests".into(), quests));
                sections.push(("Sessions".into(), sess));
                sections.push(("Facts".into(), facts));
                sections.push(("Maps".into(), maps));
                sections.push(("Random tables".into(), tables));
            }
            let mut notes = vec![];
            // a shared note on an entry the person may not know of would name it
            let vis_n = if is_gm { " AND ?3 IS NOT NULL".to_string() } else {
                format!(" AND entity_notes.visible_to_players = 1 AND ?3 IS NOT NULL{}", crate::audience::seen_entities_sql("entities.", crate::audience::Viewer::Player(uid)))
            };
            let note_base = format!(
                "SELECT entity_notes.content AS content, entities.name AS ent_name, entities.id AS ent_id FROM entity_notes JOIN entities ON entities.id = entity_notes.entity_id \
                 WHERE entities.world_id = ?1 AND lower(entity_notes.content) LIKE lower(?2){vis_n}"
            );
            let sql = if is_gm {
                format!("{note_base} LIMIT ?4 OFFSET ?5")
            } else {
                note_base.clone()
            };
            let limit = CAP as i64;
            let note_offset = offset as i64;
            let params: Vec<&dyn ToSql> = if is_gm {
                vec![&wid, &like, &uid, &limit, &note_offset]
            } else {
                vec![&wid, &like, &uid]
            };
            let mut matching_notes = vec![];
            for n in rows(&db, &sql, &params)? {
                let mut content = s(&n, "content").to_string();
                if !is_gm {
                    content = strip(&content)?;
                    if !py_lower(&content).contains(&ql) {
                        continue;
                    }
                }
                matching_notes.push(json!({"title": n.get("ent_name")?, "subtitle": "Note", "url": format!("/entity/{}", n.get("ent_id")?), "icon": "🔒", "snippet": snippet(&content, &q)}));
            }
            if is_gm {
                let count_sql = format!(
                    "SELECT COUNT(*) FROM entity_notes JOIN entities ON entities.id = entity_notes.entity_id WHERE entities.world_id = ?1 AND lower(entity_notes.content) LIKE lower(?2){vis_n}"
                );
                let note_total: i64 = db.query_row(&count_sql, rusqlite::params![wid, like, uid], |r| r.get(0)).ok()?;
                other_total += note_total;
                other_has_next |= offset + matching_notes.len() < note_total as usize;
                notes = matching_notes;
            } else {
                other_total += matching_notes.len() as i64;
                other_has_next |= offset + CAP < matching_notes.len();
                notes = matching_notes.into_iter().skip(offset).take(CAP).collect();
            }
            sections.push(("Notes".into(), notes));
            other = sections.into_iter().filter(|(_, v)| !v.is_empty()).collect();
        }
    }
    let mut summaries = Map::new();
    for e in &results {
        let sm = if is_gm { s(e, "summary").to_string() } else { strip(s(e, "summary"))? };
        summaries.insert(e.get("id")?.as_i64()?.to_string(), json!(sm));
    }
    let c = &mut p.ctx;
    let has_prev = page > 1;
    let has_next = (offset + results.len()) < entity_total as usize || other_has_next;
    let total_matches = entity_total.saturating_add(other_total);
    c.insert("results".into(), Value::Array(results.into_iter().map(Value::Object).collect()));
    c.insert("grouped".into(), Value::Object(grouped.into_iter().map(|(k, v)| (k, Value::Array(v))).collect()));
    c.insert("other_grouped".into(), Value::Object(other.into_iter().map(|(k, v)| (k, Value::Array(v))).collect()));
    c.insert("snippets".into(), json!({"__intkeys__": Value::Object(snippets)}));
    c.insert("summaries".into(), json!({"__intkeys__": Value::Object(summaries)}));
    c.insert("q".into(), json!(q));
    c.insert("kind_filter".into(), json!(kind));
    c.insert("page".into(), json!(page));
    c.insert("entity_total".into(), json!(entity_total));
    c.insert("total_matches".into(), json!(total_matches));
    c.insert("has_prev".into(), json!(has_prev));
    c.insert("has_next".into(), json!(has_next));
    render_with(pages, "search.html", p.ctx, headers)
}
