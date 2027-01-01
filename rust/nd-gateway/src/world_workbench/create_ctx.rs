//! The creation brief (WB-11, docs/WORKBENCH_BETTER_PLAN.md D4): a small, deterministic block of facts about THIS world that a model needs to make a new entity
//! that fits: the kinds and their subtypes, the template fields of the kind being made, the folders and tags in use, the names already taken by that kind, one
//! example body and the headings of the world's rules. It is trimmed to a token budget, never grows with the world, and is added only to creation turns.
//! GM side only: it feeds the model's prompt, nothing here is shown to a player. `[gmonly]` text never goes into the example.
use rusqlite::{params, Connection};

/// The brief's token budget on a small window, and on a window of at least `WIDE_WINDOW` tokens
pub(crate) const BRIEF_TOKENS: i64 = 1_500;
pub(crate) const BRIEF_TOKENS_WIDE: i64 = 2_500;
pub(crate) const WIDE_WINDOW: i64 = 32_000;
/// …and never above this share of the model's window
const WINDOW_SHARE_PERCENT: i64 = 5;
const MAX_FOLDERS: usize = 20;
const MAX_TAGS: usize = 30;
const MAX_NAMES: usize = 40;
/// (LM-17) The brief of a Large model with a window of 64k and more
pub(crate) const BRIEF_TOKENS_LARGE: i64 = 5_000;
const MAX_NAMES_LARGE: usize = 150;
const EXAMPLE_CHARS: usize = 1_200;
const MAX_HEADINGS: usize = 20;

/// English words that name a kind of thing (a plural `s` is taken off before looking). "quest" and "deity" are not built-in kinds: see `kind_of_class`.
const EN_KINDS: &[(&str, &str)] = &[
    ("npc", "character"), ("character", "character"), ("person", "character"), ("people", "character"), ("hero", "character"), ("villain", "character"), ("merchant", "character"),
    ("smith", "character"), ("blacksmith", "character"), ("innkeeper", "character"), ("keeper", "character"), ("owner", "character"), ("leader", "character"), ("guard", "character"),
    ("priest", "character"), ("captain", "character"), ("elder", "character"), ("guildmaster", "character"), ("thief", "character"), ("wizard", "character"), ("mage", "character"),
    ("king", "character"), ("queen", "character"), ("lord", "character"), ("knight", "character"), ("trader", "character"),
    ("monster", "creature"), ("creature", "creature"), ("beast", "creature"),
    ("city", "location"), ("cities", "location"), ("tavern", "location"), ("location", "location"), ("place", "location"), ("town", "location"), ("village", "location"),
    ("dungeon", "location"), ("castle", "location"), ("temple", "location"), ("inn", "location"), ("shop", "location"), ("region", "location"), ("harbour", "location"), ("harbor", "location"),
    ("faction", "organization"), ("guild", "organization"), ("thieves", "character"), ("organization", "organization"), ("organisation", "organization"), ("cult", "organization"),
    ("item", "item"), ("weapon", "item"), ("artifact", "item"), ("artefact", "item"), ("potion", "item"),
    ("event", "event"), ("festival", "event"),
    ("quest", "quest"), ("god", "deity"), ("goddess", "deity"), ("goddesses", "deity"), ("deity", "deity"), ("deities", "deity"),
];

/// Russian noun stems. A word matches a stem followed by a noun ending only, so "торговая" or "городской" (adjectives) do not count.
const RU_KINDS: &[(&str, &str)] = &[
    ("нпс", "character"), ("персонаж", "character"), ("торгов", "character"), ("кузнец", "character"), ("стражник", "character"), ("жрец", "character"), ("жриц", "character"),
    ("купец", "character"), ("купц", "character"), ("геро", "character"), ("злоде", "character"), ("трактирщик", "character"),
    ("монстр", "creature"), ("существ", "creature"), ("звер", "creature"), ("чудовищ", "creature"),
    ("город", "location"), ("таверн", "location"), ("деревн", "location"), ("подземель", "location"), ("локаци", "location"), ("мест", "location"), ("замок", "location"), ("замк", "location"),
    ("храм", "location"), ("лавк", "location"),
    ("фракци", "organization"), ("гильди", "organization"), ("орден", "organization"), ("культ", "organization"), ("организаци", "organization"),
    ("предмет", "item"), ("артефакт", "item"), ("оружи", "item"), ("зель", "item"),
    ("событи", "event"), ("праздник", "event"), ("фестивал", "event"),
    ("квест", "quest"), ("бог", "deity"), ("богин", "deity"), ("божеств", "deity"),
];
const RU_ENDINGS: [&str; 39] = ["", "а", "я", "у", "ю", "ы", "и", "е", "о", "ь", "й", "ом", "ем", "ой", "ей", "ам", "ям", "ами", "ями", "ах", "ях", "ов", "ев", "ью", "ия", "ии", "ию", "ией", "ие", "ий",
    "ец", "ца", "цу", "цем", "цы", "цев", "цам", "цами", "ка"];

