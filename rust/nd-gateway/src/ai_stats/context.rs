//! What an AI stats run reads before it writes (plan D8): the entity, its media on demand, the world's own
//! rules, the world's existing stat blocks of the same kind, and the bundled catalog — each inside its share
//! of the model's window. Nothing here calls a model except `complete`, and only when the GM asked for media.

use crate::entity_fields;
use crate::long_io::est;
use crate::retrieval;
use crate::world_workbench::rank::Bm25;
use rusqlite::{params, Connection};
use serde_json::{Map, Value, json};

/// The words that make a rules passage worth reading for statistics, whatever the world calls its sections.
const RULE_WORDS: &str = "stats health hit points defence defense armour armor attack damage speed ability tier level rank power loot cost rarity";

/// An entity's text over this is condensed before it goes in (the story prose is not what sets the numbers).
const ENTITY_SHARE: f64 = 0.30;
const RULES_SHARE: f64 = 0.30;
const EXAMPLES_SHARE: f64 = 0.20;
const MEDIA_SHARE: f64 = 0.10;
const DATA_SHARE: f64 = 0.05;

#[derive(Debug, Clone)]
pub struct Passage {
    pub id: String,
    pub kind: &'static str,
    pub title: String,
    pub text: String,
    pub url: String,
}

impl Passage {
    /// The block the prompt gets: its label, its title and its text.
    pub fn render(&self) -> String {
        format!("[{}] {}:\n{}", self.id, self.title, self.text)
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Opts {
    pub tier: String,
    pub power: String,
    pub role: String,
    pub party_size: i64,
    pub instruction: String,
    pub variants: usize,
    pub hints: Vec<String>,
    pub read_media: bool,
    pub use_template: Option<i64>,
    pub think: String,
    pub window: i64,
}

/// The keys a written section should carry when the world's own examples do not say. Per kind, from the
/// built-in Stat Block template, which is what the combat tracker reads.
pub fn default_keys(kind: &str) -> Vec<&'static str> {
    match kind {
        "creature" | "character" | "npc" => vec!["Health", "Armor", "Attack Pool", "Defense Pool", "Speed", "Abilities"],
        "item" => vec!["Rarity", "Cost", "Damage", "Weight", "Notes"],
        "feat" => vec! ["Cost", "Requirement", "Effect"],
        "location" => vec!["Danger", "Resources", "Travel"],
        "organization" => vec!["Assets", "Influence", "Reach"],
        "event" => vec!["When", "Where", "Consequence"],
        _ => vec!["Notes"],
    }
}

/// The TARGET block: what exactly the model must fill, in the shape the app can store.
pub fn target_text(fields: &[entity_fields::Field], keys: &[&str]) -> String {
    if !fields.is_empty() {
        let mut out = String::new();
        for f in fields {
            let mut bits: Vec<String> = vec![f.ftype.clone()];
            if !f.options.is_empty() {
                bits.push(format!("one of: {}", f.options.join(" / ")));
            }
            if f.ftype == "list" {
                let sub = f.item_fields.iter().map(|s| format!("{}: {}", s.id, s.label)).collect::<Vec<_>>().join(", ");
                bits.push(format!("items as {{\"name\":…, \"effect\":…}} with {}", if sub.is_empty() { "any keys".to_string() } else { sub }));
            }
            out.push_str(&format!("{} — {} ({})\n", f.id, f.label, bits.join(", ")));
        }
        return out.trim_end().to_string();
    }
    format!("Write these keys as `* **Key**: value` lines (add more if the rules name them): {}", keys.join(", "))
}

fn words(s: &str) -> Vec<String> {
    crate::world_workbench::rank::tokens(s)
}

/// Keep passages while the running total stays inside `budget` tokens; an over-long one is cut at a line.
pub fn fit(items: Vec<(String, String, String, String, &'static str, String)>, budget: i64) -> Vec<Passage> {
    let mut out: Vec<Passage> = Vec::new();
    let mut used = 0i64;
    for (id, title, text, url, kind, _) in items {
        let text = text;
        let cost = est(&title) + est(&text);
        if used + cost > budget {
            if out.is_empty() {
                // the first one always comes, cut to the budget, so a small window still gets something
                let chars: String = text.chars().take(400).collect();
                out.push(Passage { id, kind, title, text: chars, url });
            }
            break;
        }
        used += cost;
        out.push(Passage { id, kind, title, text, url });
    }
    out
}

/// The window a run works in: what Studio reported, else what the GM asked for, else a safe 16k. Capped at
/// 65,536 (the owner's 60-70k setup) so a wild number cannot ask for a wild allocation.
pub fn window_for(opts_window: i64) -> i64 {
    let w = if opts_window > 0 { opts_window } else { let k = long_io_known(); if k > 0 { k } else { 16_384 } };
    w.clamp(2_048, 65_536)
}

fn long_io_known() -> i64 {
    crate::long_io::known_window()
}

/// Everything one entity needs for a stats draft, with no model calls. Err only when the entity is not in
/// this world.
pub fn gather(db: &Connection, wid: i64, entity_id: i64, opts: &Opts) -> Result<Ctx, String> {
    let entity: Map<String, Value> = db
        .query_row(
            "SELECT id, name, kind, COALESCE(subtype,''), COALESCE(aliases,''), COALESCE(tags,''), COALESCE(summary,''), COALESCE(body,''), COALESCE(template_id,0), COALESCE(custom_fields_json,'{}') FROM entities WHERE id=?1 AND world_id=?2",
            params![entity_id, wid],
            |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "subtype": r.get::<_, String>(3)?, "aliases": r.get::<_, String>(4)?, "tags": r.get::<_, String>(5)?, "summary": r.get::<_, String>(6)?, "body": r.get::<_, String>(7)?, "template_id": r.get::<_, i64>(8)?, "custom_fields_json": r.get::<_, String>(9)?})),
        )
        .ok()
        .and_then(|v| v.as_object().cloned())
        .ok_or_else(|| "No such entity in this world".to_string())?;
    // the evidence gets the window minus what the answer and its thinking may need (the model's answer is part of the same window)
    let full = window_for(opts.window);
    let window = (full - super::answer::answer_reserve(full, &opts.think)).max(1_024);
    let template_id = entity.get("template_id").and_then(Value::as_i64).unwrap_or(0);
    let mut fields = entity_fields::template_fields(db, template_id);
    if fields.is_empty() {
        if let Some(t) = opts.use_template { fields = entity_fields::template_fields(db, t); }
    }
    let kind = entity.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
    let body = entity.get("body").and_then(Value::as_str).unwrap_or("").to_string();
    let target = if fields.is_empty() { super::format::target_for(db, wid, &entity, opts.use_template) } else { super::format::Target { mode: super::format::Mode::Fields { template_id: if template_id > 0 { template_id } else { opts.use_template.unwrap_or(0) }, fields: fields.clone() }, heading: "Stats", section_names: &["Stats", "Stat block", "Statistics"] } };
    let target_text = match &target.mode {
        super::format::Mode::Fields { fields, .. } => target_text(fields.as_slice(), &default_keys(&kind)),
        _ => target_text(&[], &default_keys(&kind)),
    };
    // the stats that are already there are the thing to replace, and they must not be read as the entity's prose
    let section_names: Vec<&str> = target.section_names.iter().copied().collect();
    let current = match &target.mode {
        super::format::Mode::Fields { template_id: tid, .. } => entity_fields::entity_fields_text(db, *tid, entity.get("custom_fields_json").and_then(Value::as_str).unwrap_or("")),
        _ => super::format::find_section(&body, &section_names).map(|r| body[r].to_string()).unwrap_or_default(),
    };
    let entity_body = super::format::remove_section(&body, &section_names);
    let mut entity_block = format!(
        "NAME: {}\nKIND: {}{}\nSUMMARY: {}\n\nTEXT:\n{}",
        entity.get("name").and_then(Value::as_str).unwrap_or(""),
        kind,
        entity.get("subtype").and_then(Value::as_str).filter(|s| !s.is_empty()).map(|s| format!(" ({s})")).unwrap_or_default(),
        entity.get("summary").and_then(Value::as_str).unwrap_or(""),
        entity_body.trim()
    );
    // the GM's private notes and the connections, both of which hold numbers the world already decided
    let mut notes: Vec<String> = Vec::new();
    if let Ok(mut st) = db.prepare("SELECT content FROM entity_notes WHERE entity_id=?1 ORDER BY created_at DESC LIMIT 12") {
        for c in st.query_map(params![entity_id], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            let t: String = c.chars().take(1200).collect();
            if !t.trim().is_empty() {
                notes.push(t);
            }
        }
    }
    if !notes.is_empty() {
        entity_block.push_str(&format!("\n\nGM NOTES:\n{}", notes.join("\n---\n")));
    }
    let mut links: Vec<String> = Vec::new();
    if let Ok(mut st) = db.prepare(
        "SELECT CASE WHEN l.source_id=?1 THEN e.name ELSE s.name END FROM entity_links l JOIN entities e ON e.id=l.target_id JOIN entities s ON s.id=l.source_id WHERE (l.source_id=?1 OR l.target_id=?1) LIMIT 30",
    ) {
        for n in st.query_map(params![entity_id], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            links.push(n);
        }
    }
    if !links.is_empty() {
        entity_block.push_str(&format!("\n\nCONNECTED TO: {}", links.join(", ")));
    }
    if !current.trim().is_empty() {
        entity_block.push_str(&format!("\n\nCURRENT STATS (these are to be replaced):\n{}", current.trim()));
    }

    // RULES: the world's own text, cut at its headings, ranked by the words a stat block cares about
    let world: Map<String, Value> = db
        .query_row("SELECT COALESCE(rules_md,''), COALESCE(name,'') FROM worlds WHERE id=?1", params![wid], |r| Ok(json!({"rules_md": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?})))
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let rules_md = retrieval::world_rules_markdown(&world);
    let query = format!("{} {} {} {} {}", kind, entity.get("subtype").and_then(Value::as_str).unwrap_or(""), entity.get("tags").and_then(Value::as_str).unwrap_or(""), fields.iter().map(|f| f.label.clone()).collect::<Vec<_>>().join(" "), RULE_WORDS);
    let qt: Vec<String> = words(&query);
    let sections = retrieval::rules_sections(&rules_md);
    let toks: Vec<Vec<String>> = sections.iter().map(|(_, t)| words(t)).collect();
    let refs: Vec<&[String]> = toks.iter().map(|t| t.as_slice()).collect();
    let bm = Bm25::new(&refs);
    let mut scored: Vec<(f64, usize)> = refs.iter().enumerate().map(|(i, r)| (bm.score(r, &qt), i)).collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut rules: Vec<(String, String, String, String, &'static str, String)> = Vec::new();
    for (score, i) in scored.into_iter().filter(|(s, _)| *s > 0.0).take(12) {
        let (title, text) = &sections[i];
        let t: String = text.chars().take(1800).collect();
        rules.push((format!("R{}", rules.len() + 1), title.clone(), t, String::new(), "rule", format!("{score:.2}")));
    }
    let mut rules = fit(rules, (window as f64 * RULES_SHARE) as i64);
    // a system the world's characters actually use adds its digest, because its dice and tracks are the rules
    if let Some(d) = sheet_digest(db, wid) {
        rules.insert(0, Passage { id: "R0".into(), kind: "rule", title: d.0, text: d.1, url: String::new() });
    }

    // EXAMPLES: the world's own stat blocks of this kind, so the numbers land in the same scale
    let mut examples: Vec<(String, String, String, String, &'static str, String)> = Vec::new();
    if let Ok(mut st) = db.prepare("SELECT id, name, COALESCE(summary,''), COALESCE(body,''), COALESCE(tags,''), COALESCE(subtype,''), COALESCE(template_id,0), COALESCE(custom_fields_json,'{}') FROM entities WHERE world_id=?1 AND kind=?2 AND id<>?3 LIMIT 200") {
        let rows = st
            .query_map(params![wid, kind, entity_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, i64>(6)?, r.get::<_, String>(7)?)))
            .map(|it| it.flatten().collect::<Vec<_>>())
            .unwrap_or_default();
        let mine: Vec<String> = entity.get("tags").and_then(Value::as_str).unwrap_or("").split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        let mut cands = vec![];
        for (id, name, sum, body, tags, sub, tpl, cf) in rows {
            let mut m: Map<String, Value> = Map::new();
            m.insert("body".into(), json!(body));
            m.insert("template_id".into(), json!(tpl));
            m.insert("custom_fields_json".into(), json!(cf));
            if !super::format::has_stats(db, &m) {
                continue;
            }
            let their: Vec<String> = tags.split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
            let shared = mine.iter().filter(|t| their.iter().any(|u| u == *t)).count() as f64;
            let score = bm.score(&words(&format!("{name} {sum} {tags} {sub}")), &qt) + 2.0 * shared + if tpl == template_id && tpl > 0 { 3.0 } else { 0.0 };
            let text = match super::format::find_section(&body, &["Stats", "Stat block", "Statistics", "Attributes"]) {
                Some(r) => body[r].to_string(),
                None => entity_fields::entity_fields_text(db, tpl, &cf),
            };
            if text.trim().is_empty() {
                continue;
            }
            cands.push((score, id, name, text));
        }
        cands.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        for (i, (_, id, name, text)) in cands.into_iter().take(3).enumerate() {
            let t: String = text.chars().take(1200).collect();
            examples.push((format!("X{}", i + 1), name, t, format!("/entity/{id}"), "example", String::new()));
        }
    }
    let examples = fit(examples, (window as f64 * EXAMPLES_SHARE) as i64);

    // DATA: the bundled equipment catalog, only when the world has no rules of its own to copy
    let mut data: Vec<(String, String, String, String, &'static str, String)> = Vec::new();
    if kind == "item" && world.get("rules_md").and_then(Value::as_str).unwrap_or("").trim().is_empty() {
        let name = entity.get("name").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let sub = entity.get("subtype").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let items = nd_render::app::data()["catalog_equipment"].as_array().cloned().unwrap_or_default();
        let mut picked: Vec<(i64, Value)> = items.iter().cloned().map(|it| {
            let nm = it["name"].as_str().unwrap_or("").to_lowercase();
            let cat = it["category"].as_str().unwrap_or("").to_lowercase();
            let s = if !sub.is_empty() && cat == sub { 4 } else { 0 } + if nm.split_whitespace().any(|w| name.contains(w)) { 3 } else { 0 };
            (s, it)
        }).filter(|(s, _)| *s > 0).collect();
        picked.sort_by(|a, b| b.0.cmp(&a.0));
        for (i, (_, it)) in picked.into_iter().take(5).enumerate() {
            data.push((format!("G{}", i + 1), it["name"].as_str().unwrap_or("").to_string(), format!("{}, {}, cost {}", it["category"].as_str().unwrap_or(""), it["rarity"].as_str().unwrap_or(""), it["cost"].as_str().unwrap_or(&it["cost"].to_string())), String::new(), "data", String::new()));
        }
    }
    let data = fit(data, (window as f64 * DATA_SHARE) as i64);

    // MEDIA: what has already been read about this entity (the cache is world-wide, not project-wide)
    let mut media: Vec<Passage> = Vec::new();
    let mut pending = 0usize;
    let mut pending_media: Vec<crate::world_workbench::media::Medium> = Vec::new();
    let mut unreadable = 0usize;
    for (m, st) in crate::world_workbench::media::entity_media(db, wid, entity_id) {
        match st {
            crate::world_workbench::media::State::Read { text, .. } => {
                if media.len() < 8 {
                    media.push(Passage { id: format!("M{}", media.len() + 1), kind: "media", title: format!("{} — {}", m.entity, m.label()), text: text.chars().take(900).collect(), url: m.url.clone() });
                }
            }
            crate::world_workbench::media::State::Pending => {
                pending += 1;
                if pending_media.len() < 6 {
                    pending_media.push(m.clone());
                }
            }
            crate::world_workbench::media::State::Unreadable(_) => unreadable += 1,
            crate::world_workbench::media::State::NameOnly => {}
        }
    }
    let media_note = match (pending, unreadable) {
        (0, 0) => String::new(),
        (p, 0) => format!("{p} picture or clip of this entity has not been read yet"),
        (0, u) => format!("{u} item could not be read"),
        (p, u) => format!("{p} not read, {u} unreadable"),
    };
    let mut ctx = Ctx {
        entity_name: entity.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
        entity_kind: kind.clone(),
        entity_block,
        media,
        media_note,
        pending,
        pending_media,
        rules,
        examples,
        data,
        target_text,
        window,
    };
    ctx.trim_to_window();
    Ok(ctx)
}

/// A sheet system most of the world's characters use, as a short digest (`system_digests`).
fn sheet_digest(db: &Connection, wid: i64) -> Option<(String, String)> {
    let slug: String = db
        .prepare("SELECT COALESCE(t.slug,'') FROM player_characters p JOIN sheet_templates t ON t.id=p.template_id WHERE p.world_id=?1 AND t.slug<>'' GROUP BY t.slug ORDER BY COUNT(*) DESC LIMIT 1")
        .ok()?
        .query_row(params![wid], |r| r.get(0))
        .ok()?;
    let text = nd_render::app::data()["system_digests"].get(&slug)?.as_str()?.to_string();
    Some((format!("Sheet system: {slug}"), text.chars().take(1500).collect()))
}

/// The parts of a run that need the model: read this entity's own pictures and clips when the GM asked (at
/// most six, stored in the world's media cache like any other read), and condense an entity text bigger
/// than its share. A model that cannot see pictures says so in `media_note` instead of sending them.
pub async fn complete(cfg: &crate::config::Config, b: &crate::ai::Backend, model: &str, wid: i64, ctx: &mut Ctx, opts: &Opts) {
    use crate::world_workbench::media;
    if opts.read_media && !ctx.pending_media.is_empty() {
        let uploads = match crate::writes::open(cfg) { Some(db) => media::uploads_of(&db), None => return };
        let mut vision: Option<Option<bool>> = None;
        for m in ctx.pending_media.clone().iter().take(6) {
            match media::read_one(cfg, b, model, &uploads, wid, m, &mut vision).await {
                Ok(text) => ctx.media.push(Passage { id: format!("M{}", ctx.media.len() + 1), kind: "media", title: format!("{} — {}", m.entity, m.label()), text: text.chars().take(900).collect(), url: m.url.clone() }),
                Err((why, _)) => {
                    if why == "the loaded model cannot read pictures" {
                        ctx.media_note = "pictures skipped: the loaded model cannot read pictures".into();
                        break;
                    }
                    ctx.media_note = format!("{} could not be read ({why})", m.label());
                }
            }
        }
    }
    let share = (ctx.window as f64 * ENTITY_SHARE) as i64;
    if est(&ctx.entity_block) > share {
        let task = "keep every number, ability, weapon, equipment, size, speed, weakness and physical detail; drop story prose";
        let condensed = crate::long_io::condense_long(b, model, &ctx.entity_block, task, ctx.window, share, &|_| {}).await;
        if !condensed.trim().is_empty() {
            ctx.entity_block = condensed;
        }
    }
    ctx.trim_to_window();
}

#[derive(Debug, Clone, Default)]
pub struct Ctx {
    pub entity_name: String,
    pub entity_kind: String,
    pub entity_block: String,
    pub media: Vec<Passage>,
    pub media_note: String,
    pub pending: usize,
    pub pending_media: Vec<crate::world_workbench::media::Medium>,
    pub rules: Vec<Passage>,
    pub examples: Vec<Passage>,
    pub data: Vec<Passage>,
    pub target_text: String,
    pub window: i64,
}

impl Ctx {
    /// The entity block is the one piece that cannot simply be dropped: an over-long one is condensed
    /// (that happens in `complete`, with the model) — here it is only cut so the rest fits.
    fn trim_to_window(&mut self) {
        let fixed = est(&self.target_text) + 600;
        let mut used = fixed + self.rules.iter().chain(self.examples.iter()).chain(self.data.iter()).chain(self.media.iter()).map(|p| est(&p.title) + est(&p.text) + 12).sum::<i64>();
        let cap = self.window * 85 / 100;
        let mut keep = self.entity_block.clone();
        while used > cap && keep.contains('\n') {
            keep.truncate(keep.rfind('\n').unwrap_or(0));
            used = fixed + est(&keep) + self.rules.iter().chain(self.examples.iter()).chain(self.data.iter()).chain(self.media.iter()).map(|p| est(&p.title) + est(&p.text) + 12).sum::<i64>();
        }
        if used > cap {
            // still too much: the examples and the catalog are the first to go
            self.examples.clear();
            self.data.clear();
        }
        self.entity_block = keep;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_gets_keys_of_its_own() {
        assert!(default_keys("creature").contains(&"Health"));
        assert!(default_keys("item").contains(&"Cost"));
        assert_eq!(default_keys("note"), vec!["Notes"]);
    }

    #[test]
    fn a_template_target_names_its_ids_types_and_options() {
        let fields = entity_fields::parse_fields(r#"[{"id":"status","label":"Status","type":"select","options":["Alive","Dead"]},{"id":"abilities","label":"Abilities","type":"list","item_fields":[{"id":"name","label":"Name","type":"text"}]}]"#);
        let t = target_text(&fields, &[]);
        assert!(t.contains("status — Status (select, one of: Alive / Dead)"), "{t}");
        assert!(t.contains("abilities — Abilities (list, items as"), "{t}");
        assert!(!target_text(&[], &["Health", "Armor"]).contains("select"));
        assert!(target_text(&[], &["Health", "Armor"]).contains("Health, Armor"));
    }

    #[test]
    fn the_window_is_capped_and_never_absurd() {
        assert_eq!(window_for(4096), 4096);
        assert_eq!(window_for(9_000_000), 65_536);
        assert!(window_for(0) >= 2_048);
    }

    #[test]
    fn fit_keeps_the_first_passages_and_always_at_least_one() {
        let big = "word ".repeat(4000);
        let items = vec![("R1".to_string(), "Health".into(), big.clone(), String::new(), "rule", String::new()), ("R2".to_string(), "Armor".into(), big, String::new(), "rule", String::new())];
        let kept = fit(items, 50);
        assert_eq!(kept.len(), 1, "one over-long passage still goes in, cut");
        assert_eq!(kept[0].id, "R1");
        assert_eq!(kept[0].kind, "rule");
    }
}
