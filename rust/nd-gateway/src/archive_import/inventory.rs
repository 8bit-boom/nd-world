//! The inventory of a batch: what the GM may choose for each file, what is chosen by default, the folder tree, the counts and the rough AI estimate
//! (docs/IMPORT_PLAN.md IM-07). Pure functions over the stored items, so they are testable without a database.

use crate::doc_import::{chunk, text};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// One stored file of a batch, as the inventory reads it.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub idx: i64,
    pub path: String,
    pub folder: String,
    pub size: i64,
    pub packed: i64,
    /// -1 for a file of the upload itself, else the idx of the archive it was found in
    pub parent_idx: i64,
    pub class: String,
    pub format: String,
    pub reason: String,
    pub warnings: Vec<String>,
    /// what the GM chose ("" = nothing chosen: the default applies)
    pub choice: String,
    pub status: String,
    pub note: String,
}

/// Seconds a part of the AI import takes when there is no history to learn it from (the plan's default; doc-import timing history is IM-23).
pub const DEFAULT_PART_SECONDS: i64 = 120;
/// Characters per token the estimate assumes
const CHARS_PER_TOKEN: f64 = 3.5;

/// The formats of the class `structured` that have a reader in this version (notes now; tables, JSON and nd-world exports come with their readers).
pub fn structured_supported(format: &str) -> bool {
    matches!(format, "md" | "csv" | "tsv" | "json")
}

/// The choices this version can carry out for a class. (a note can be read as an entity without
/// the AI (`structured`) or by the AI like prose.)
pub fn allowed(class: &str, format: &str) -> Vec<&'static str> {
    match class {
        "prose" => vec!["skip", "ai"],
        "structured" if format == "md" => vec!["skip", "structured", "ai"],
        "structured" | "ndexport" if structured_supported(format) => vec!["skip", "structured"],
        "image" if matches!(format, "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif") => vec!["skip", "picture"],
        "audio" if matches!(format, "mp3" | "ogg" | "oga" | "wav" | "m4a" | "flac" | "opus" | "aac") => vec!["skip", "clip"],
        "video" if matches!(format, "mp4" | "webm" | "mov" | "mkv") => vec!["skip", "clip"],
        "map" if matches!(format, "dd2vtt" | "uvtt") => vec!["skip", "map"],
        "archive" => vec!["skip", "open"],
        _ => vec!["skip"],
    }
}

/// The choices for this file: an archive found inside an archive cannot be opened again (depth 1).
pub fn allowed_item(it: &Item) -> Vec<&'static str> {
    allowed(&it.class, &it.format).into_iter().filter(|c| !(*c == "open" && it.parent_idx >= 0)).collect()
}

/// Every choice the dialog may ever know (the rest is rejected with a plain message).
pub fn known_choice(c: &str) -> bool {
    matches!(c, "skip" | "ai" | "open" | "structured" | "picture" | "clip" | "map")
}

/// The choice that applies: what the GM chose, else the default of the class (prose and notes: the AI, when it is set up).
pub fn effective(it: &Item, ai_ready: bool) -> String {
    if !it.choice.is_empty() && allowed_item(it).contains(&it.choice.as_str()) {
        return it.choice.clone();
    }
    if it.class == "prose" && ai_ready {
        return "ai".into();
    }
    // a note the AI can read is read by the AI when it is set up; tables and nd-world exports carry exact fields, so they stay without it
    if it.class == "structured" && it.format == "md" && ai_ready && allowed_item(it).contains(&"ai") {
        return "ai".into();
    }
    if matches!(it.class.as_str(), "structured" | "ndexport") && structured_supported(&it.format) {
        return "structured".into();
    }
    // pictures and clips are attached to the entity they match (what matches nothing is left in the archive: see `run`)
    match allowed_item(it).as_slice() {
        [_, "picture"] => return "picture".into(),
        [_, "clip"] => return "clip".into(),
        [_, "map"] => return "map".into(),
        _ => {}
    }
    "skip".into()
}

