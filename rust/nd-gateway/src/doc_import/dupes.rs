//! The same entry found twice: across the parts of a document (merged into one proposal), and against the entities the world already has (a hint to
//! merge into them instead of creating a second one). Pure functions over names and text; nothing here touches the database except `existing_of`.

use super::proposal::{Proposal, Relation};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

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

/// The spellings one name may be written in, folded to one key (docs/IMPORT_PLAN.md IM-19): "Khalid" and "Halid", "Tsar" and "Czar", "Yolka" and "Elka",
/// "Wolf" and "Volf", "Mara" and "Marra" give the same key. Works on a normalised name (`norm_name` already turns Cyrillic into Latin, so й / х / ё / ц arrive
/// as y / kh / yo / ts). Returns the keys to compare (today one); a key is never empty for a non-empty name.
pub fn variant_keys(norm: &str) -> Vec<String> {
    let mut s = norm.to_string();
    for (from, to) in [("kh", "h"), ("ts", "c"), ("tz", "c"), ("cz", "c"), ("yo", "e"), ("iy", "i"), ("yi", "i"), ("y", "i"), ("w", "v")] {
        s = s.replace(from, to);
    }
    let mut out = String::with_capacity(s.len());
    let mut last = ' ';
    for c in s.chars() {
        if c == last && c != ' ' {
            continue;
        }
        out.push(c);
        last = c;
    }
    if out.trim().is_empty() {
        return vec![];
    }
    vec![out]
}