fn class_of(word: &str) -> Option<&'static str> {
    if word.is_ascii() {
        let single = word.strip_suffix('s').unwrap_or(word);
        return EN_KINDS.iter().find(|(w, _)| *w == word || *w == single).map(|k| k.1);
    }
    RU_KINDS.iter().find(|(stem, _)| word.strip_prefix(stem).is_some_and(|end| RU_ENDINGS.contains(&end))).map(|k| k.1)
}

/// The world's own kinds: `(id, label)`, lower case
fn custom_kinds(db: &Connection, wid: i64) -> Vec<(String, String)> {
    let raw: String = db.query_row("SELECT COALESCE(custom_kinds_json,'[]') FROM worlds WHERE id=?1", params![wid], |r| r.get(0)).unwrap_or_default();
    serde_json::from_str::<Vec<serde_json::Value>>(&raw).unwrap_or_default().iter().filter_map(|k| {
        let get = |f: &str| k.get(f).and_then(serde_json::Value::as_str).unwrap_or("").trim().to_lowercase();
        (!get("id").is_empty()).then(|| (get("id"), get("label")))
    }).collect()
}

/// The world's kind for a class of word; quests and deities only where the world has such a kind of its own
fn kind_of_class(db: &Connection, wid: i64, class: &str, custom: &[(String, String)]) -> Option<String> {
    if let Some(k) = super::normalize_entity_kind(db, wid, class) {
        return Some(k);
    }
    let names: &[&str] = match class { "quest" => &["quest", "квест"], "deity" => &["deity", "deities", "god", "бог", "божеств"], _ => return None };
    custom.iter().find(|(id, label)| names.iter().any(|n| words_in(id).iter().chain(words_in(label).iter()).any(|w| w.starts_with(n)))).map(|k| k.0.clone())
}

fn words_in(s: &str) -> Vec<String> {
    s.to_lowercase().replace('ё', "е").split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The kind a request is about, from whole words (English and Russian). Words for kinds that stand side by side make one group, and the first group
/// decides: in English its last noun is the head ("a guild merchant" is a merchant), in Russian its first ("гильдия торговцев" is a guild).
/// A kind of the world's own is matched by its id or label.
pub(crate) fn kind_hint_of(db: &Connection, wid: i64, text: &str) -> Option<String> {
    let low = text.to_lowercase().replace('ё', "е").replace("'s ", " ").replace("’s ", " ");
    let custom = custom_kinds(db, wid);
    let mut run: Vec<(&str, String)> = Vec::new();
    // words, with punctuation ending a group
    'text: for phrase in low.split(|c: char| !c.is_alphanumeric() && !c.is_whitespace() && c != '_' && c != '-') {
        for word in phrase.split(|c: char| c.is_whitespace() || c == '-').filter(|w| !w.is_empty()) {
            let own = custom.iter().find(|(id, label)| word == id || word == label || word.strip_suffix('s') == Some(label.as_str()));
            match own.map(|k| ("", k.0.clone())).or_else(|| class_of(word).map(|c| (c, String::new()))) {
                Some(found) => run.push(found),
                None if !run.is_empty() => break 'text,
                None => {}
            }
        }
        if !run.is_empty() {
            break;
        }
    }
    let russian = low.chars().any(|c| ('а'..='я').contains(&c));
    if let Some((class, id)) = if russian { run.first() } else { run.last() } {
        // a quest or a god in a world without such a kind preselects nothing, rather than something else
        return if id.is_empty() { kind_of_class(db, wid, class, &custom) } else { Some(id.clone()) };
    }
    // a kind the world's entities use, named in the request
    let mut st = db.prepare("SELECT DISTINCT kind FROM entities WHERE world_id=?1").ok()?;
    let kinds: Vec<String> = st.query_map(params![wid], |r| r.get::<_, String>(0)).ok()?.flatten().collect();
    let said = format!(" {} ", words_in(&low).join(" "));
    kinds.into_iter().find(|k| k.chars().count() >= 3 && said.contains(&format!(" {} ", words_in(k).join(" "))))
}

