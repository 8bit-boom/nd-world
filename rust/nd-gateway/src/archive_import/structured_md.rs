//! Markdown and Obsidian notes read without a model (docs/IMPORT_PLAN.md IM-11): one note becomes one proposal. The name, kind, aliases, tags, summary and
//! links come from the frontmatter and the text; keys nobody asked for become custom fields; `![[picture.png]]` and `![](pic.png)` become media refs to the
//! archive's own files. Nothing here guesses with a model, and nothing here decides who may see the entry (a file's own `visibility:` is ignored).

use crate::doc_import::proposal::{LinkRef, MediaRef, Proposal, Source};
use crate::knowledge::{extract_wikilinks, parse_frontmatter, Fm};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// How many characters of the first paragraph become the summary.
pub const SUMMARY_CHARS: usize = 300;
/// The summary an nd-world export wrote is the entity's own: it keeps the length the entity may have.
pub const ND_SUMMARY_CHARS: usize = 500;
/// The heading an nd-world note puts its notes under (see `archive_export::vault`), and what separates two notes.
pub const NOTES_HEADING: &str = "## Notes";
pub const NOTE_SEPARATOR: &str = "\n\n---\n\n";

/// The body of an nd-world note without its notes, and the notes: the last `## Notes` heading on a line of its own starts them.
pub fn split_notes(body: &str) -> (String, Vec<String>) {
    let marker = format!("\n{NOTES_HEADING}\n");
    let padded = format!("\n{}", body.trim_end());
    let Some(i) = padded.rfind(&marker) else { return (body.trim().to_string(), vec![]) };
    let tail = &padded[i + marker.len()..];
    let notes: Vec<String> = tail.split(NOTE_SEPARATOR).map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect();
    if notes.is_empty() {
        return (body.trim().to_string(), vec![]);
    }
    (padded[1..i.max(1)].trim().to_string(), notes)
}

/// What the reader needs to know about the world and the archive.
pub struct Ctx<'a> {
    /// (kind id, label) of the world's kinds that may be used
    pub kinds: &'a [(String, String)],
    pub default_kind: &'a str,
    /// the archive's pictures and clips: (item idx, path)
    pub media: &'a [(i64, String)],
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

pub fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Folder words (lower case, Russian too) that say what kind the notes inside are.
const FOLDER_KINDS: &[(&[&str], &str)] = &[
    (&["npc", "character", "characters", "персонаж", "персонажи", "нпс", "люди"], "character"),
    (&["location", "locations", "places", "места", "локации", "локация", "место"], "location"),
    (&["faction", "factions", "organization", "organizations", "organisations", "фракции", "организации", "фракция"], "organization"),
    (&["bestiary", "monster", "monsters", "creature", "creatures", "бестиарий", "монстры", "существа"], "creature"),
    (&["item", "items", "loot", "предметы", "предмет", "снаряжение"], "item"),
    (&["event", "events", "события", "событие"], "event"),
    (&["race", "races", "расы"], "race"),
    (&["profession", "professions", "class", "classes", "профессии"], "profession"),
    (&["feat", "feats", "черты", "умения"], "feat"),
];

/// Words in a frontmatter `type:` / `kind:` that name a kind (English and Russian), besides the world's own ids and labels.
const KIND_WORDS: &[(&str, &str)] = &[
    ("npc", "character"), ("pc", "character"), ("person", "character"), ("персонаж", "character"), ("нпс", "character"),
    ("place", "location"), ("город", "location"), ("локация", "location"), ("место", "location"),
    ("faction", "organization"), ("guild", "organization"), ("фракция", "organization"), ("организация", "organization"),
    ("monster", "creature"), ("beast", "creature"), ("существо", "creature"), ("монстр", "creature"),
    ("предмет", "item"), ("artifact", "item"), ("артефакт", "item"),
    ("событие", "event"), ("заметка", "note"), ("quest", "note"), ("квест", "note"), ("lore", "note"), ("session", "note"),
    ("раса", "race"), ("профессия", "profession"), ("черта", "feat"),
];

fn kind_known(kinds: &[(String, String)], id: &str) -> bool {
    kinds.iter().any(|k| k.0 == id)
}

