//! Image-prompt guides (docs/WORKBENCH_IMAGE_PROMPTS.md): how each image model wants to be prompted, as data (`assets/image_prompts/guides.json`, compiled
//! in), with the GM's own edits and additions kept in `ai_image_guides` (instance-wide). A built-in guide the GM edited is only overlaid, so an update never
//! loses the edit and "Reset to built-in" is deleting one row. The chat turn asks `decide` whether a message wants an image prompt and which guide it gets,
//! and adds `instructions` to the rules of that answer.
use std::sync::OnceLock;

use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{clean, detail, now_secs, reply};

const BUILTIN_JSON: &str = include_str!("../../../../assets/image_prompts/guides.json");
/// The neutral natural-language guide: used when no image model is named or picked
pub(crate) const GENERIC: &str = "generic";
const MAX_CUSTOM: usize = 40;
const MAX_ALIASES: usize = 12;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Source {
    pub url: String,
    pub note: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Guide {
    pub id: String,
    pub name: String,
    /// spellings that name the model on their own
    pub aliases: Vec<String>,
    /// ordinary words ("anima", "pony") that name the model only next to "for", "prompt", "model" and the like
    pub cued: Vec<String>,
    /// the model uses a negative prompt
    pub negative: bool,
    pub negative_default: String,
    /// the rigid form for small and heavily quantised language models, and the fuller one for stronger ones
    pub short: String,
    pub full: String,
    pub template: String,
    pub verified: String,
    pub unverified: String,
    pub sources: Vec<Source>,
}

/// What a GM can change
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Edit {
    name: String,
    aliases: Vec<String>,
    negative: bool,
    negative_default: String,
    short: String,
    full: String,
    template: String,
}

/// A guide as it is now
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub guide: Guide,
    /// added by the GM
    pub custom: bool,
    /// a built-in guide the GM changed
    pub edited: bool,
    /// …and the built-in one has changed since (an update)
    pub updated: bool,
    /// the GM's extra spellings (all of them, for an added guide)
    pub own_aliases: Vec<String>,
}

pub(crate) fn builtins() -> &'static [Guide] {
    static GUIDES: OnceLock<Vec<Guide>> = OnceLock::new();
    GUIDES.get_or_init(|| {
        #[derive(Deserialize)]
        struct File { guides: Vec<Guide> }
        serde_json::from_str::<File>(BUILTIN_JSON).map(|f| f.guides).unwrap_or_default()
    })
}

fn edit_of(g: &Guide, aliases: Vec<String>) -> Edit {
    Edit { name: g.name.clone(), aliases, negative: g.negative, negative_default: g.negative_default.clone(), short: g.short.clone(), full: g.full.clone(), template: g.template.clone() }
}

/// The built-in text a saved edit was made from
fn base_of(g: &Guide) -> String {
    super::content_hash(&serde_json::to_string(&edit_of(g, vec![])).unwrap_or_default())
}

fn overlay(g: &mut Guide, e: &Edit) {
    g.name = e.name.clone();
    g.negative = e.negative;
    g.negative_default = e.negative_default.clone();
    g.short = e.short.clone();
    g.full = e.full.clone();
    g.template = e.template.clone();
}

pub(crate) fn all(db: &Connection) -> Vec<Entry> {
    let rows: Vec<(String, String, String)> = db.prepare("SELECT id, data_json, base_hash FROM ai_image_guides ORDER BY created_at, id")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    let mut out: Vec<Entry> = builtins().iter().map(|g| {
        let mut e = Entry { guide: g.clone(), custom: false, edited: false, updated: false, own_aliases: vec![] };
        if let Some((_, data, base)) = rows.iter().find(|r| r.0 == g.id) {
            if let Ok(edit) = serde_json::from_str::<Edit>(data) {
                overlay(&mut e.guide, &edit);
                e.updated = *base != base_of(g);
                e.edited = true;
                e.own_aliases = edit.aliases;
            }
        }
        e
    }).collect();
    for (id, data, _) in &rows {
        if builtins().iter().any(|g| g.id == *id) { continue; }
        let Ok(edit) = serde_json::from_str::<Edit>(data) else { continue };
        let mut guide = Guide { id: id.clone(), ..Default::default() };
        overlay(&mut guide, &edit);
        out.push(Entry { guide, custom: true, edited: false, updated: false, own_aliases: edit.aliases });
    }
    out
}