/// Does this message ask for something NEW to be made for the world (a creation turn)? A creation verb together with a kind of thing or "new" (English and
/// Russian). A false positive only adds the brief's tokens; a false negative leaves the ✨ Create toggle.
pub(crate) fn is_creation_request(text: &str) -> bool {
    let low = text.to_lowercase();
    let words: Vec<String> = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    let verb = words.iter().any(|w| matches!(w.as_str(), "create" | "make" | "draft" | "design" | "invent" | "generate" | "add" | "build" | "need" | "создай" | "создать" | "сделай" | "придумай" | "сгенерируй" | "нужен" | "нужна" | "нужно" | "добавь" | "опиши"));
    if !verb { return false; }
    let thing = ["npc", "нпс", "character", "персонаж", "location", "tavern", "town", "village", "city", "faction", "guild", "creature", "monster", "item", "weapon", "artifact", "entity", "villain", "shop", "merchant", "smith", "innkeeper",
        "торгов", "кузнец", "таверн", "город", "деревн", "фракц", "гильди", "монстр", "существ", "предмет", "артефакт", "оружи", "локаци", "сущност", "злодея", "злодей", "лавк", "трактирщик", "стражник", "купец"];
    let new = words.iter().any(|w| matches!(w.as_str(), "new" | "нов" | "новый" | "новая" | "новое" | "нового" | "новую" | "нового"));
    new || thing.iter().any(|t| low.contains(t))
}

/// Is what the message asks for something other than an entry: a prompt for an image (or music, video) model, or a picture, a PDF, a script, a chart? Such a
/// request never becomes an entity draft, though it may say "make" and "city" ("give me an image prompt of Karlund, but make it a city in the sky").
pub(crate) fn wants_other_product(text: &str) -> bool {
    wants_a_prompt(text) || wants_media(text)
}

/// A prompt is asked for: then the answer is that prompt, neither a draft nor entity text
pub(crate) fn wants_a_prompt(text: &str) -> bool {
    let words = super::paste::words(text);
    // "from this prompt …" is what to work from, not what to make
    words.iter().enumerate().any(|(i, w)| {
        (matches!(w.as_str(), "prompt" | "prompts") || w.starts_with("промпт") || w.starts_with("промт"))
            && !(i > 0 && matches!(words[i - 1].as_str(), "this" | "that" | "following" | "my" | "этому" | "этим" | "моему" | "этот"))
    })
}

/// A picture, a song, a file or a chart is asked for. Entity text may be asked for in the same message; a new entry is not.
fn wants_media(text: &str) -> bool {
    let words = super::paste::words(text);
    const VERBS: [&str; 16] = ["make", "give", "generate", "create", "write", "need", "want", "draw", "paint", "сделай", "дай", "создай", "сгенерируй", "напиши", "нарисуй", "нужна"];
    const EN: [&str; 14] = ["picture", "image", "illustration", "portrait", "drawing", "artwork", "video", "music", "song", "soundtrack", "pdf", "handout", "chart", "diagram"];
    const RU: [&str; 10] = ["картинк", "изображени", "иллюстраци", "портрет", "рисунок", "видео", "музык", "песн", "пдф", "диаграмм"];
    words.iter().enumerate().any(|(i, w)| {
        let asked = words[i.saturating_sub(3)..i].iter().any(|v| VERBS.contains(&v.as_str()));
        // in English "a portrait painter" is a person: the noun must end the phrase or go on with "of", "for", …
        let english = EN.contains(&w.strip_suffix('s').unwrap_or(w)) && words.get(i + 1).is_none_or(|n| matches!(n.as_str(), "of" | "for" | "showing" | "depicting" | "from" | "with" | "about" | "please"));
        asked && (english || RU.iter().any(|r| w.starts_with(r)))
    })
}

/// (SM-12) The tie-break when a message asks both for something to be made and for entity text: "new / create / make" means a draft.
pub(crate) fn asks_for_something_new(text: &str) -> bool {
    super::paste::words(text).iter().any(|w| matches!(w.as_str(), "new" | "create" | "make" | "новый" | "новая" | "новое" | "новые" | "новую" | "нового" | "новой" | "новому" | "новых" | "новым" | "новыми") || w.starts_with("созда") || w.starts_with("сдела"))
}

