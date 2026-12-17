//! The same entry found twice: across the parts of a document (merged into one proposal), and against the entities the world already has (a hint to
//! merge into them instead of creating a second one). Pure functions over names and text; nothing here touches the database except `existing_of`.

use super::proposal::{Proposal, Relation};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

/// A name as it is compared: accents and case folded, a leading article and punctuation dropped, spaces collapsed.
pub fn norm_name(s: &str) -> String {
    let folded = crate::textfold::ascii_fold(s).to_lowercase();
    let cleaned: String = folded.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let mut words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.len() > 1 && matches!(words[0], "the" | "a" | "an" | "der" | "die" | "das" | "le" | "la" | "les" | "el" | "los" | "las" | "il") {
        words.remove(0);
    }
    words.join(" ")
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    if a.is_empty() || b.is_empty() {
        return a.len().max(b.len());
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// 0..1: how alike two normalised names are. Token containment (“Mira Voss” inside “Captain Mira Voss”) counts as 0.9; otherwise the edit distance.
pub fn similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let (ta, tb): (HashSet<&str>, HashSet<&str>) = (a.split(' ').collect(), b.split(' ').collect());
    let (small, big) = if ta.len() <= tb.len() { (&ta, &tb) } else { (&tb, &ta) };
    if small.len() >= 2 && small.iter().all(|t| big.contains(t)) {
        return 0.9;
    }
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if ca.len().abs_diff(cb.len()) > 3 || ca.len().min(cb.len()) < 4 {
        return 0.0;
    }
    1.0 - levenshtein(&ca, &cb) as f64 / ca.len().max(cb.len()) as f64
}

// ── across the parts ────────────────────────────────────────────────────────────────────────────────────────────────

fn paragraphs(s: &str) -> Vec<String> {
    s.split("\n\n").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

fn norm_para(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Two bodies of the same entry joined: the paragraphs of `b` that `a` does not already have go after `a`'s.
fn join_bodies(a: &str, b: &str) -> String {
    if a.trim().is_empty() {
        return b.to_string();
    }
    let have: HashSet<String> = paragraphs(a).iter().map(|p| norm_para(p)).collect();
    let all_a = norm_para(a);
    let extra: Vec<String> = paragraphs(b).into_iter().filter(|p| !have.contains(&norm_para(p)) && !all_a.contains(&norm_para(p))).collect();
    if extra.is_empty() {
        a.to_string()
    } else {
        format!("{}\n\n{}", a.trim_end(), extra.join("\n\n"))
    }
}

fn rank(c: &str) -> u8 {
    match c {
        "low" => 0,
        "medium" => 1,
        _ => 2,
    }
}

fn union(a: &mut Vec<String>, b: &[String]) {
    for x in b {
        if !a.iter().any(|y| y.eq_ignore_ascii_case(x)) {
            a.push(x.clone());
        }
    }
}

/// The names an entry answers to, normalised.
fn names_of(p: &Proposal) -> Vec<String> {
    std::iter::once(&p.name).chain(p.aliases.iter()).map(|n| norm_name(n)).filter(|n| !n.is_empty()).collect()
}

/// The proposals of all the parts, in order, with the ones that name the same thing joined: the same name or alias (a kind of `note` joins any kind;
/// otherwise the kinds must agree), bodies joined paragraph by paragraph, tags / aliases / relations / pages / sections united, the lowest confidence kept.
pub fn merge(all: Vec<Proposal>) -> Vec<Proposal> {
    let mut out: Vec<Proposal> = Vec::new();
    'next: for p in all {
        let mine = names_of(&p);
        for q in out.iter_mut() {
            let same_kind = q.kind == p.kind || q.kind == "note" || p.kind == "note";
            let theirs = names_of(q);
            if same_kind && mine.iter().any(|n| theirs.contains(n)) {
                if q.kind == "note" && p.kind != "note" {
                    q.kind = p.kind.clone();
                    q.subtype = p.subtype.clone();
                }
                if q.name.split_whitespace().count() < p.name.split_whitespace().count() && norm_name(&q.name) == norm_name(&p.name) {
                    // the same name written more fully the second time
                    q.name = p.name.clone();
                }
                if !norm_para(&q.name).eq(&norm_para(&p.name)) {
                    let nm = p.name.clone();
                    union(&mut q.aliases, &[nm]);
                }
                if q.summary.is_empty() {
                    q.summary = p.summary.clone();
                }
                if q.subtype.is_empty() {
                    q.subtype = p.subtype.clone();
                }
                q.body = join_bodies(&q.body, &p.body);
                union(&mut q.aliases, &p.aliases);
                union(&mut q.tags, &p.tags);
                for r in &p.relations {
                    if !q.relations.iter().any(|x: &Relation| x.to.eq_ignore_ascii_case(&r.to) && x.kind.eq_ignore_ascii_case(&r.kind)) {
                        q.relations.push(r.clone());
                    }
                }
                for pg in &p.pages {
                    if !q.pages.contains(pg) {
                        q.pages.push(*pg);
                    }
                }
                q.pages.sort_unstable();
                union(&mut q.sections, &p.sections);
                if q.quote.is_empty() {
                    q.quote = p.quote.clone();
                }
                if rank(&p.confidence) < rank(&q.confidence) {
                    q.confidence = p.confidence.clone();
                }
                for w in &p.warnings {
                    if !q.warnings.contains(w) {
                        q.warnings.push(w.clone());
                    }
                }
                q.cut |= p.cut;
                continue 'next;
            }
        }
        out.push(p);
    }
    // an alias that is just the name again
    for p in out.iter_mut() {
        let me = norm_name(&p.name);
        p.aliases.retain(|a| norm_name(a) != me);
    }
    out
}

// ── against the world ───────────────────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Existing {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub norm: String,
    pub aliases: Vec<String>,
}

/// The names of the world's entities (the one world only).
pub fn existing_of(db: &Connection, wid: i64) -> Vec<Existing> {
    let Ok(mut st) = db.prepare("SELECT id, name, kind, COALESCE(aliases,'') FROM entities WHERE world_id=?1") else { return vec![] };
    st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))
        .map(|it| {
            it.flatten()
                .map(|(id, name, kind, aliases)| Existing { id, norm: norm_name(&name), name, kind, aliases: aliases.split([',', ';']).map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect() })
                .collect()
        })
        .unwrap_or_default()
}