// ── which model does a message name ──────────────────────────────────────────

/// Lower case, ё as е, split at anything that is not a letter or a digit and between letters and digits: "Krea2", "krea-2" and "krea 2" read the same
fn tokens(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    for c in text.to_lowercase().chars().map(|c| if c == 'ё' { 'е' } else { c }) {
        let breaks = !c.is_alphanumeric() || word.chars().last().is_some_and(|l| l.is_ascii_digit() != c.is_ascii_digit());
        if breaks && !word.is_empty() { out.push(std::mem::take(&mut word)); }
        if c.is_alphanumeric() { word.push(c); }
    }
    if !word.is_empty() { out.push(word); }
    out
}

/// Words before a model's name that say "this is the model the prompt is for"
const TARGET: [&str; 6] = ["for", "для", "под", "with", "use", "using"];
/// …and words around an ordinary word that make it a model's name
const BEFORE: [&str; 5] = ["prompt", "промпт", "промт", "model", "модель"];
const AFTER: [&str; 7] = ["prompt", "prompts", "model", "xl", "промпт", "промт", "модель"];
const SKIP: [&str; 7] = ["the", "model", "модели", "модель", "нейросети", "нейронки", "image"];

/// The guide whose model the message names, if any: one said after "for"/"для" wins, else the first one said; the longest spelling at a place
pub(crate) fn named<'a>(text: &str, entries: &'a [Entry]) -> Option<&'a Entry> {
    let words = tokens(text);
    let mut best: Option<((bool, usize, std::cmp::Reverse<usize>, bool), &Entry)> = None;
    for e in entries.iter().filter(|e| e.guide.id != GENERIC) {
        let g = &e.guide;
        let strong = g.aliases.iter().chain(&e.own_aliases).map(String::as_str).chain(e.custom.then_some(g.name.as_str())).map(|a| (a, false));
        for (alias, weak) in strong.chain(g.cued.iter().map(|a| (a.as_str(), true))) {
            let want = tokens(alias);
            if want.is_empty() || want.len() > words.len() { continue; }
            for at in 0..=words.len() - want.len() {
                if words[at..at + want.len()] != want[..] { continue; }
                let next = words.get(at + want.len()).map(String::as_str).unwrap_or("");
                let mut before = at;
                // ("for the illustrious hero" is an adjective, "for the Krea model" is not)
                while before > 0 && SKIP.contains(&words[before - 1].as_str()) && !(weak && words[before - 1] == "the") { before -= 1; }
                let target = before > 0 && TARGET.contains(&words[before - 1].as_str());
                let cue = target || AFTER.contains(&next) || (at > 0 && BEFORE.contains(&words[at - 1].as_str()));
                // "chroma key" is a green screen
                if (weak && !cue) || (g.id == "chroma" && next == "key") { continue; }
                let key = (!target, at, std::cmp::Reverse(want.len()), !e.custom);
                if best.as_ref().is_none_or(|(k, _)| key < *k) { best = Some((key, e)); }
            }
        }
    }
    best.map(|b| b.1)
}

fn has_prompt_word(words: &[String]) -> bool {
    words.iter().any(|w| matches!(w.as_str(), "prompt" | "prompts") || w.starts_with("промпт") || w.starts_with("промт"))
}

