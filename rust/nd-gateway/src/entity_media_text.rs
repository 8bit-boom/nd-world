//! The text of an entity page as the Media tab needs it: the pictures, audio and video written INTO the overview and the notes
//! (markdown `![alt](url)`, `![alt](url "audio")`, `![alt](url "video")`, and raw `<img>` / `<audio>` / `<video>`), found, quoted for the AI
//! renamer, and taken out again when the GM moves them onto the tab.

use rusqlite::Connection;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Image,
    Audio,
    Video,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Image => "image",
            Kind::Audio => "audio",
            Kind::Video => "video",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Embed {
    pub kind: Kind,
    pub url: String,
    pub alt: String,
    pub start: usize,
    pub end: usize,
}

fn fenced_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let (mut pos, mut open): (usize, Option<usize>) = (0, None);
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            match open.take() {
                Some(s) => out.push((s, pos + line.len())),
                None => open = Some(pos),
            }
        }
        pos += line.len();
    }
    if let Some(s) = open {
        out.push((s, text.len()));
    }
    out
}

/// Every embed in `text`, in order. Code blocks are left alone.
pub fn embeds(text: &str) -> Vec<Embed> {
    static MD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static IMG: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static AV: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ATTR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let md = MD.get_or_init(|| regex::Regex::new(r#"!\[([^\]]*)\]\(\s*<?([^)\s>]+)>?(?:\s+"([^"]*)")?\s*\)"#).unwrap());
    let img = IMG.get_or_init(|| regex::Regex::new(r"(?is)<img\b[^>]*>").unwrap());
    let av = AV.get_or_init(|| regex::Regex::new(r"(?is)<(audio|video)\b([^>]*)>(.*?)</(?:audio|video)>").unwrap());
    let attr = ATTR.get_or_init(|| regex::Regex::new(r#"(?is)\b(src|alt|title)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    let attr_of = |tag: &str, name: &str| -> String {
        attr.captures_iter(tag).find(|c| c[1].eq_ignore_ascii_case(name)).map(|c| c.get(2).or(c.get(3)).map(|m| m.as_str()).unwrap_or("").to_string()).unwrap_or_default()
    };
    let fences = fenced_ranges(text);
    let in_code = |s: usize| fences.iter().any(|(a, b)| s >= *a && s < *b);
    let mut found: Vec<Embed> = vec![];
    for c in md.captures_iter(text) {
        let m = c.get(0).unwrap();
        if in_code(m.start()) {
            continue;
        }
        let kind = match c.get(3).map(|t| t.as_str().trim().to_ascii_lowercase()).as_deref() {
            Some("audio") => Kind::Audio,
            Some("video") => Kind::Video,
            _ => Kind::Image,
        };
        found.push(Embed { kind, url: c[2].to_string(), alt: c[1].trim().to_string(), start: m.start(), end: m.end() });
    }
    for m in img.find_iter(text) {
        if in_code(m.start()) {
            continue;
        }
        let tag = m.as_str();
        let url = attr_of(tag, "src");
        let kind = match attr_of(tag, "title").to_ascii_lowercase().as_str() {
            "audio" => Kind::Audio,
            "video" => Kind::Video,
            _ => Kind::Image,
        };
        if !url.is_empty() {
            found.push(Embed { kind, url, alt: attr_of(tag, "alt"), start: m.start(), end: m.end() });
        }
    }
    for c in av.captures_iter(text) {
        let m = c.get(0).unwrap();
        if in_code(m.start()) {
            continue;
        }
        let mut url = attr_of(&c[2], "src");
        if url.is_empty() {
            url = attr_of(&c[3], "src");
        }
        if !url.is_empty() {
            found.push(Embed { kind: if c[1].eq_ignore_ascii_case("audio") { Kind::Audio } else { Kind::Video }, url, alt: String::new(), start: m.start(), end: m.end() });
        }
    }
    found.sort_by_key(|e| e.start);
    // an <img> inside an already-counted range is the same embed
    let mut out: Vec<Embed> = vec![];
    for e in found {
        if out.last().map_or(true, |p| e.start >= p.end) {
            out.push(e);
        }
    }
    out
}

/// `text` without the given embeds: a line that held nothing else goes with them, a link left empty goes, blank runs close up.
pub fn remove(text: &str, gone: &[(usize, usize)]) -> String {
    if gone.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut ranges = gone.to_vec();
    ranges.sort();
    for (s, e) in ranges {
        if s < at {
            continue;
        }
        out.push_str(&text[at..s]);
        at = e;
    }
    out.push_str(&text[at..]);
    static EMPTY_LINK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static BLANKS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static SPACE_ONLY: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let out = EMPTY_LINK.get_or_init(|| regex::Regex::new(r"\[\s*\]\([^)]*\)").unwrap()).replace_all(&out, "").into_owned();
    let out = SPACE_ONLY.get_or_init(|| regex::Regex::new(r"(?m)^[ \t]+$").unwrap()).replace_all(&out, "").into_owned();
    let out = BLANKS.get_or_init(|| regex::Regex::new(r"\n{3,}").unwrap()).replace_all(&out, "\n\n").into_owned();
    out.trim().to_string()
}

/// One piece of text an entity page shows.
#[derive(Debug, Clone)]
pub struct Source {
    pub place: &'static str, // "overview" | "summary" | "note"
    pub note_id: Option<i64>,
    pub text: String,
    /// is a player allowed to read it
    pub visible: bool,
}

fn truthy(v: Option<&Value>) -> bool {
    crate::edits::py_truthy_pub(v)
}

/// The overview, the summary and the notes of an entity, as stored (GM text).
pub fn sources(db: &Connection, entity: &Map<String, Value>) -> Vec<Source> {
    let text_of = |k: &str| entity.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut out = vec![
        Source { place: "overview", note_id: None, text: text_of("body"), visible: true },
        Source { place: "summary", note_id: None, text: text_of("summary"), visible: true },
    ];
    if let Some(id) = entity.get("id").and_then(Value::as_i64) {
        if let Ok(mut st) = db.prepare_cached("SELECT id, content, visible_to_players FROM entity_notes WHERE entity_id = ?1 ORDER BY created_at, id") {
            if let Ok(rows) = st.query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<i64>>(2)?))) {
                for (nid, content, vis) in rows.flatten() {
                    out.push(Source { place: "note", note_id: Some(nid), text: content.unwrap_or_default(), visible: vis.unwrap_or(0) != 0 });
                }
            }
        }
    }
    out
}