/// A kind from a frontmatter word: the world's kind id or label, or a common word for one.
pub fn kind_from_word(word: &str, kinds: &[(String, String)]) -> Option<String> {
    let w = word.trim().to_lowercase();
    if w.is_empty() {
        return None;
    }
    if let Some(k) = kinds.iter().find(|k| k.0.to_lowercase() == w || k.1.to_lowercase() == w || k.1.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|p| !p.is_empty() && p == w)) {
        return Some(k.0.clone());
    }
    KIND_WORDS.iter().find(|(x, _)| *x == w).map(|(_, id)| id.to_string()).filter(|id| kind_known(kinds, id))
}

/// A kind from the folders a note sits in (the nearest folder first). `mapping` is the GM's confirmed folder → kind pairs, which win.
pub fn kind_from_folder(folder: &str, kinds: &[(String, String)], mapping: &[(String, String)]) -> Option<String> {
    for part in folder.split('/').rev() {
        let low = part.trim().to_lowercase();
        if let Some((_, k)) = mapping.iter().find(|(f, _)| f.to_lowercase() == low) {
            if kind_known(kinds, k) {
                return Some(k.clone());
            }
        }
        for (words, kind) in FOLDER_KINDS {
            if words.iter().any(|w| low == *w || low.contains(w)) && kind_known(kinds, kind) {
                return Some(kind.to_string());
            }
        }
    }
    None
}

fn fm_get<'a>(fm: &'a [(String, Fm)], keys: &[&str]) -> Option<&'a Fm> {
    keys.iter().find_map(|k| fm.iter().find(|(key, _)| key.to_lowercase() == *k).map(|(_, v)| v))
}

fn fm_text(v: &Fm) -> String {
    match v {
        Fm::One(s) => s.trim().to_string(),
        Fm::Many(m) => m.join(", "),
    }
}