fn has_image_word(words: &[String]) -> bool {
    const EXACT: [&str; 22] = ["picture", "pictures", "image", "images", "pic", "art", "artwork", "portrait", "illustration", "drawing", "painting", "render", "photo", "token", "wallpaper", "cover", "poster", "banner", "avatar", "splash", "icon", "арт"];
    const STEMS: [&str; 9] = ["картинк", "изображен", "портрет", "иллюстрац", "рисун", "обложк", "токен", "постер", "аватар"];
    words.iter().any(|w| EXACT.contains(&w.as_str()) || STEMS.iter().any(|s| w.starts_with(s)))
}

/// A prompt for something that is not a picture
fn other_media(words: &[String]) -> bool {
    const EXACT: [&str; 10] = ["music", "song", "songs", "soundtrack", "audio", "voice", "video", "suno", "system", "tts"];
    const STEMS: [&str; 6] = ["музык", "песн", "видео", "озвуч", "аудио", "системн"];
    words.iter().any(|w| EXACT.contains(&w.as_str()) || STEMS.iter().any(|s| w.starts_with(s)))
}

/// The GM asks for hidden things to be in the picture
pub(crate) fn wants_secrets(text: &str) -> bool {
    let low = format!(" {} ", tokens(text).join(" "));
    [" gm only ", " gmonly ", " for the gm ", " include secrets ", " include the secrets ", " including secrets ", " including the secrets ", " with secrets ", " with the secrets ", " show the secret ", " для мастера ", " для гм ", " с секретами ", " с секретом ", " включая секреты "]
        .iter().any(|p| low.contains(p))
}

/// The guide an answer is written with
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Pick {
    pub id: String,
    pub name: String,
    /// "named" (in the message), "picker" (chosen in the list), "last" (chosen before) or "default"
    pub how: String,
    /// the model the message names, when the list says another one
    pub also: String,
}

pub(crate) struct Ask<'a> {
    pub text: &'a str,
    /// the "Image prompt" switch
    pub mode: bool,
    /// the list: "" or "auto" = automatic
    pub picker: &'a str,
    /// the guide picked by hand the last time
    pub last: &'a str,
    /// the answer before this message was written with a guide
    pub follows: bool,
}

/// None: this message does not want an image prompt
pub(crate) fn decide(a: &Ask, entries: &[Entry]) -> Option<Pick> {
    let words = tokens(a.text);
    let by_name = named(a.text, entries);
    let picked = entries.iter().find(|e| e.guide.id == a.picker);
    let asks = super::create_ctx::wants_a_prompt(a.text);
    let wanted = a.mode || match by_name {
        Some(_) => has_prompt_word(&words) || (a.follows && a.text.chars().count() <= 80),
        None => asks && !other_media(&words) && (has_image_word(&words) || picked.is_some()),
    };
    if !wanted { return None; }
    let (entry, how) = match (picked, by_name) {
        (Some(p), _) => (p, "picker"),
        (None, Some(n)) => (n, "named"),
        (None, None) => match entries.iter().find(|e| e.guide.id == a.last) {
            Some(l) => (l, "last"),
            None => (entries.iter().find(|e| e.guide.id == GENERIC)?, "default"),
        },
    };
    let also = by_name.filter(|n| how == "picker" && n.guide.id != entry.guide.id).map(|n| n.guide.name.clone()).unwrap_or_default();
    Some(Pick { id: entry.guide.id.clone(), name: entry.guide.name.clone(), how: how.into(), also })
}

// ── what the language model is told ──────────────────────────────────────────