/// What a player may read of a source: GM-only blocks are cut out; None for a note players cannot open.
pub fn player_text(s: &Source) -> Option<String> {
    if !s.visible {
        return None;
    }
    nd_perm::gmonly::strip_gm_only(&s.text, None, nd_render::now_minute())
}

/// Markdown made readable as plain words: embeds dropped, links reduced to their text, marks removed.
pub fn plain(text: &str) -> String {
    static LINK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static MARKS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static TAGS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let gone: Vec<(usize, usize)> = embeds(text).iter().map(|e| (e.start, e.end)).collect();
    let t = remove(text, &gone);
    let t = LINK.get_or_init(|| regex::Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap()).replace_all(&t, "$1").into_owned();
    let t = TAGS.get_or_init(|| regex::Regex::new(r"(?s)<[^>]*>").unwrap()).replace_all(&t, " ").into_owned();
    let t = MARKS.get_or_init(|| regex::Regex::new(r"[#*_`>|]+").unwrap()).replace_all(&t, "").into_owned();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn take(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>().trim_end()) }
}

/// The whole page as a reader gets it, for the AI to read in pieces: the overview, the summary and the notes a player may read, pictures and
/// GM-only text taken out.
pub fn readable(sources: &[Source]) -> String {
    let mut parts: Vec<String> = vec![];
    for s in sources {
        let Some(text) = player_text(s) else { continue };
        let gone: Vec<(usize, usize)> = embeds(&text).iter().map(|e| (e.start, e.end)).collect();
        let t = remove(&text, &gone);
        if t.trim().is_empty() {
            continue;
        }
        parts.push(if s.place == "note" { format!("Note:\n{t}") } else { t });
    }
    parts.join("\n\n")
}