/// All the translit keys of a proposal's or entity's names (already normalised).
fn translit_keys(norms: &[String]) -> Vec<String> {
    let mut out: Vec<String> = norms.iter().flat_map(|n| variant_keys(n)).collect();
    out.sort();
    out.dedup();
    out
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
    // token containment needs two words on both sides: skip the sets for the (many) one-word names
    if a.contains(' ') && b.contains(' ') {
        let (ta, tb): (HashSet<&str>, HashSet<&str>) = (a.split(' ').collect(), b.split(' ').collect());
        let (small, big) = if ta.len() <= tb.len() { (&ta, &tb) } else { (&tb, &ta) };
        if small.len() >= 2 && small.iter().all(|t| big.contains(t)) {
            return 0.9;
        }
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
    // the file an entry came from (empty when unknown)
    let file_of = |p: &Proposal| p.source.as_ref().map(|s| s.path.clone()).unwrap_or_default();
    'next: for p in all {
        let mine = names_of(&p);
        let mine_t = translit_keys(&mine);
        for q in out.iter_mut() {
            let same_kind = q.kind == p.kind || q.kind == "note" || p.kind == "note";
            let theirs = names_of(q);
            // another spelling of a name (Khalid / Halid) joins entries of different files only: inside one file the same name is written the same way
            let (fp, fq) = (file_of(&p), file_of(q));
            let other_file = !fp.is_empty() && !fq.is_empty() && fp != fq;
            let translit = other_file && { let tq = translit_keys(&theirs); mine_t.iter().any(|k| tq.contains(k)) };
            if same_kind && (mine.iter().any(|n| theirs.contains(n)) || translit) {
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
    /// "exact", "alias", "normalised", "translit" or "similar"
    pub how: String,
    pub score: f64,
}

/// The default threshold of the "similar" hint and the three the dialog offers.
pub const SIMILAR_DEFAULT: f64 = 0.85;
pub const SIMILAR_CHOICES: [f64; 3] = [0.80, 0.85, 0.90];
/// What a "translit" match scores (between normalised 0.95 and the best similar).
pub const TRANSLIT_SCORE: f64 = 0.93;

/// The world's names, indexed once per review (docs/IMPORT_PLAN.md IM-19): the exact, alias, normalised and translit levels are hash lookups, so a world
/// of thousands of entities costs a proposal a few lookups plus the cheap scan of the near-name hint.
pub struct Index {
    items: Vec<Existing>,
    exact: HashMap<String, Vec<usize>>,
    alias_norm: HashMap<String, Vec<usize>>,
    norm: HashMap<String, Vec<usize>>,
    translit: HashMap<String, Vec<usize>>,
}

fn lower(s: &str) -> String {
    s.trim().to_lowercase()
}

impl Index {
    pub fn new(items: Vec<Existing>) -> Index {
        let mut ix = Index { items: Vec::new(), exact: HashMap::new(), alias_norm: HashMap::new(), norm: HashMap::new(), translit: HashMap::new() };
        for (i, e) in items.iter().enumerate() {
            ix.exact.entry(lower(&e.name)).or_default().push(i);
            ix.norm.entry(e.norm.clone()).or_default().push(i);
            let alias_norms: Vec<String> = e.aliases.iter().map(|a| norm_name(a)).collect();
            for a in alias_norms.iter().filter(|a| !a.is_empty()) {
                ix.alias_norm.entry(a.clone()).or_default().push(i);
            }
            let mut all = vec![e.norm.clone()];
            all.extend(alias_norms);
            for k in translit_keys(&all) {
                ix.translit.entry(k).or_default().push(i);
            }
        }
        ix.items = items;
        ix
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The existing entities this proposal may be the same as, best first (at most 3). `exact`: the same name apart from case; `alias`: one of its names is
    /// an alias of the entity or the entity's name is one of its aliases; `normalised`: the same once accents, articles and punctuation are gone; `translit`:
    /// the same once other spellings of a transliteration are folded (Khalid / Halid); `similar`: a near name (token containment or a small edit distance,
    /// at least `min_similar`). A character is not a location: only the same kind (or a note) counts for the weaker matches.
    pub fn find(&self, p: &Proposal, min_similar: f64) -> Vec<Hit> {
        let mine = names_of(p);
        let own = norm_name(&p.name);
        let mine_t = translit_keys(&mine);
        let mut level: HashMap<usize, (&'static str, f64)> = HashMap::new();
        let mut put = |i: usize, how: &'static str, score: f64| {
            let e = level.entry(i).or_insert((how, score));
            if score > e.1 {
                *e = (how, score);
            }
        };
        let get = |m: &HashMap<String, Vec<usize>>, k: &str| m.get(k).cloned().unwrap_or_default();
        for i in get(&self.exact, &lower(&p.name)) {
            put(i, "exact", 1.0);
        }
        for n in mine.iter().chain(std::iter::once(&own)) {
            for i in get(&self.alias_norm, n) {
                put(i, "alias", 0.98);
            }
        }
        for a in &p.aliases {
            for i in get(&self.exact, &lower(a)) {
                put(i, "alias", 0.98);
            }
        }
        for n in &mine {
            for i in get(&self.norm, n) {
                put(i, "normalised", 0.95);
            }
        }
        for k in &mine_t {
            for i in get(&self.translit, k) {
                put(i, "translit", TRANSLIT_SCORE);
            }
        }
        let mut hits: Vec<Hit> = Vec::new();
        let same_kind = |e: &Existing| e.kind == p.kind || e.kind == "note" || p.kind == "note";
        for (i, (how, score)) in &level {
            let e = &self.items[*i];
            if !same_kind(e) && *how != "exact" {
                continue;
            }
            hits.push(Hit { id: e.id, name: e.name.clone(), kind: e.kind.clone(), how: (*how).into(), score: *score });
        }
        // the near-name hint: only entities no stronger level found, of a kind that fits
        for (i, e) in self.items.iter().enumerate() {
            if level.contains_key(&i) || !same_kind(e) {
                continue;
            }
            let s = mine.iter().map(|n| similarity(n, &e.norm)).fold(0.0, f64::max);
            if s >= min_similar {
                hits.push(Hit { id: e.id, name: e.name.clone(), kind: e.kind.clone(), how: "similar".into(), score: s });
            }
        }
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(a.id.cmp(&b.id)));
        hits.truncate(3);
        hits
    }
}

/// The same as `Index::find` for one proposal against a plain list, at the default threshold (for callers with a single proposal).
pub fn find_existing(existing: &[Existing], p: &Proposal) -> Vec<Hit> {
    Index::new(existing.to_vec()).find(p, SIMILAR_DEFAULT)
}

/// The threshold the GM chose, held to the values the dialog offers (anything else is the default).
pub fn similar_threshold(v: f64) -> f64 {
    SIMILAR_CHOICES.iter().copied().find(|c| (c - v).abs() < 0.001).unwrap_or(SIMILAR_DEFAULT)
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

    fn world(names: &[(&str, &str, &[&str])]) -> Vec<Existing> {
        names.iter().enumerate().map(|(i, (n, k, al))| Existing { id: i as i64 + 1, name: n.to_string(), kind: k.to_string(), norm: norm_name(n), aliases: al.iter().map(|a| a.to_string()).collect() }).collect()
    }

    #[test]
    fn khalid_and_halid_match_as_translit() {
        assert_eq!(variant_keys(&norm_name("Khalid")), variant_keys(&norm_name("Halid")));
        assert_eq!(variant_keys(&norm_name("Халид")), variant_keys(&norm_name("Halid")), "Cyrillic is folded first");
        assert_ne!(variant_keys("khalid"), variant_keys("kamil"));
        let ex = world(&[("Halid", "character", &[]), ("Pier 9", "location", &[])]);
        let h = find_existing(&ex, &p("Khalid", "character", ""));
        assert_eq!((h[0].id, h[0].how.as_str()), (1, "translit"), "{h:?}");
        assert!(h[0].score > 0.9 && h[0].score < 0.95);
        // a place is not a person
        assert!(find_existing(&ex, &p("Khalid", "location", "")).is_empty());
        // the default decision never merges on a transliteration alone: it is a hint
        assert_eq!(hint(&h, true)["decision"], "create");
    }

    #[test]
    fn tsar_and_czar_match() {
        assert_eq!(variant_keys("tsar"), variant_keys("czar"));
        assert_eq!(variant_keys("wolf"), variant_keys("volf"));
        assert_eq!(variant_keys("mara"), variant_keys("marra"));
        assert_eq!(variant_keys("yolka"), variant_keys("elka"));
        let ex = world(&[("Czar Boris", "character", &[])]);
        assert_eq!(find_existing(&ex, &p("Tsar Boris", "character", ""))[0].how, "translit");
        assert!(variant_keys("   ").is_empty());
    }

    #[test]
    fn alias_index_finds_aliases_fast() {
        let mut names: Vec<(String, String, Vec<String>)> = (0..5_000).map(|i| (format!("Person Number{i} Unique{}", i * 7), "character".to_string(), vec![])).collect();
        names[4_321].2 = vec!["Old Cap".to_string()];
        let ex: Vec<Existing> = names.iter().enumerate().map(|(i, (n, k, a))| Existing { id: i as i64 + 1, name: n.clone(), kind: k.clone(), norm: norm_name(n), aliases: a.clone() }).collect();
        let ix = Index::new(ex);
        assert_eq!(ix.len(), 5_000);
        let started = std::time::Instant::now();
        let mut by_alias = p("Old Cap", "character", "");
        by_alias.aliases = vec![];
        let h = ix.find(&by_alias, SIMILAR_DEFAULT);
        assert_eq!((h[0].id, h[0].how.as_str()), (4_322, "alias"));
        let h = ix.find(&p("person number77 unique539", "character", ""), SIMILAR_DEFAULT);
        assert_eq!((h[0].id, h[0].how.as_str()), (78, "exact"));
        assert!(ix.find(&p("Nobody At All", "character", ""), SIMILAR_DEFAULT).is_empty());
        if !cfg!(debug_assertions) {
            assert!(started.elapsed() < std::time::Duration::from_millis(50), "{:?}", started.elapsed());
        }
    }

    #[test]
    fn similar_is_never_merged_automatically() {
        // across files: another spelling merges, a near name does not
        let mut a = p("Khalid", "character", "From the first file.");
        a.source = Some(super::super::proposal::Source { item_idx: -1, path: "a.md".into(), line: 0 });
        let mut b = p("Halid", "character", "From the second file.");
        b.source = Some(super::super::proposal::Source { item_idx: -1, path: "b.md".into(), line: 0 });
        let mut c = p("Harbor Masters", "character", "Near.");
        c.source = b.source.clone();
        let mut d = p("Harbour Master", "character", "Near too.");
        d.source = a.source.clone();
        let m = merge(vec![a.clone(), b.clone(), c, d]);
        assert_eq!(m.len(), 3, "{:?}", m.iter().map(|x| &x.name).collect::<Vec<_>>());
        assert!(m[0].body.contains("first") && m[0].body.contains("second"));
        // inside one file the other spelling stays a separate entry
        let mut b_same = b.clone();
        b_same.source = a.source.clone();
        assert_eq!(merge(vec![a, b_same]).len(), 2);
        // against the world: a near name is a hint with its score, below the threshold it is nothing
        let ex = world(&[("Harbour Master", "character", &[])]);
        let near = p("Harbor Master", "character", "");
        let h = Index::new(ex.clone()).find(&near, 0.80);
        assert_eq!((h[0].how.as_str(), h[0].score > 0.85), ("similar", true), "{h:?}");
        assert!(Index::new(ex.clone()).find(&near, 0.99).is_empty());
        assert_eq!(hint(&h, true)["decision"], "create");
        assert_eq!(similar_threshold(0.9), 0.9);
        assert_eq!(similar_threshold(0.5), SIMILAR_DEFAULT);
    }
}