/// Does this language model get the short, rigid form? Small and Compact tiers, Inkling 2 Mini, 3-bit and smaller files of models up to 30B, Gemma's E2B / E4B
/// and a model whose size nothing tells. `setting` is the composer's "Small model" choice.
pub(crate) fn short_form(setting: &str, caps_short: bool, profile: Option<&crate::model_profile::Profile>, model: &str, variant: Option<&str>) -> bool {
    if setting == "off" { return false; }
    if caps_short || profile.is_some_and(|p| p.id == "inkling-2-mini") { return true; }
    let low = model.to_lowercase();
    if low.contains("gemma") && (low.contains("e2b") || low.contains("e4b")) { return true; }
    let Some(billions) = profile.and_then(|p| p.layout).map(|l| l.billions).or_else(|| super::light::size_in_name(model)) else { return true };
    let quant = crate::model_profile::quant_tag(&format!("{model}:{}", variant.unwrap_or("")));
    billions <= 30.0 && quant.is_some_and(|q| crate::model_profile::quant_rank(&q) < crate::model_profile::quant_rank("q4"))
}

/// The rules of an image-prompt answer
pub(crate) fn instructions(g: &Guide, short: bool) -> String {
    let negative = if g.negative {
        let usual = if g.negative_default.trim().is_empty() { String::new() } else { format!(" Usual one, to adapt: {}.", g.negative_default.trim().trim_end_matches('.')) };
        format!(" Then the line \"Negative prompt:\" and a second ```text block.{usual}")
    } else {
        " This model takes no negative prompt: write none.".to_string()
    };
    format!("\n\nIMAGE PROMPT for {}. This answer is a prompt to paste into that image model, written in English unless the guide says otherwise, whatever language the GM writes in.\n{}\nShape: {}\nReply with the prompt in one ```text block (no [S#] marks or headings inside) and at most one short sentence outside it.{negative}\nTake looks from the source material and fill small visual gaps. Show only what a viewer could see: leave out secrets, hidden motives, true identities and anything GM-only unless the GM asks for them.",
        g.name, if short { g.short.trim() } else { g.full.trim() }, g.template.trim())
}

/// The same rules for an answer that is an entry first (✨ Create, "Write as entity text") and also needs the picture prompt
pub(crate) fn alongside(g: &Guide, short: bool) -> String {
    instructions(g, short)
        .replacen("This answer is a prompt to paste into that image model", "This answer has TWO parts: first the entry, exactly in the format asked above, then, after it, a prompt to paste into that image model", 1)
        .replacen("Reply with the prompt in one ```text block (no [S#] marks or headings inside) and at most one short sentence outside it.", "After the entry, give the prompt in one ```text block (no [S#] marks or headings inside).", 1)
}

// ── the routes ───────────────────────────────────────────────────────────────

fn view(e: &Entry) -> Value {
    let mut v = serde_json::to_value(&e.guide).unwrap_or_else(|_| json!({}));
    v["custom"] = json!(e.custom);
    v["edited"] = json!(e.edited);
    v["updated"] = json!(e.updated);
    v["own_aliases"] = json!(e.own_aliases);
    v
}

/// `GET /api/ai/projects/{pid}/image-guides`
pub(super) fn list(db: &Connection) -> Response<Body> {
    reply(StatusCode::OK, &json!({"ok": true, "guides": all(db).iter().map(view).collect::<Vec<_>>()}))
}

fn text_of(input: &Map<String, Value>, key: &str, max: usize, needed: bool) -> Result<String, String> {
    let v = input.get(key).and_then(Value::as_str).unwrap_or("").replace('\r', "");
    let v = v.trim();
    if needed && v.is_empty() { return Err(format!("{key} is needed")); }
    if v.chars().count() > max { return Err(format!("{key} may be at most {max} characters")); }
    // a fence would end the block the answer is written in
    Ok(v.replace("```", "'''"))
}

fn slug(name: &str) -> String {
    let s = tokens(name).join("-");
    s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>().trim_matches('-').chars().take(40).collect()
}