/// How a proposal matches an existing entity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Hit {
    pub id: i64,
    pub name: String,
    pub kind: String,
    /// "exact", "alias", "normalised" or "similar"
    pub how: String,
    pub score: f64,
}

/// The existing entities this proposal may be the same as, best first (at most 3). `exact`: the same name apart from case; `alias`: one of its names is an
/// alias of the entity or the entity's name is one of its aliases; `normalised`: the same once accents, articles and punctuation are gone; `similar`:
/// a near name (token containment or a small edit distance, at least 0.85).
pub fn find_existing(existing: &[Existing], p: &Proposal) -> Vec<Hit> {
    let mine = names_of(p);
    let own = norm_name(&p.name);
    let mut hits: Vec<Hit> = Vec::new();
    for e in existing {
        let alias_norms: Vec<String> = e.aliases.iter().map(|a| norm_name(a)).collect();
        let (how, score) = if e.name.trim().to_lowercase() == p.name.trim().to_lowercase() {
            ("exact", 1.0)
        } else if mine.iter().any(|n| alias_norms.contains(n)) || alias_norms.contains(&own) || p.aliases.iter().any(|a| e.name.trim().to_lowercase() == a.trim().to_lowercase()) {
            ("alias", 0.98)
        } else if mine.contains(&e.norm) {
            ("normalised", 0.95)
        } else {
            let s = mine.iter().map(|n| similarity(n, &e.norm)).fold(0.0, f64::max);
            if s >= 0.85 { ("similar", s) } else { continue }
        };
        // a character is not a location: only the same kind (or a note, which may be anything) counts for the weaker matches
        let same_kind = e.kind == p.kind || e.kind == "note" || p.kind == "note";
        if !same_kind && how != "exact" {
            continue;
        }
        hits.push(Hit { id: e.id, name: e.name.clone(), kind: e.kind.clone(), how: how.into(), score });
    }
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(a.id.cmp(&b.id)));
    hits.truncate(3);
    hits
}