/// The token budget of the brief for a model window (`window` 0 = not known).
pub(crate) fn budget_for(window: i64) -> i64 {
    let base = if window >= WIDE_WINDOW { BRIEF_TOKENS_WIDE } else { BRIEF_TOKENS };
    if window > 0 { base.min(window * WINDOW_SHARE_PERCENT / 100).max(300) } else { base }
}

fn without_gm_only(body: &str) -> String {
    let (mut out, hidden) = super::entity_steps::hide_parts(body);
    for i in 0..hidden.len() {
        out = out.replace(&format!("<<HIDDEN-{}>>", i + 1), "");
    }
    out
}

fn words_of(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3).map(str::to_string).collect()
}

/// The labels of the template the brief lists for this kind (SM-03: the made entry's `fields` may only use these)
pub(crate) fn field_labels(db: &Connection, wid: i64, kind: &str) -> Vec<String> {
    template_fields(db, wid, kind).into_iter().map(|f| f.label).collect()
}

fn template_fields(db: &Connection, wid: i64, kind: &str) -> Vec<crate::entity_fields::Field> {
    let blob: Option<String> = db.query_row("SELECT COALESCE(fields_json,'[]') FROM entity_templates WHERE kind=?1 AND (world_id IS NULL OR world_id=?2) ORDER BY (world_id IS NULL), id LIMIT 1", params![kind, wid], |r| r.get(0)).ok();
    crate::entity_fields::parse_fields(&blob.unwrap_or_default()).into_iter().take(24).collect()
}

fn template_lines(db: &Connection, wid: i64, kind: &str) -> Vec<String> {
    template_fields(db, wid, kind).iter().map(|f| {
        let opts = if f.options.is_empty() { String::new() } else { format!(" ({})", f.options.iter().take(6).cloned().collect::<Vec<_>>().join(" / ")) };
        format!("{} [{}]{opts}", f.label, f.ftype)
    }).collect()
}

/// The tags the world's entries carry, the most used first
fn tags_in_use(db: &Connection, wid: i64, most: usize) -> Vec<String> {
    let not_summary = crate::campaign_summary::NOT_SUMMARY_SQL;
    let mut tag_count: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    if let Ok(mut st) = db.prepare(&format!("SELECT COALESCE(tags,'') FROM entities WHERE world_id=?1 AND COALESCE(tags,'')<>'' AND {not_summary}")) {
        for t in st.query_map(params![wid], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            for one in t.split([',', ';']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                *tag_count.entry(one).or_default() += 1;
            }
        }
    }
    let mut tags: Vec<(String, usize)> = tag_count.into_iter().collect();
    tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    tags.into_iter().take(most).map(|t| t.0).collect()
}

/// (Pass 4) What "Write as entity text" is told about this world: the kind's template fields by name and the tags in use ("" when there is neither)
pub(crate) fn entity_text_facts(db: &Connection, wid: i64, kind: &str) -> String {
    let kind = kind.trim().to_lowercase();
    let kind = super::normalize_entity_kind(db, wid, &kind).unwrap_or(kind);
    let mut out = String::new();
    let fields = if kind.is_empty() { vec![] } else { template_lines(db, wid, &kind) };
    if !fields.is_empty() {
        out.push_str(&format!("\nTEMPLATE FIELDS OF {} (a block for one uses exactly this name): {}", kind.to_uppercase(), fields.join("; ")));
    }
    let tags = tags_in_use(db, wid, MAX_TAGS);
    if !tags.is_empty() {
        out.push_str(&format!("\nTAGS IN USE (prefer these when you name tags): {}", tags.join(", ")));
    }
    if out.is_empty() { out } else { format!("\n{out}") }
}

/// The brief for a new entity. `kind_hint` may be empty; `query` ranks the same-kind names (names sharing a word with it come first). At most `budget_tokens`.
pub(crate) fn brief(db: &Connection, wid: i64, pid: i64, kind_hint: &str, query: &str, budget_tokens: i64) -> String {
    brief_of(db, wid, pid, kind_hint, query, budget_tokens, &FULL_BRIEF)
}