/// The names and terms a page uses: its headings and the phrases it sets in bold (the things it is about), in order, each once.
pub fn terms(sources: &[Source]) -> Vec<String> {
    static BOLD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static HEAD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let bold = BOLD.get_or_init(|| regex::Regex::new(r"\*\*([^*\n]{2,60})\*\*|__([^_\n]{2,60})__").unwrap());
    let head = HEAD.get_or_init(|| regex::Regex::new(r"(?m)^#{1,6}\s+(.{2,80}?)\s*#*\s*$").unwrap());
    let mut out: Vec<String> = vec![];
    let mut chars = 0usize;
    for s in sources.iter().filter(|s| s.place != "summary") {
        let Some(text) = player_text(s) else { continue };
        let mut found: Vec<(usize, String)> = vec![];
        for c in head.captures_iter(&text) { found.push((c.get(0).unwrap().start(), c[1].to_string())); }
        for c in bold.captures_iter(&text) { found.push((c.get(0).unwrap().start(), c.get(1).or(c.get(2)).map(|m| m.as_str()).unwrap_or("").to_string())); }
        found.sort_by_key(|f| f.0);
        for (_, raw) in found {
            let t = plain(&raw).trim().trim_matches(|c: char| c == ':' || c == '.').to_string();
            // "Habitat:", "Use & Value:" are labels of a field, not names; bare numbers say nothing
            if t.chars().count() < 3 || raw.trim_end().ends_with(':') || t.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '.') {
                continue;
            }
            if out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
                continue;
            }
            chars += t.chars().count() + 2;
            if out.len() >= 120 || chars > 2400 {
                return out;
            }
            out.push(t);
        }
    }
    out
}

/// What the AI renamer is told about the page: who the page is about, and what it says. Only what players may read, so GM-only text
/// cannot end up in a name a player sees.
pub fn page_block(entity: &Map<String, Value>, sources: &[Source]) -> String {
    let name = entity.get("name").and_then(Value::as_str).unwrap_or("");
    let kind = entity.get("kind").and_then(Value::as_str).unwrap_or("");
    let mut lines = vec![format!("The media belongs to the page of the {kind} \"{name}\".")];
    if let Some(sub) = entity.get("subtype").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        lines.push(format!("Type: {sub}"));
    }
    if let Some(tags) = entity.get("tags").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        lines.push(format!("Tags: {}", take(tags, 200)));
    }
    let mut room = 4200usize;
    for (label, place) in [("Summary", "summary"), ("Overview", "overview")] {
        for s in sources.iter().filter(|s| s.place == place) {
            if let Some(t) = player_text(s).map(|t| plain(&t)).filter(|t| !t.is_empty()) {
                let t = take(&t, room.min(if place == "summary" { 500 } else { 2600 }));
                room = room.saturating_sub(t.chars().count());
                lines.push(format!("{label}: {t}"));
            }
        }
    }
    let names = terms(sources);
    if !names.is_empty() {
        lines.push(format!("Names and terms this page uses (its headings and bold names; name a picture with the one that fits what it shows): {}", names.join("; ")));
    }
    for s in sources.iter().filter(|s| s.place == "note").take(6) {
        if room < 100 {
            break;
        }
        if let Some(t) = player_text(s).map(|t| plain(&t)).filter(|t| !t.is_empty()) {
            let t = take(&t, 350.min(room));
            room = room.saturating_sub(t.chars().count());
            lines.push(format!("Note: {t}"));
        }
    }
    lines.join("\n")
}