/// `POST /api/ai/projects/{pid}/image-guides`: change a guide (`id` of one there is) or add one
pub(super) fn save(db: &Connection, input: &Map<String, Value>) -> Response<Body> {
    let bad = |m: &str| detail(StatusCode::UNPROCESSABLE_ENTITY, m);
    let read = || -> Result<Edit, String> {
        let aliases: Vec<String> = match input.get("aliases") {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(|s| clean(s, 40).trim().to_string()).filter(|s| !s.is_empty()).collect(),
            _ => return Err("aliases must be a list".into()),
        };
        if aliases.len() > MAX_ALIASES { return Err(format!("At most {MAX_ALIASES} other names")); }
        if aliases.iter().any(|a| tokens(a).concat().chars().count() < 3) { return Err("Another name needs at least 3 letters or digits".into()); }
        let short = text_of(input, "short", 900, true)?;
        let full = text_of(input, "full", 2000, false)?;
        Ok(Edit { name: text_of(input, "name", 60, true)?, aliases, negative: input.get("negative").and_then(Value::as_bool).unwrap_or(false),
            negative_default: text_of(input, "negative_default", 500, false)?, full: if full.is_empty() { short.clone() } else { full }, short, template: text_of(input, "template", 600, false)? })
    };
    let edit = match read() { Ok(e) => e, Err(m) => return bad(&m) };
    let entries = all(db);
    let given = input.get("id").and_then(Value::as_str).unwrap_or("").trim();
    let id = if given.is_empty() {
        if entries.iter().filter(|e| e.custom).count() >= MAX_CUSTOM { return bad("There are too many added guides: delete one first"); }
        let base = match slug(&edit.name) { s if s.is_empty() => "guide".to_string(), s => s };
        let mut id = base.clone();
        let mut n = 2;
        while entries.iter().any(|e| e.guide.id == id) || id == "auto" { id = format!("{base}-{n}"); n += 1; }
        id
    } else {
        if !entries.iter().any(|e| e.guide.id == given) { return detail(StatusCode::NOT_FOUND, "No such guide"); }
        given.to_string()
    };
    let base = builtins().iter().find(|g| g.id == id).map(base_of).unwrap_or_default();
    let data = serde_json::to_string(&edit).unwrap_or_default();
    if db.execute("INSERT INTO ai_image_guides (id, data_json, base_hash, created_at, updated_at) VALUES (?1,?2,?3,?4,?4) ON CONFLICT(id) DO UPDATE SET data_json=?2, base_hash=?3, updated_at=?4", params![id, data, base, now_secs()]).is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the guide");
    }
    let saved = all(db).into_iter().find(|e| e.guide.id == id);
    reply(StatusCode::OK, &json!({"ok": true, "guide": saved.as_ref().map(view)}))
}