/// (LM-17) The brief sized for the model: `wide` (see `light::wide`) gets 5,000 tokens and 150 names, others the window's usual budget divided by `part`
pub(crate) fn brief_sized(db: &Connection, wid: i64, pid: i64, kind_hint: &str, query: &str, wide: bool, window: i64, part: i64) -> String {
    let (budget, limit) = if wide { (BRIEF_TOKENS_LARGE, &LARGE_BRIEF) } else { (budget_for(window), &FULL_BRIEF) };
    brief_of(db, wid, pid, kind_hint, query, budget / part.max(1), limit)
}

/// (SM-15) The brief of a small or compact model: the chosen kind only, fewer names and lists, a shorter example
pub(crate) fn brief_short(db: &Connection, wid: i64, pid: i64, kind_hint: &str, query: &str, budget_tokens: i64) -> String {
    brief_of(db, wid, pid, kind_hint, query, budget_tokens.min(SHORT_BRIEF_TOKENS), &SHORT_BRIEF)
}

struct Limits {
    names: usize,
    folders: usize,
    tags: usize,
    example_chars: usize,
    headings: usize,
    /// only the chosen kind is listed (without one, the kinds without their subtypes)
    chosen_kind_only: bool,
}

const SHORT_BRIEF_TOKENS: i64 = 250;
const FULL_BRIEF: Limits = Limits { names: MAX_NAMES, folders: MAX_FOLDERS, tags: MAX_TAGS, example_chars: EXAMPLE_CHARS, headings: MAX_HEADINGS, chosen_kind_only: false };
const LARGE_BRIEF: Limits = Limits { names: MAX_NAMES_LARGE, ..FULL_BRIEF };
const SHORT_BRIEF: Limits = Limits { names: 15, folders: 6, tags: 8, example_chars: 300, headings: 6, chosen_kind_only: true };