/// Why a file is skipped by default, when it is not obvious (shown in grey).
pub fn default_note(it: &Item, ai_ready: bool) -> String {
    match it.class.as_str() {
        "prose" if !ai_ready => "The AI is not set up (choose a model in Settings), so documents are skipped for now".into(),
        "structured" => "This kind of file is read without the AI in a later version".into(),
        "image" => "This kind of picture cannot be kept on an entity (jpg, png, gif, webp and avif can)".into(),
        "audio" => "This kind of clip cannot be attached (mp3, ogg, wav, m4a, flac, opus and aac can)".into(),
        "video" => "This kind of video cannot be attached (mp4, webm, mov and mkv can)".into(),
        "map" => "This kind of map cannot be imported (dd2vtt and uvtt can)".into(),
        "archive" if it.parent_idx >= 0 => "An archive inside an inner archive is not opened (one level only)".into(),
        "archive" => "An archive inside the archive: choose “open” to list it".into(),
        _ => String::new(),
    }
}

/// Folders with how much each holds (every ancestor counts a file once): `[{path, files, size, classes: {class: n}}]`, shortest paths first.
pub fn tree(items: &[Item]) -> Vec<Value> {
    let mut map: BTreeMap<String, (i64, i64, BTreeMap<String, i64>)> = BTreeMap::new();
    for it in items {
        let mut path = String::new();
        // the root ("") holds everything
        let e = map.entry(String::new()).or_default();
        e.0 += 1;
        e.1 += it.size;
        *e.2.entry(it.class.clone()).or_default() += 1;
        if it.folder.is_empty() {
            continue;
        }
        for part in it.folder.split('/') {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part);
            let e = map.entry(path.clone()).or_default();
            e.0 += 1;
            e.1 += it.size;
            *e.2.entry(it.class.clone()).or_default() += 1;
        }
    }
    let mut out: Vec<Value> = map.into_iter().map(|(p, (files, size, classes))| json!({"path": p, "files": files, "size": size, "classes": classes})).collect();
    out.sort_by(|a, b| a["path"].as_str().unwrap_or("").matches('/').count().cmp(&b["path"].as_str().unwrap_or("").matches('/').count()).then(a["path"].as_str().cmp(&b["path"].as_str())));
    out
}

/// Counts by class and by effective choice, and the bytes of what is chosen.
pub fn counts(items: &[Item], ai_ready: bool) -> Value {
    let mut by_class: BTreeMap<String, i64> = BTreeMap::new();
    let mut by_choice: BTreeMap<String, i64> = BTreeMap::new();
    let (mut bytes_chosen, mut flagged) = (0i64, 0i64);
    for it in items {
        *by_class.entry(it.class.clone()).or_default() += 1;
        let e = effective(it, ai_ready);
        if e != "skip" {
            bytes_chosen += it.size;
        }
        *by_choice.entry(e).or_default() += 1;
        if !it.warnings.is_empty() {
            flagged += 1;
        }
    }
    json!({"files": items.len(), "by_class": by_class, "by_choice": by_choice, "bytes_chosen": bytes_chosen, "with_warnings": flagged})
}

/// A guess at how many characters a document of this format holds, from its size and its packed size (the text is unknown before it is read).
pub fn guess_chars(it: &Item) -> f64 {
    let (size, packed) = (it.size as f64, it.packed as f64);
    match it.format.as_str() {
        "md" | "txt" => size,
        "html" => size / 3.0,
        "docx" | "odt" => packed.max(1.0) * 3.0,
        "pdf" => size / 100_000.0 * 1_800.0,
        "rtf" => size / 2.0,
        _ => size,
    }
}