/// The words the page spends on one media file: the caption it was embedded with and the sentence around it.
pub fn snippet(sources: &[Source], url: &str) -> String {
    for s in sources {
        let Some(text) = player_text(s) else { continue };
        // positions in the stripped text, where the GM-only parts are gone
        if let Some(e) = embeds(&text).into_iter().find(|e| e.url == url) {
            let before: String = text[..e.start].chars().rev().take(220).collect::<Vec<_>>().into_iter().rev().collect();
            let after: String = text[e.end..].chars().take(220).collect();
            let around = plain(&format!("{before} {after}"));
            let alt = e.alt.trim();
            return match (alt.is_empty(), around.is_empty()) {
                (true, true) => String::new(),
                (false, true) => format!("embedded as \"{alt}\""),
                (true, false) => format!("embedded in the {} next to: {}", s.place, take(&around, 300)),
                (false, false) => format!("embedded as \"{alt}\" in the {} next to: {}", s.place, take(&around, 300)),
            };
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_markdown_and_html_embeds_and_skips_code() {
        let t = "Intro ![Old map](/uploads/a.png) text\n\n![Theme](/uploads/t.mp3 \"audio\")\n<img src=\"/uploads/b.jpg\" alt=\"Door\">\n<video controls src=\"/uploads/v.mp4\"></video>\n```\n![no](/uploads/c.png)\n```\n";
        let e = embeds(t);
        let got: Vec<(&str, &str, &str)> = e.iter().map(|x| (x.kind.name(), x.url.as_str(), x.alt.as_str())).collect();
        assert_eq!(got, [("image", "/uploads/a.png", "Old map"), ("audio", "/uploads/t.mp3", "Theme"), ("image", "/uploads/b.jpg", "Door"), ("video", "/uploads/v.mp4", "")]);
    }

    #[test]
    fn removal_closes_up_the_text() {
        let t = "Before\n\n![A](/uploads/a.png)\n\nAfter ![B](/uploads/b.png) tail\n\n[![C](/uploads/c.png)](http://x.test)\n\nEnd";
        let gone: Vec<(usize, usize)> = embeds(t).iter().map(|e| (e.start, e.end)).collect();
        assert_eq!(remove(t, &gone), "Before\n\nAfter  tail\n\nEnd");
    }

    #[test]
    fn snippet_quotes_the_words_around_an_embed() {
        let s = vec![Source { place: "overview", note_id: None, text: "The cellar door is warded. ![Warded door](/uploads/d.png) Only the key opens it.".into(), visible: true }];
        let q = snippet(&s, "/uploads/d.png");
        assert!(q.contains("Warded door") && q.contains("cellar door is warded") && q.contains("Only the key"), "{q}");
        assert_eq!(snippet(&s, "/uploads/other.png"), "");
    }

    #[test]
    fn terms_are_the_headings_and_bold_names_not_field_labels() {
        let text = "# Region I: Blackwood\n\n## Fauna\n\n1. **Charcoal-Stag**\n   - **Behavior:** Massive stags.\n2. **Bark-Mimic Owl**\n3. **Charcoal-Stag** again\n[gmonly]**Secret Thing**[/gmonly]\n";
        let s = vec![Source { place: "overview", note_id: None, text: text.into(), visible: true }];
        assert_eq!(terms(&s), ["Region I: Blackwood", "Fauna", "Charcoal-Stag", "Bark-Mimic Owl"]);
        let mut e = Map::new();
        e.insert("name".into(), Value::String("Blackwood".into()));
        e.insert("kind".into(), Value::String("location".into()));
        assert!(page_block(&e, &s).contains("Charcoal-Stag; Bark-Mimic Owl"));
    }

    #[test]
    fn page_block_keeps_gm_only_text_out() {
        let mut e = Map::new();
        e.insert("name".into(), Value::String("Ironhold".into()));
        e.insert("kind".into(), Value::String("location".into()));
        let s = vec![
            Source { place: "overview", note_id: None, text: "A dwarven fortress.".into(), visible: true },
            Source { place: "note", note_id: Some(1), text: "SECRET plan".into(), visible: false },
        ];
        let b = page_block(&e, &s);
        assert!(b.contains("location \"Ironhold\"") && b.contains("A dwarven fortress."), "{b}");
        assert!(!b.contains("SECRET"));
    }
}