fn brief_of(db: &Connection, wid: i64, pid: i64, kind_hint: &str, query: &str, budget_tokens: i64, limit: &Limits) -> String {
    let _ = pid;
    let not_summary = crate::campaign_summary::NOT_SUMMARY_SQL;
    // KINDS and their subtypes
    let mut kinds: Vec<String> = Vec::new();
    if let Some(world) = db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok() {
        if let Some((k, _, _)) = nd_render::app::effective_kind_tables(Some(&world)) {
            kinds = k.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        }
    }
    if kinds.is_empty() {
        kinds = nd_render::app::data()["entity_kinds"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    }
    let chosen = kind_hint.trim().to_lowercase();
    if limit.chosen_kind_only && !chosen.is_empty() {
        kinds = vec![chosen.clone()];
    }
    let kinds_line = kinds.iter().map(|k| {
        if limit.chosen_kind_only && chosen.is_empty() {
            return k.clone();
        }
        let subs: Vec<String> = nd_render::app::data()["subtypes"][k.as_str()].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).take(8).collect()).unwrap_or_default();
        if subs.is_empty() { k.clone() } else { format!("{k} ({})", subs.join(", ")) }
    }).collect::<Vec<_>>().join("; ");
    // FOLDERS and TAGS in use (most used first)
    let mut folders: Vec<String> = Vec::new();
    if let Ok(mut st) = db.prepare(&format!("SELECT folder, COUNT(*) c FROM entities WHERE world_id=?1 AND COALESCE(folder,'')<>'' AND {not_summary} GROUP BY folder ORDER BY c DESC, folder LIMIT ?2")) {
        folders = st.query_map(params![wid, limit.folders as i64], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect()).unwrap_or_default();
    }
    let tags = tags_in_use(db, wid, limit.tags);
    // NAMES OF THIS KIND, the most relevant first
    let kind = kind_hint.trim().to_lowercase();
    let q = words_of(query);
    let mut names: Vec<(i64, String)> = Vec::new();
    let mut example = String::new();
    if !kind.is_empty() {
        if let Ok(mut st) = db.prepare(&format!("SELECT name, COALESCE(summary,''), COALESCE(body,'') FROM entities WHERE world_id=?1 AND kind=?2 AND {not_summary} ORDER BY id")) {
            let rows: Vec<(String, String, String)> = st.query_map(params![wid, kind], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()).unwrap_or_default();
            for (name, summary, _) in &rows {
                let hay = format!("{name} {summary}").to_lowercase();
                names.push((q.iter().filter(|w| hay.contains(w.as_str())).count() as i64, name.clone()));
            }
            // one example of that kind: the fullest body that is not enormous, without GM-only text
            example = rows.iter().map(|r| without_gm_only(&r.2)).filter(|b| b.trim().chars().count() >= 80).max_by_key(|b| b.trim().chars().count().min(limit.example_chars * 3)).map(|b| b.trim().chars().take(limit.example_chars).collect()).unwrap_or_default();
        }
    }
    names.sort_by(|a, b| b.0.cmp(&a.0));
    let names: Vec<String> = names.into_iter().take(limit.names).map(|n| n.1).collect();
    // headings of the rules
    let rules: String = db.query_row("SELECT COALESCE(rules_md,'') FROM worlds WHERE id=?1", params![wid], |r| r.get(0)).unwrap_or_default();
    let headings: Vec<String> = rules.lines().filter(|l| l.starts_with('#')).map(|l| l.trim_start_matches('#').trim().to_string()).filter(|l| !l.is_empty()).take(limit.headings).collect();
    let fields = if kind.is_empty() { vec![] } else { template_lines(db, wid, &kind) };

    // assemble from the most important section to the least, and stop when the budget is used
    let mut sections: Vec<(String, String)> = vec![("KINDS (use exactly one of these as \"kind\")".into(), kinds_line)];
    if !fields.is_empty() { sections.push((format!("TEMPLATE FIELDS OF {} (fill the ones that fit, in \"fields\")", kind.to_uppercase()), fields.join("\n"))); }
    if !names.is_empty() { sections.push((format!("NAMES ALREADY USED BY {} (do not reuse)", kind.to_uppercase()), names.join("; "))); }
    if !folders.is_empty() { sections.push(("FOLDERS IN USE".into(), folders.join("; "))); }
    if !tags.is_empty() { sections.push(("TAGS IN USE (prefer these)".into(), tags.join(", "))); }
    if !example.is_empty() { sections.push((format!("EXAMPLE BODY OF A {} IN THIS WORLD (match its voice and length)", kind.to_uppercase()), example)); }
    if !headings.is_empty() { sections.push(("HEADINGS OF THE WORLD'S RULES".into(), headings.join("; "))); }
    let mut out = String::from("CREATION BRIEF (facts about this world, only for making something new):");
    for (title, body) in sections {
        let add = format!("\n{title}:\n{body}");
        if crate::long_io::est(&out) + crate::long_io::est(&add) <= budget_tokens {
            out.push_str(&add);
        } else if title.starts_with("NAMES") || title.starts_with("TAGS") || title.starts_with("FOLDERS") || title.starts_with("EXAMPLE") {
            // a long list is cut to what fits rather than dropped
            let room = (budget_tokens - crate::long_io::est(&out) - crate::long_io::est(&title) - 4).max(0);
            if room > 20 {
                let mut cut = String::new();
                for piece in body.split_inclusive(['\n', ';', ',']) {
                    if crate::long_io::est(&cut) + crate::long_io::est(piece) > room { break; }
                    cut.push_str(piece);
                }
                if !cut.trim().is_empty() { out.push_str(&format!("\n{title}:\n{}", cut.trim_end())); }
            }
        }
    }
    out
}