/// `POST /api/ai/projects/{pid}/image-guides/{id}/reset`: a built-in guide goes back to its own text, an added one is deleted
pub(super) fn reset(db: &Connection, id: &str) -> Response<Body> {
    let builtin = builtins().iter().any(|g| g.id == id);
    match db.execute("DELETE FROM ai_image_guides WHERE id=?1", params![id]) {
        Ok(0) if !builtin => detail(StatusCode::NOT_FOUND, "No such guide"),
        Ok(_) => reply(StatusCode::OK, &json!({"ok": true, "deleted": !builtin})),
        Err(_) => detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not reset the guide"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<Entry> {
        builtins().iter().map(|g| Entry { guide: g.clone(), custom: false, edited: false, updated: false, own_aliases: vec![] }).collect()
    }

    fn pick(text: &str) -> Option<(String, String)> {
        decide(&Ask { text, mode: false, picker: "auto", last: "", follows: false }, &entries()).map(|p| (p.id, p.how))
    }

    #[test]
    fn every_built_in_guide_is_complete_and_short() {
        let ids: Vec<&str> = builtins().iter().map(|g| g.id.as_str()).collect();
        for id in ["generic", "krea-2", "moss-image", "anima", "flux-2", "flux-3", "z-image-turbo", "z-image", "chroma", "qwen-image", "sdxl", "illustrious", "pony"] {
            assert!(ids.contains(&id), "{id}");
        }
        for g in builtins() {
            assert!(!g.name.is_empty() && !g.short.is_empty() && !g.full.is_empty() && !g.template.is_empty() && !g.verified.is_empty(), "{}", g.id);
            assert!(g.id == GENERIC || !g.sources.is_empty(), "{} has no source", g.id);
            assert!(g.sources.iter().all(|s| s.url.starts_with("https://") && s.note.contains("2026")), "{}", g.id);
            // what one image turn adds to the prompt stays small
            assert!(instructions(g, true).chars().count() <= 1200, "{}: {}", g.id, instructions(g, true).chars().count());
            assert!(instructions(g, false).chars().count() <= 1700, "{}: {}", g.id, instructions(g, false).chars().count());
            assert!(!g.short.contains("```") && !g.full.contains("```"));
        }
    }

    #[test]
    fn a_model_is_found_however_it_is_spelled() {
        for (text, id) in [
            ("give me krea 2 prompt of Karlund", "krea-2"), ("Krea2 prompt: the tavern", "krea-2"), ("krea-2 turbo prompt", "krea-2"), ("крея 2 промпт для города", "krea-2"), ("дай промт под крею", "krea-2"),
            ("flux2 prompt for the gate", "flux-2"), ("a FLUX.2 klein prompt", "flux-2"), ("промпт для флюкс 2", "flux-2"), ("prompt for flux of a knight", "flux-2"), ("flux 3 prompt", "flux-3"), ("FLUX3 klein prompt", "flux-3"),
            ("z image prompt of a smith", "z-image-turbo"), ("Z-Image-Turbo prompt", "z-image-turbo"), ("zimage prompt", "z-image-turbo"), ("z-image base prompt", "z-image"),
            ("chroma prompt of the harbour", "chroma"), ("prompt for Chroma, a smith", "chroma"), ("промпт для хромы: кузнец", "chroma"),
            ("anima prompt for Mara", "anima"), ("промпт для анимы", "anima"), ("moss image prompt", "moss-image"), ("MOSS-Image prompt of the gate", "moss-image"),
            ("qwen image prompt", "qwen-image"), ("Qwen-Image prompt of the gate", "qwen-image"), ("sdxl prompt", "sdxl"), ("stable diffusion prompt", "sdxl"),
            ("pony prompt of a mage", "pony"), ("prompt for pony diffusion", "pony"), ("illustrious prompt", "illustrious"), ("промпт для крея, не для флюкса", "krea-2"),
            ("rewrite this flux prompt for krea 2", "krea-2"),
        ] {
            assert_eq!(pick(text), Some((id.to_string(), "named".to_string())), "{text}");
        }
    }

    #[test]
    fn ordinary_words_are_not_model_names() {
        for text in [
            "image prompt of a pony in a meadow", "image prompt for the illustrious hero Mara", "picture prompt of a moss covered ruin", "image prompt: chroma key studio",
            "image prompt of a mage in flux", "portrait prompt of Anima the goddess", "image prompt of the chrome tower, в хроме", "an image prompt for a pony",
        ] {
            assert_eq!(pick(text), Some((GENERIC.to_string(), "default".to_string())), "{text}");
        }
    }

    #[test]
    fn only_a_wanted_image_prompt_gets_a_guide() {
        for text in ["Who rules the north gate?", "tell me about Krea, the river goddess", "make a new tavern", "draw me a picture of Karlund", "write a music prompt for the battle", "a system prompt for the innkeeper NPC", "give me a writing prompt for my players", "видео промпт для сцены"] {
            assert_eq!(pick(text), None, "{text}");
        }
        for text in ["Write an image prompt for the tavern", "дай промпт для картинки города Карлунд", "prompt for a portrait of Mara"] {
            assert_eq!(pick(text), Some((GENERIC.to_string(), "default".to_string())), "{text}");
        }
    }

    #[test]
    fn the_list_the_switch_and_the_last_choice() {
        let e = entries();
        let d = |text: &str, mode: bool, picker: &str, last: &str, follows: bool| decide(&Ask { text, mode, picker, last, follows }, &e);
        // a model picked in the list is used, and a different one named in the message is mentioned
        let p = d("krea 2 prompt of the gate", false, "chroma", "", false).unwrap();
        assert_eq!((p.id.as_str(), p.how.as_str(), p.also.as_str()), ("chroma", "picker", "Krea 2 (Turbo / Raw)"));
        // automatic: the model named, else the last one picked by hand, else the neutral guide
        assert_eq!(d("image prompt of the gate", false, "auto", "chroma", false).unwrap().how, "last");
        assert_eq!(d("image prompt of the gate", false, "auto", "gone", false).unwrap().id, GENERIC);
        // the switch: anything becomes an image prompt
        assert_eq!(d("the old lighthouse at night", true, "auto", "", false).unwrap().id, GENERIC);
        // a picked model makes a bare "give me a prompt of X" an image prompt
        assert_eq!(d("give me a prompt of Karlund", false, "krea-2", "", false).unwrap().id, "krea-2");
        assert!(d("give me a prompt of Karlund", false, "auto", "krea-2", false).is_none());
        // "now for flux 3" after an image prompt
        assert_eq!(d("now for flux 3", false, "auto", "", true).unwrap().id, "flux-3");
        assert!(d("now for flux 3", false, "auto", "", false).is_none());
    }

    #[test]
    fn small_and_unknown_language_models_get_the_short_form() {
        let short = |model: &str, variant: Option<&str>| {
            let profile = crate::model_profile::for_model(model);
            let caps = super::super::light::caps(None, model, variant, 131_072, profile);
            short_form("", caps.short_instructions, profile, model, variant)
        };
        for (m, v) in [("unsloth/Qwen3.5-9B-GGUF", None), ("unsloth/Qwen3.8-27B-GGUF", Some("UD-Q3_K_XL")), ("Qwen3.5-27B-UD-IQ2_M.gguf", None), ("unsloth/Inkling-2-Mini-GGUF", Some("UD-Q4_K_XL")),
            ("gemma-4-E4B-it", None), ("gemma-4-12b", None), ("some-unknown-model", None), ("gemma-4-26b-a4b-it-Q3_K_M", None)] {
            assert!(short(m, v), "{m} {v:?}");
        }
        for (m, v) in [("unsloth/Qwen3.8-27B-GGUF", Some("UD-Q4_K_XL")), ("unsloth/Qwen4-35B-A3B-GGUF", Some("UD-Q3_K_XL")), ("gemma-4-31b-it", None), ("llama-70b", None)] {
            assert!(!short(m, v), "{m} {v:?}");
        }
        assert!(!short_form("off", true, None, "qwen-9b", None));
    }

    #[test]
    fn the_negative_prompt_is_asked_for_only_where_the_model_uses_one() {
        let of = |id: &str| instructions(&builtins().iter().find(|g| g.id == id).unwrap().clone(), true);
        for id in ["moss-image", "anima", "chroma", "qwen-image", "sdxl", "illustrious", "z-image"] {
            assert!(of(id).contains("Negative prompt:"), "{id}");
        }
        for id in ["generic", "krea-2", "flux-2", "flux-3", "z-image-turbo", "pony"] {
            assert!(of(id).contains("takes no negative prompt") && !of(id).contains("Negative prompt:"), "{id}");
        }
    }

    #[test]
    fn secrets_go_in_only_when_asked_for() {
        assert!(wants_secrets("image prompt of Mara, include the secrets") && wants_secrets("портрет для мастера, промпт") && wants_secrets("GM-only picture prompt"));
        assert!(!wants_secrets("image prompt of the secret garden") && !wants_secrets("portrait prompt of Mara"));
    }
}