/// The hit as the review list shows it, with what the default decision should be: a sure match (exact / alias / normalised) merges when the GM chose
/// "update existing", a near name is only a hint.
pub fn hint(hits: &[Hit], update_existing: bool) -> Value {
    match hits.first() {
        None => json!({"decision": "create", "candidates": []}),
        Some(h) => {
            let sure = matches!(h.how.as_str(), "exact" | "alias" | "normalised");
            let (action, target) = if sure && update_existing { ("merge", h.id) } else { ("create", 0) };
            json!({"decision": action, "target_id": target, "candidates": hits})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, kind: &str, body: &str) -> Proposal {
        Proposal { name: name.into(), kind: kind.into(), body: body.into(), confidence: "high".into(), ..Default::default() }
    }

    #[test]
    fn names_are_compared_without_case_accents_articles_or_punctuation() {
        assert_eq!(norm_name("The Gull's  Nest!"), "gull s nest");
        assert_eq!(norm_name("Café Noir"), "cafe noir");
        assert_eq!(norm_name("Der Hafen"), "hafen");
        assert_eq!(norm_name("The"), "the");
        assert!(similarity("mira voss", "captain mira voss") >= 0.9);
        assert!(similarity("harbour master", "harbor master") > 0.85);
        assert!(similarity("mira", "tomas") < 0.5);
        assert_eq!(similarity("", "x"), 0.0);
    }

    #[test]
    fn the_same_entry_from_two_parts_is_one_with_both_texts_and_pages() {
        let mut a = p("Captain Mira", "character", "She runs the Gull.");
        a.pages = vec![2];
        a.tags = vec!["ship".into()];
        a.aliases = vec!["Cap".into()];
        let mut b = p("captain  MIRA", "character", "She runs the Gull.\n\nShe hates the harbor master.");
        b.pages = vec![3];
        b.confidence = "low".into();
        b.relations = vec![Relation { to: "Bob".into(), kind: "mate".into() }];
        let mut c = p("Cap", "note", "Sometimes called Cap.");
        c.pages = vec![3];
        let other = p("Pier 9", "location", "Dock.");
        let m = merge(vec![a, other, b, c]);
        assert_eq!(m.len(), 2, "{m:?}");
        assert_eq!(m[0].name, "Captain Mira");
        assert_eq!(m[0].body.matches("She runs the Gull.").count(), 1, "the repeated paragraph is not doubled: {}", m[0].body);
        assert!(m[0].body.contains("hates the harbor master") && m[0].body.contains("Sometimes called Cap."));
        assert_eq!(m[0].pages, vec![2, 3]);
        assert_eq!(m[0].confidence, "low", "the lowest confidence wins");
        assert!(m[0].aliases.iter().any(|a| a == "Cap") && m[0].relations.len() == 1);
        // two different people with the same first name stay apart
        let m = merge(vec![p("Tomas", "character", "a"), p("Tomas Hale", "character", "b")]);
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn existing_entities_are_matched_by_name_alias_normalised_name_and_a_near_name() {
        let ex = vec![
            Existing { id: 1, name: "Captain Mira".into(), kind: "character".into(), norm: norm_name("Captain Mira"), aliases: vec!["Cap".into()] },
            Existing { id: 2, name: "The Gull".into(), kind: "item".into(), norm: norm_name("The Gull"), aliases: vec![] },
            Existing { id: 3, name: "Harbour Master".into(), kind: "character".into(), norm: norm_name("Harbour Master"), aliases: vec![] },
            Existing { id: 4, name: "Pier 9".into(), kind: "location".into(), norm: norm_name("Pier 9"), aliases: vec![] },
        ];
        let h = find_existing(&ex, &p("captain mira", "character", ""));
        assert_eq!((h[0].id, h[0].how.as_str()), (1, "exact"));
        let mut by_alias = p("Cap", "character", "");
        by_alias.aliases = vec![];
        assert_eq!((find_existing(&ex, &by_alias)[0].id, find_existing(&ex, &by_alias)[0].how.clone()), (1, "alias".to_string()));
        assert_eq!(find_existing(&ex, &p("Gull", "item", ""))[0].how, "normalised");
        let near = find_existing(&ex, &p("Harbor Master", "character", ""));
        assert_eq!((near[0].id, near[0].how.as_str()), (3, "similar"));
        assert!(find_existing(&ex, &p("Harbor Master", "location", "")).is_empty(), "a place is not a person");
        assert!(find_existing(&ex, &p("Somebody Else", "character", "")).is_empty());
        // the default decision
        assert_eq!(hint(&find_existing(&ex, &p("Captain Mira", "character", "")), true)["decision"], "merge");
        assert_eq!(hint(&find_existing(&ex, &p("Captain Mira", "character", "")), false)["decision"], "create");
        assert_eq!(hint(&near, true)["decision"], "create", "a near name is only a hint");
    }
}