/// What to ask about, per kind (WB-37): appended to the creation ask text, at most about 120 tokens. Empty for a kind with no hints.
pub(crate) fn question_hints(kind: &str, ru: bool) -> String {
    let (en, ruu) = match kind.trim().to_lowercase().as_str() {
        "character" => ("for a character ask about: role in the story, allegiance, a secret or weakness", "для персонажа спрашивай: роль в истории, чью сторону держит, тайну или слабость"),
        "location" => ("for a location ask about: scale and mood, who controls it, what danger or secret it hides", "для места спрашивай: масштаб и настроение, кто им правит, какая опасность или тайна в нём"),
        "organization" => ("for a faction ask about: goal, methods, leader and who opposes it", "для фракции спрашивай: цель, методы, лидер и кто ей противостоит"),
        "item" => ("for an item ask about: what it does, its cost or curse, who wants it", "для предмета спрашивай: что он делает, цена или проклятие, кто за ним охотится"),
        "creature" => ("for a creature ask about: threat level, habitat, how the party can learn of it", "для существа спрашивай: уровень угрозы, место обитания, как партия о нём узнает"),
        "quest" => ("for a quest ask about: the hook, the reward, the complication", "для квеста спрашивай: зацепку, награду, осложнение"),
        _ => return String::new(),
    };
    format!("\n{}.", if ru { ruu } else { en })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE worlds (id INTEGER PRIMARY KEY, name TEXT, rules_md TEXT, custom_kinds_json TEXT);
            CREATE TABLE entities (id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER, name TEXT, kind TEXT, subtype TEXT, summary TEXT, body TEXT, tags TEXT, folder TEXT, aliases TEXT, visible_to_players INTEGER DEFAULT 1);
            CREATE TABLE entity_templates (id INTEGER PRIMARY KEY, world_id INTEGER, kind TEXT, slug TEXT, fields_json TEXT);
            INSERT INTO worlds (id, name, rules_md) VALUES (1, 'W', '# Combat\n## Magic\n');").unwrap();
        db
    }

    fn add(db: &Connection, name: &str, kind: &str, summary: &str, body: &str, tags: &str, folder: &str) {
        db.execute("INSERT INTO entities (world_id, name, kind, summary, body, tags, folder) VALUES (1,?1,?2,?3,?4,?5,?6)", params![name, kind, summary, body, tags, folder]).unwrap();
    }

    #[test]
    fn the_brief_fits_its_budget() {
        let db = world();
        for i in 0..200 {
            add(&db, &format!("Person number {i} of the long road"), "character", "A traveller who knows the harbour and the long road home", &"Body text about the traveller. ".repeat(60), &format!("road, tag{i}"), &format!("People/Group {i}"));
        }
        for budget in [300, BRIEF_TOKENS, BRIEF_TOKENS_WIDE] {
            let b = brief(&db, 1, 1, "character", "a harbour traveller", budget);
            assert!(crate::long_io::est(&b) <= budget, "{} > {budget}", crate::long_io::est(&b));
            assert!(b.contains("KINDS"));
        }
        let b = brief(&db, 1, 1, "character", "a harbour traveller", BRIEF_TOKENS);
        assert!(b.contains("NAMES ALREADY USED") && b.contains("EXAMPLE BODY") && b.contains("HEADINGS OF THE WORLD'S RULES"), "{b}");
        // never more than 5 % of a small window
        assert_eq!(budget_for(8_000), 400);
        assert_eq!(budget_for(0), BRIEF_TOKENS);
        assert_eq!(budget_for(64_000), BRIEF_TOKENS_WIDE);
        assert_eq!(budget_for(20_000), 1_000);
        // (LM-17) a wide Large model gets 5,000 tokens and 150 names
        assert_eq!((BRIEF_TOKENS_LARGE, LARGE_BRIEF.names, FULL_BRIEF.names), (5_000, 150, 40));
    }

    #[test]
    fn kind_hint_reads_russian() {
        let db = world();
        assert_eq!(kind_hint_of(&db, 1, "создай нового торговца для порта").as_deref(), Some("character"));
        assert_eq!(kind_hint_of(&db, 1, "придумай таверну у моста").as_deref(), Some("location"));
        assert_eq!(kind_hint_of(&db, 1, "нужен монстр для подземелья").as_deref(), Some("creature"));
        assert_eq!(kind_hint_of(&db, 1, "make an NPC smith").as_deref(), Some("character"));
        assert_eq!(kind_hint_of(&db, 1, "расскажи про погоду"), None);
    }

    #[test]
    fn kind_is_read_from_whole_words_and_the_head_noun_wins() {
        let db = world();
        db.execute("UPDATE worlds SET custom_kinds_json=?1 WHERE id=1", [r#"[{"id":"custom_quest","label":"Quest"},{"id":"custom_deity","label":"Deity"}]"#]).unwrap();
        let table: &[(&str, Option<&str>)] = &[
            ("replace the old description", None),
            ("make it itemized", None),
            ("a new place by the river", Some("location")),
            ("create a merchant guild", Some("organization")),
            ("a guild merchant", Some("character")),
            ("a city guard", Some("character")),
            ("a guild of thieves", Some("organization")),
            ("the smith at the town gate", Some("character")),
            ("the tavern keeper", Some("character")),
            ("create a god of the sea", Some("custom_deity")),
            ("make a new quest for the smith", Some("custom_quest")),
            ("torgue", None),
            ("торговая гильдия", Some("organization")),
            ("гильдия торговцев", Some("organization")),
            ("новый торговец", Some("character")),
            ("старый городской стражник", Some("character")),
            ("жрец тёмного культа", Some("character")),
            ("кузнец в городе", Some("character")),
            ("придумай оружие", Some("item")),
            ("богиня моря", Some("custom_deity")),
            ("квест для партии", Some("custom_quest")),
            ("замените описание", None),
        ];
        let wrong: Vec<String> = table.iter().filter(|(t, k)| kind_hint_of(&db, 1, t).as_deref() != *k).map(|(t, k)| format!("{t}: {:?} not {k:?}", kind_hint_of(&db, 1, t))).collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
        // a world without quests or deities preselects nothing rather than something else
        db.execute("UPDATE worlds SET custom_kinds_json='[]' WHERE id=1", []).unwrap();
        assert_eq!(kind_hint_of(&db, 1, "make a new quest for the smith"), None);
    }

    #[test]
    fn campaign_summary_is_not_an_example() {
        let db = world();
        add(&db, "Campaign Summary", "character", "", &"AI SUMMARY TEXT. ".repeat(40), "campaign-summary", "");
        add(&db, "Real one", "character", "x", &"A real body that the GM wrote by hand. ".repeat(10), "", "");
        let b = brief(&db, 1, 1, "character", "", BRIEF_TOKENS);
        assert!(!b.contains("AI SUMMARY TEXT") && !b.contains("Campaign Summary"), "{b}");
        assert!(b.contains("A real body"), "{b}");
    }

    #[test]
    fn gm_only_text_is_never_the_example() {
        let db = world();
        add(&db, "Secretive", "character", "", &format!("{} [gmonly]SECRET PLOT[/gmonly] {}", "Public part. ".repeat(10), "More public. ".repeat(10)), "", "");
        let b = brief(&db, 1, 1, "character", "", BRIEF_TOKENS);
        assert!(!b.contains("SECRET PLOT"), "{b}");
    }

    #[test]
    fn a_custom_kind_is_listed() {
        let db = world();
        db.execute("UPDATE worlds SET custom_kinds_json=?1 WHERE id=1", [r#"[{"id":"custom_weather","label":"Weather"}]"#]).unwrap();
        add(&db, "Gale", "custom_weather", "A storm", "Wind. ", "", "");
        let b = brief(&db, 1, 1, "custom_weather", "", BRIEF_TOKENS);
        assert!(b.contains("custom_weather") && b.contains("Gale"), "{b}");
        // a custom kind named in the request is found
        assert_eq!(kind_hint_of(&db, 1, "invent a new custom_weather for the coast").as_deref(), Some("custom_weather"));
    }

    #[test]
    fn creation_requests_are_read_in_both_languages() {
        for t in ["Create a dwarven smith for Ironhold", "создай нового торговца", "придумай таверну у моста", "Нужна новая фракция", "make a new villain", "invent a creature for the marsh"] {
            assert!(is_creation_request(t), "{t}");
        }
        for t in ["Who rules the north gate?", "кто правит северными воротами", "make it shorter", "add up the gold"] {
            assert!(!is_creation_request(t), "{t}");
        }
    }

    #[test]
    fn each_kind_has_hints() {
        for k in ["character", "location", "organization", "item", "creature", "quest"] {
            for ru in [false, true] {
                let h = question_hints(k, ru);
                assert!(!h.is_empty() && crate::long_io::est(&h) <= 120, "{k} {ru}");
            }
        }
        assert!(question_hints("weather", false).is_empty());
        assert!(question_hints("character", true).contains("роль"));
    }
}

#[cfg(test)]
mod other_product_tests {
    use super::wants_other_product;

    #[test]
    fn a_prompt_or_a_picture_is_not_an_entry() {
        for t in ["give me krea 2 prompt of Karlund, but make it a city that grows by levels into sky", "Write an image prompt for the tavern", "дай промпт для картинки города Карлунд",
            "нужен промт: город растёт вверх", "Make a picture of the new city", "create an illustration for the guild", "нарисуй мне — сделай картинку таверны", "generate a PDF of the village",
            "make me a song about the smith"] {
            assert!(wants_other_product(t), "{t}");
        }
        for t in ["Create a new NPC who works at the north gate.", "Make a new location with a picture gallery in it", "create a portrait painter NPC", "Придумай новый город, растущий в небо",
            "make a new city that grows by levels into the sky", "from this prompt, create a new faction", "Write the description of the Arena", "Make her motto promptly known"] {
            assert!(!wants_other_product(t), "{t}");
        }
    }
}