fn fm_list(v: &Fm) -> Vec<String> {
    let raw: Vec<String> = match v {
        Fm::Many(m) => m.clone(),
        Fm::One(s) => s.split(',').map(str::to_string).collect(),
    };
    raw.into_iter().map(|x| x.trim().trim_start_matches('#').trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// `%%comment%%` (Obsidian, may span lines) removed; `==highlight==` becomes bold.
pub fn clean_obsidian(text: &str) -> String {
    static C: OnceLock<Regex> = OnceLock::new();
    static H: OnceLock<Regex> = OnceLock::new();
    let t = re(&C, r"(?s)%%.*?%%").replace_all(text, "");
    re(&H, r"==([^=\n][^=\n]*?)==").replace_all(&t, "**$1**").into_owned()
}

/// The `#tags` of a note body, outside code and headings.
pub fn inline_tags(body: &str) -> Vec<String> {
    static T: OnceLock<Regex> = OnceLock::new();
    let r = re(&T, r"(?:^|[\s(])#([\p{L}\p{N}_/-]*\p{L}[\p{L}\p{N}_/-]*)");
    let mut out: Vec<String> = Vec::new();
    let mut fence = false;
    for line in body.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence || t.starts_with("# ") || t.starts_with("## ") || t.starts_with("### ") || t.starts_with("#### ") {
            continue;
        }
        // inline code is not read
        let mut plain = String::new();
        for (i, seg) in line.split('`').enumerate() {
            if i % 2 == 0 {
                plain.push_str(seg);
                plain.push(' ');
            }
        }
        for m in r.captures_iter(&plain) {
            let tag = m[1].to_lowercase();
            if !out.contains(&tag) {
                out.push(tag);
            }
        }
    }
    out
}

/// Resolve a path written in a note (relative to the note, or just a file name) to one of the archive's media files.
/// Obsidian semantics: the path relative to the note, then the path from the archive root, then a file name that is unique in the archive.
pub fn resolve_media(note_path: &str, target: &str, media: &[(i64, String)]) -> Option<i64> {
    let target = target.split(['|', '#']).next().unwrap_or("").trim().replace('\\', "/");
    if target.is_empty() || target.starts_with("http://") || target.starts_with("https://") || target.starts_with("data:") {
        return None;
    }
    let dir = note_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let joined = join_path(dir, &target);
    let low = |s: &str| s.to_lowercase();
    if let Some(m) = media.iter().find(|m| low(&m.1) == low(&joined)) {
        return Some(m.0);
    }
    let rooted = join_path("", &target);
    if let Some(m) = media.iter().find(|m| low(&m.1) == low(&rooted)) {
        return Some(m.0);
    }
    let file = target.rsplit('/').next().unwrap_or("");
    let same: Vec<&(i64, String)> = media.iter().filter(|m| low(m.1.rsplit('/').next().unwrap_or("")) == low(file)).collect();
    if same.len() == 1 {
        return Some(same[0].0);
    }
    None
}

/// `dir` + a relative path, with `.` and `..` folded (never above the archive root).
pub fn join_path(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if rel.starts_with('/') { vec![] } else { dir.split('/').filter(|p| !p.is_empty()).collect() };
    for p in rel.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    parts.join("/")
}

fn link_target(raw: &str) -> String {
    raw.split(['|', '#']).next().unwrap_or("").trim().to_string()
}

/// One note as a proposal. `path` is the note's path in the archive, `item_idx` its item.
pub fn note_to_proposal(path: &str, item_idx: i64, text: &str, ctx: &Ctx, mapping: &[(String, String)]) -> Proposal {
    static EMBED: OnceLock<Regex> = OnceLock::new();
    static MDIMG: OnceLock<Regex> = OnceLock::new();
    static MDLINK: OnceLock<Regex> = OnceLock::new();
    let raw = text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n");
    let (fm, body_raw) = parse_frontmatter(&raw);
    let stem = path.rsplit('/').next().unwrap_or(path).rsplit_once('.').map(|(s, _)| s).unwrap_or(path).to_string();
    let folder = path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
    let name = fm_get(&fm, &["title", "name", "название", "имя"]).map(fm_text).filter(|s| !s.is_empty()).unwrap_or(stem);
    let mut warnings: Vec<String> = Vec::new();

    // kind: the file's own word, then the folder, then the default
    let mut extra_tags: Vec<String> = Vec::new();
    let mut kind = fm_get(&fm, &["kind", "type", "category", "тип", "категория"]).and_then(|v| kind_from_word(&fm_text(v), ctx.kinds));
    if kind.is_none() {
        kind = kind_from_folder(&folder, ctx.kinds, mapping);
    }
    let folder_low = folder.to_lowercase();
    if kind.is_none() && (folder_low.contains("session") || folder_low.contains("сесси")) {
        kind = Some("note".to_string()).filter(|k| kind_known(ctx.kinds, k));
        extra_tags.push("session".into());
    }
    let kind = kind.unwrap_or_else(|| ctx.default_kind.to_string());

    // media: embeds and images, resolved against the archive
    let mut media: Vec<MediaRef> = Vec::new();
    let mut push_media = |idx: i64, how: &str| {
        if !media.iter().any(|m| m.item_idx == idx) {
            media.push(MediaRef { item_idx: idx, how: how.into() });
        }
    };
    if let Some(v) = fm_get(&fm, &["image", "cover", "portrait", "picture", "картинка", "портрет", "изображение"]) {
        let t = fm_text(v);
        let t = t.trim_start_matches("![[").trim_start_matches("[[").trim_end_matches("]]").to_string();
        if let Some(i) = resolve_media(path, &t, ctx.media) {
            push_media(i, "explicit");
        }
    }
    let body_nocomment = clean_obsidian(&body_raw);
    let mut body = body_nocomment.clone();
    for c in re(&EMBED, r"!\[\[([^\]\n]+)\]\]").captures_iter(&body_nocomment) {
        if let Some(i) = resolve_media(path, &c[1], ctx.media) {
            push_media(i, "explicit");
            body = body.replace(&c[0], "");
        }
    }
    for c in re(&MDIMG, r"!\[[^\]\n]*\]\(([^)\n]+)\)").captures_iter(&body_nocomment) {
        let target = c[1].trim().trim_matches('<').trim_matches('>').split(" \"").next().unwrap_or("").replace("%20", " ");
        if let Some(i) = resolve_media(path, &target, ctx.media) {
            push_media(i, "explicit");
            body = body.replace(&c[0], "");
        }
    }

    // an nd-world note (it has an `nd_id`): its last `## Notes` section holds the entity's notes, not more body text
    let is_nd = fm_get(&fm, &["nd_id"]).is_some_and(|v| !fm_text(v).is_empty());
    let mut notes: Vec<String> = Vec::new();
    if is_nd {
        let (head, found) = split_notes(&body);
        body = head;
        notes = found;
    }

    // links: frontmatter values that are links (label = the key), then links in the text
    let mut links: Vec<LinkRef> = Vec::new();
    let mut link_keys: Vec<String> = Vec::new();
    let mut add_link = |target: String, label: &str, links: &mut Vec<LinkRef>| {
        if !target.is_empty() && !links.iter().any(|l| l.target.eq_ignore_ascii_case(&target) && l.label == label) {
            links.push(LinkRef { target, label: label.into() });
        }
    };
    for (k, v) in &fm {
        let joined = match v {
            Fm::One(s) => s.clone(),
            Fm::Many(m) => m.join("\n"),
        };
        let found = extract_wikilinks(&joined);
        if !found.is_empty() {
            link_keys.push(k.to_lowercase());
            for t in found {
                add_link(link_target(&t), &k.to_lowercase(), &mut links);
            }
        }
    }
    let body_links_src = re(&EMBED, r"!\[\[([^\]\n]+)\]\]").replace_all(&body, "").into_owned();
    // in an nd-world note a link in the text to what a frontmatter relation names is the same relation, not a second one that "mentions" it
    let in_front = |links: &[LinkRef], t: &str| is_nd && links.iter().any(|l| !l.label.is_empty() && l.target.eq_ignore_ascii_case(t));
    for t in extract_wikilinks(&body_links_src) {
        let t = link_target(&t);
        if !in_front(&links, &t) {
            add_link(t, "", &mut links);
        }
    }
    for c in re(&MDLINK, r"\[[^\]\n]*\]\(([^)\n]+\.md)(?:#[^)\n]*)?\)").captures_iter(&body_links_src) {
        let t = c[1].trim().replace("%20", " ");
        if t.starts_with("http://") || t.starts_with("https://") {
            continue;
        }
        let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        add_link(format!("path:{}", join_path(dir, &t)), "", &mut links);
    }

    // tags, aliases, summary
    let mut tags: Vec<String> = fm_get(&fm, &["tags", "tag", "теги"]).map(fm_list).unwrap_or_default().into_iter().map(|t| t.to_lowercase()).collect();
    for t in inline_tags(&body).into_iter().chain(extra_tags) {
        if !tags.contains(&t) {
            tags.push(t);
        }
    }
    tags.truncate(12);
    let aliases: Vec<String> = fm_get(&fm, &["aliases", "alias", "псевдонимы", "алиасы"]).map(fm_list).unwrap_or_default().into_iter().take(8).collect();
    let body_clean = body.trim().to_string();
    let first_para = body_clean
        .split("\n\n")
        .map(str::trim)
        .find(|p| !p.is_empty() && !p.starts_with('#') && !p.starts_with('>') && !p.starts_with('|') && !p.starts_with("```") && !p.starts_with("---"))
        .unwrap_or("")
        .replace('\n', " ");
    let summary = fm_get(&fm, &["summary", "description", "описание", "кратко"]).map(fm_text).filter(|s| !s.is_empty()).unwrap_or(first_para);
    let summary: String = summary.chars().take(if is_nd { ND_SUMMARY_CHARS } else { SUMMARY_CHARS }).collect();

    // everything else in the frontmatter is a custom field (links stay links; keys that decide visibility are read and ignored)
    const USED: &[&str] = &[
        "title", "name", "название", "имя", "kind", "type", "category", "тип", "категория", "aliases", "alias", "псевдонимы", "алиасы", "tags", "tag", "теги",
        "summary", "description", "описание", "кратко", "image", "cover", "portrait", "picture", "картинка", "портрет", "изображение", "nd_id", "nd_world", "folder", "subtype",
        "visibility", "visible_to_players", "public", "published", "created", "updated", "cssclasses", "cssclass", "template_slug", "fields",
    ];
    let mut fields = serde_json::Map::new();
    for (k, v) in &fm {
        let low = k.to_lowercase();
        if USED.contains(&low.as_str()) || link_keys.contains(&low) {
            continue;
        }
        let t = fm_text(v);
        if !t.is_empty() {
            fields.insert(k.clone(), json!(t));
        }
    }
    let subtype = fm_get(&fm, &["subtype"]).map(fm_text).unwrap_or_default();
    let external_id = fm_get(&fm, &["nd_id"]).map(fm_text).unwrap_or_default();
    // a folder written in the frontmatter (an nd-world export) is the entry's own; otherwise the folder the note sits in
    let own_folder = fm_get(&fm, &["folder"]).map(fm_text).filter(|f| !f.is_empty()).unwrap_or(folder);
    if body_clean.is_empty() && summary.is_empty() {
        warnings.push("The note is empty".into());
    }
    Proposal {
        name,
        kind,
        subtype,
        aliases,
        summary,
        body: body_clean,
        tags,
        warnings,
        confidence: "high".into(),
        folder: own_folder,
        source: Some(Source { item_idx, path: path.to_string(), line: 0 }),
        external_id,
        fields,
        media,
        links,
        notes,
        template: fm_get(&fm, &["template_slug"]).map(fm_text).unwrap_or_default(),
        content_sha256: sha_hex(raw.as_bytes()),
        ..Default::default()
    }
}

/// Used by tests and the reader: the value of one frontmatter key.
#[allow(dead_code)]
pub fn frontmatter_value(text: &str, key: &str) -> Option<Value> {
    let (fm, _) = parse_frontmatter(text);
    fm_get(&fm, &[key]).map(|v| json!(fm_text(v)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds() -> Vec<(String, String)> {
        [("character", "Characters / NPCs"), ("location", "Locations"), ("organization", "Organizations"), ("creature", "Creatures"), ("item", "Items"), ("note", "Notes (quests, hooks, lore)")]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }
    fn ctx<'a>(k: &'a [(String, String)], media: &'a [(i64, String)]) -> Ctx<'a> {
        Ctx { kinds: k, default_kind: "note", media }
    }

    #[test]
    fn frontmatter_title_kind_aliases_tags() {
        let k = kinds();
        let md = "---\ntitle: Captain Mira\ntype: NPC\naliases: [Cap, \"the Gull\"]\ntags:\n  - ship\n  - '#crew'\nnd_id: abc:7\nrank: Captain\nvisibility: players\n---\nMira commands the Gull. #harbor\n\n## Plans\n#not-a-tag heading text\n";
        let p = note_to_proposal("Cast/Mira.md", 4, md, &ctx(&k, &[]), &[]);
        assert_eq!((p.name.as_str(), p.kind.as_str()), ("Captain Mira", "character"));
        assert_eq!(p.aliases, vec!["Cap", "the Gull"]);
        assert!(p.tags.contains(&"ship".to_string()) && p.tags.contains(&"crew".to_string()) && p.tags.contains(&"harbor".to_string()), "{:?}", p.tags);
        assert_eq!(p.external_id, "abc:7");
        assert_eq!(p.fields.get("rank").and_then(|v| v.as_str()), Some("Captain"));
        assert!(!p.fields.contains_key("visibility"), "visibility in a file is not a field and decides nothing");
        assert_eq!(p.visibility, "");
        assert_eq!(p.summary, "Mira commands the Gull. #harbor");
        assert_eq!(p.source.as_ref().map(|s| (s.item_idx, s.path.as_str())), Some((4, "Cast/Mira.md")));
        assert_eq!(p.content_sha256.len(), 64);
    }

    #[test]
    fn kind_from_folder_when_frontmatter_is_silent() {
        let k = kinds();
        let p = note_to_proposal("Персонажи/Мира.md", 0, "Капитан.", &ctx(&k, &[]), &[]);
        assert_eq!((p.name.as_str(), p.kind.as_str(), p.folder.as_str()), ("Мира", "character", "Персонажи"));
        let q = note_to_proposal("Sessions/Day 1.md", 0, "We met.", &ctx(&k, &[]), &[]);
        assert_eq!(q.kind, "note");
        assert!(q.tags.contains(&"session".to_string()));
        let r = note_to_proposal("Misc/x.md", 0, "text", &ctx(&k, &[]), &[]);
        assert_eq!(r.kind, "note", "the default kind");
        // the GM's confirmed mapping wins over the heuristic
        let m = note_to_proposal("Cast/x.md", 0, "text", &ctx(&k, &[]), &[("Cast".into(), "item".into())]);
        assert_eq!(m.kind, "item");
    }

    #[test]
    fn obsidian_embeds_become_media_refs() {
        let k = kinds();
        let media = vec![(7, "Cast/img/mira.png".to_string()), (8, "art/castle.jpg".to_string()), (9, "a/dup.png".to_string()), (10, "b/dup.png".to_string())];
        let md = "---\nimage: mira.png\n---\nText.\n\n![[mira.png|200]]\n![castle](../art/castle.jpg)\n![[dup.png]]\n![[missing.png]]\n";
        let p = note_to_proposal("Cast/Mira.md", 1, md, &ctx(&k, &media), &[]);
        let ids: Vec<i64> = p.media.iter().map(|m| m.item_idx).collect();
        assert_eq!(ids, vec![7, 8], "{:?}", p.media);
        assert!(p.media.iter().all(|m| m.how == "explicit"));
        assert!(!p.body.contains("mira.png") && !p.body.contains("castle.jpg"), "{}", p.body);
        assert!(p.body.contains("![[dup.png]]") && p.body.contains("![[missing.png]]"), "ambiguous and missing ones stay as written");
    }

    #[test]
    fn wiki_links_are_collected_not_resolved() {
        let k = kinds();
        let md = "---\nlocation: \"[[Pier 9]]\"\nallies:\n  - \"[[Bob]]\"\n---\nShe knows [[Harbor Master|the master]] and [[Old Town#History]]. See [Dock](../Places/Dock.md).\n";
        let p = note_to_proposal("Cast/Mira.md", 1, md, &ctx(&k, &[]), &[]);
        let t: Vec<(&str, &str)> = p.links.iter().map(|l| (l.target.as_str(), l.label.as_str())).collect();
        assert!(t.contains(&("Pier 9", "location")) && t.contains(&("Bob", "allies")), "{t:?}");
        assert!(t.contains(&("Harbor Master", "")) && t.contains(&("Old Town", "")), "{t:?}");
        assert!(t.contains(&("path:Places/Dock.md", "")), "{t:?}");
        assert!(!p.fields.contains_key("location") && !p.fields.contains_key("allies"));
    }

    #[test]
    fn comments_and_highlights_are_cleaned() {
        assert_eq!(clean_obsidian("a %%hidden\nmore%% b ==key== c"), "a  b **key** c");
        assert_eq!(inline_tags("`#code` text\n```\n#fence\n```\n#real\n# Heading\n#2024"), vec!["real"]);
        let k = kinds();
        let p = note_to_proposal("x.md", 0, "---\ntitle: T\n---\nShown %%secret%% text ==big==.", &ctx(&k, &[]), &[]);
        assert_eq!(p.body, "Shown  text **big**.");
    }

    #[test]
    fn an_nd_world_note_gives_back_its_notes_template_and_portrait_first() {
        let k = kinds();
        let media = vec![(1, "attachments/9-1.png".to_string()), (2, "attachments/9-2.png".to_string())];
        let md = "---\nnd_id: \"nd:abc:9\"\ntitle: \"Mira\"\nkind: \"character\"\ntemplate_slug: \"sheet\"\nimage: \"attachments/9-2.png\"\nworks_for:\n  - \"[[Pier 9]]\"\n---\nShe trusts [[Pier 9]] and [[Bob]].\n\n![[attachments/9-1.png]]\n\n## Notes\n\nfirst\nline two\n\n---\n\nsecond\n";
        let p = note_to_proposal("Characters/Mira.md", 3, md, &ctx(&k, &media), &[]);
        assert_eq!(p.notes, vec!["first\nline two", "second"]);
        assert_eq!(p.body, "She trusts [[Pier 9]] and [[Bob]].");
        assert_eq!(p.template, "sheet");
        assert_eq!(p.media.iter().map(|m| m.item_idx).collect::<Vec<_>>(), vec![2, 1], "the note's own image first: it becomes the portrait");
        let t: Vec<(&str, &str)> = p.links.iter().map(|l| (l.target.as_str(), l.label.as_str())).collect();
        assert_eq!(t, vec![("Pier 9", "works_for"), ("Bob", "")], "the text's link to what a relation already names is not a second relation");
        assert!(!p.fields.contains_key("template_slug") && !p.fields.contains_key("fields"));
        // a plain note (no nd_id) keeps its `## Notes` heading as text
        let q = note_to_proposal("x.md", 0, "---\ntitle: T\n---\nText\n\n## Notes\n\nkept\n", &ctx(&k, &[]), &[]);
        assert!(q.notes.is_empty() && q.body.contains("## Notes"));
        assert_eq!(split_notes("a\n\n## Notes\n\n").1, Vec::<String>::new());
        assert_eq!(split_notes("## Notes\n\nonly").0, "");
    }

    #[test]
    fn paths_fold_and_never_leave_the_archive() {
        assert_eq!(join_path("a/b", "../c/d.png"), "a/c/d.png");
        assert_eq!(join_path("a", "../../../x.png"), "x.png");
        assert_eq!(join_path("a", "/x.png"), "x.png");
    }
}