/// What the AI part of this choice would cost, roughly: `{ai_files, chars, tokens_in, parts, est_seconds, est_is_rough: true, ...}`.
/// `window` and `think_room` are the model's (see `doc_import::job`); `part_seconds` is learned from earlier imports when there are any.
pub fn estimate(items: &[Item], ai_ready: bool, window: i64, think_room: i64, part_seconds: i64) -> Value {
    let per_part = chunk::part_tokens(window, think_room).max(1);
    let (mut files, mut chars, mut tokens, mut parts) = (0i64, 0f64, 0i64, 0i64);
    for it in items {
        if effective(it, ai_ready) != "ai" {
            continue;
        }
        files += 1;
        let c = guess_chars(it);
        chars += c;
        let t = (c / CHARS_PER_TOKEN).ceil() as i64;
        tokens += t;
        parts += (t + per_part - 1) / per_part.max(1);
        if t == 0 {
            parts += 1;
        }
    }
    let too_large = chars as usize > text::MAX_JOB_CHARS;
    json!({
        "ai_files": files, "chars": chars.round() as i64, "tokens_in": tokens, "parts": parts, "per_part_seconds": part_seconds, "est_seconds": parts * part_seconds, "est_is_rough": true,
        "too_large": too_large,
        "warning": if too_large { json!(format!("The AI part is too large for one import (about {} characters; the limit is {}). Choose fewer files and import the rest in another go.", chars.round() as i64, text::MAX_JOB_CHARS)) } else { Value::Null },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(idx: i64, path: &str, class: &str, format: &str, size: i64) -> Item {
        Item { idx, parent_idx: -1, path: path.into(), folder: path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default(), size, packed: size / 2, class: class.into(), format: format.into(), ..Default::default() }
    }

    #[test]
    fn choices_per_class_and_the_defaults() {
        assert_eq!(allowed("prose", "pdf"), vec!["skip", "ai"]);
        assert_eq!(allowed("structured", "md"), vec!["skip", "structured", "ai"]);
        assert_eq!(allowed("structured", "csv"), vec!["skip", "structured"]);
        assert_eq!(allowed("archive", "zip"), vec!["skip", "open"]);
        assert_eq!(allowed("image", "png"), vec!["skip", "picture"]);
        assert_eq!(allowed("image", "bmp"), vec!["skip"]);
        assert_eq!(allowed("audio", "mp3"), vec!["skip", "clip"]);
        assert_eq!(allowed("video", "mp4"), vec!["skip", "clip"]);
        assert_eq!(allowed("video", "avi"), vec!["skip"]);
        assert_eq!(allowed("map", "dd2vtt"), vec!["skip", "map"]);
        assert_eq!(allowed("map", "uvtt"), vec!["skip", "map"]);
        assert_eq!(allowed("map", "png"), vec!["skip"]);
        assert_eq!(effective(&it(3, "a.mp4", "video", "mp4", 1), true), "clip", "a video goes where it matches");
        let note = it(5, "n.md", "structured", "md", 10);
        assert_eq!(effective(&note, true), "ai", "a note is read by the AI when it is set up");
        assert_eq!(effective(&note, false), "structured", "and without it when the AI is not set up");
        assert_eq!(effective(&it(6, "t.csv", "structured", "csv", 10), true), "structured", "tables stay exact");
        assert_eq!(effective(&it(7, "x.json", "ndexport", "json", 10), true), "structured", "nd-world exports stay exact");
        assert_eq!(effective(&it(4, "a.dd2vtt", "map", "dd2vtt", 1), false), "map", "a map is imported unless skipped");
        let p = it(1, "a.md", "prose", "md", 100);
        assert_eq!(effective(&p, true), "ai");
        assert_eq!(effective(&p, false), "skip");
        let mut chosen = p.clone();
        chosen.choice = "skip".into();
        assert_eq!(effective(&chosen, true), "skip");
        // a choice the class does not allow is ignored
        let mut bad = it(2, "a.png", "image", "png", 1);
        bad.choice = "ai".into();
        assert_eq!(effective(&bad, true), "picture", "the default of a picture");
        assert!(known_choice("picture") && !known_choice("delete"));
        let mut nested = it(3, "inner.zip", "archive", "zip", 10);
        assert_eq!(allowed_item(&nested), vec!["skip", "open"]);
        nested.parent_idx = 0;
        assert_eq!(allowed_item(&nested), vec!["skip"], "an archive inside an archive inside the upload is not opened");
    }

    #[test]
    fn the_tree_aggregates_every_folder() {
        let items = vec![it(0, "Харбор/Мира.md", "prose", "md", 100), it(1, "Харбор/Доки/Пирс.md", "prose", "md", 50), it(2, "readme.txt", "prose", "txt", 10), it(3, "Харбор/map.png", "image", "png", 7)];
        let t = tree(&items);
        let find = |p: &str| t.iter().find(|f| f["path"] == p).unwrap_or_else(|| panic!("no {p}")).clone();
        assert_eq!((find("")["files"].as_i64(), find("")["size"].as_i64()), (Some(4), Some(167)));
        assert_eq!((find("Харбор")["files"].as_i64(), find("Харбор")["size"].as_i64()), (Some(3), Some(157)));
        assert_eq!(find("Харбор/Доки")["files"], 1);
        assert_eq!(find("Харбор")["classes"]["image"], 1);
        // shallow folders first
        assert_eq!(t[0]["path"], "");
    }

    #[test]
    fn counts_follow_the_effective_choice() {
        let mut a = it(0, "a.md", "prose", "md", 100);
        let b = it(1, "b.png", "image", "png", 5);
        let mut c = it(2, "c.docx", "prose", "docx", 1000);
        c.warnings.push("x".into());
        a.choice = "skip".into();
        let v = counts(&[a, b, c], true);
        assert_eq!(v["files"], 3);
        assert_eq!(v["by_class"]["prose"], 2);
        assert_eq!((v["by_choice"]["ai"].as_i64(), v["by_choice"]["skip"].as_i64(), v["by_choice"]["picture"].as_i64()), (Some(1), Some(1), Some(1)));
        assert_eq!(v["bytes_chosen"], 1005, "the picture is chosen by default too");
        assert_eq!(v["with_warnings"], 1);
    }

    #[test]
    fn the_estimate_is_rough_and_uses_the_default_when_no_history() {
        // 16K window, 1.5K think room: parts hold about 5,000 tokens
        let per = chunk::part_tokens(16_384, 1_500);
        assert!(per > 1000);
        let big = (per as f64 * 3.5 * 2.5) as i64; // two and a half parts of markdown
        let items = vec![it(0, "a.md", "prose", "md", big), it(1, "b.md", "prose", "md", 1000), it(2, "skip.png", "image", "png", 99)];
        let e = estimate(&items, true, 16_384, 1_500, DEFAULT_PART_SECONDS);
        assert_eq!(e["ai_files"], 2);
        assert_eq!(e["est_is_rough"], true);
        assert_eq!(e["parts"], 4, "three parts for the big file, one for the small");
        assert_eq!(e["est_seconds"], 4 * 120);
        assert_eq!(e["too_large"], false);
        assert!(e["warning"].is_null());
        // nothing for the AI when it is not set up
        let none = estimate(&items, false, 16_384, 1_500, 120);
        assert_eq!((none["ai_files"].as_i64(), none["parts"].as_i64()), (Some(0), Some(0)));
        // more than the job cap
        let huge = vec![it(0, "a.md", "prose", "md", 2_000_000)];
        let e = estimate(&huge, true, 16_384, 1_500, 120);
        assert_eq!(e["too_large"], true);
        assert!(e["warning"].as_str().unwrap().contains("too large for one import"));
    }

    #[test]
    fn format_guesses() {
        assert_eq!(guess_chars(&it(0, "a.md", "prose", "md", 100)), 100.0);
        assert_eq!(guess_chars(&it(0, "a.pdf", "prose", "pdf", 100_000)), 1800.0);
        assert_eq!(guess_chars(&it(0, "a.html", "prose", "html", 300)), 100.0);
        assert_eq!(guess_chars(&it(0, "a.rtf", "prose", "rtf", 300)), 150.0);
        assert_eq!(guess_chars(&it(0, "a.docx", "prose", "docx", 1000)), 1500.0);
    }
}
