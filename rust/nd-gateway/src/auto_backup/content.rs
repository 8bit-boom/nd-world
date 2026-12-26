//! What a destination receives: everything, everything but video and audio, only video and audio (the other half, for a second place), or the database and text only. A file is judged by its type (its extension, in any
//! case), and everything in the recording folders counts as audio. The database and the list of what was left out are in every snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Content {
    #[default]
    All,
    NoAv,
    /// video, audio and recordings: exactly what `NoAv` leaves out
    Av,
    Data,
}

/// Text larger than this is not "text and small data" (map files are kept whatever their size).
const SMALL: u64 = 10 * 1024 * 1024;

const VIDEO_AUDIO: &[&str] = &[
    "mp4", "m4v", "webm", "mkv", "mov", "avi", "wmv", "flv", "mpg", "mpeg", "ts", "m2ts", "3gp", "3g2", "ogv", // video
    "mp3", "m4a", "m4b", "aac", "wav", "flac", "ogg", "oga", "opus", "wma", "amr", "aif", "aiff", "caf", "mka", "weba", "mid", "midi", // audio
];

const TEXT: &[&str] = &["json", "jsonl", "ndjson", "txt", "md", "markdown", "csv", "tsv", "yaml", "yml", "toml", "xml", "html", "htm", "css", "js", "vtt", "srt"];

/// The folder under `uploads/` for AI model files uploaded to be imported. Automatic backups never take it: a model is gigabytes and can be downloaded again.
pub const MODELS: &str = "ollama_models";

/// Whether `rel` (below `uploads/`) is such a model file.
pub fn model_file(root: &str, rel: &Path) -> bool {
    root == "uploads" && rel.starts_with(MODELS)
}

/// Folders under `uploads/` that hold recordings, whatever their files are called.
const RECORDINGS: [&str; 2] = ["live", "session_audio"];

impl Content {
    /// "" is a destination saved before there was a choice.
    pub fn parse(s: &str) -> Option<Content> {
        match s {
            "" | "all" => Some(Content::All),
            "no_av" => Some(Content::NoAv),
            "av" => Some(Content::Av),
            "data" => Some(Content::Data),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Content::All => "all",
            Content::NoAv => "no_av",
            Content::Av => "av",
            Content::Data => "data",
        }
    }

    /// The snapshot tag: each choice is a series of its own, so that keeping the last N of one never removes another's.
    pub fn tag(self, base: &str) -> String {
        match self {
            Content::All => base.to_string(),
            _ => format!("{base}.{}", self.key()),
        }
    }

    /// (the tag without the choice, the choice)
    pub fn of_tag(tag: &str) -> (&str, Content) {
        match tag.rsplit_once('.').and_then(|(base, c)| Content::parse(c).filter(|c| *c != Content::All).map(|c| (base, c))) {
            Some(found) => found,
            None => (tag, Content::All),
        }
    }

    /// Whether the file `rel` of the folder `root` (uploads, maps, cartographer) goes to such a destination.
    pub fn keeps(self, root: &str, rel: &Path, size: u64) -> bool {
        if self == Content::All {
            return true;
        }
        let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let text = TEXT.contains(&ext.as_str());
        let first = rel.components().next().and_then(|c| c.as_os_str().to_str()).unwrap_or("");
        let recording = root == "uploads" && RECORDINGS.iter().any(|r| r.eq_ignore_ascii_case(first)) && !text;
        let audio_or_video = recording || VIDEO_AUDIO.contains(&ext.as_str());
        if self == Content::Av {
            return audio_or_video;
        }
        if audio_or_video {
            return false;
        }
        self == Content::NoAv || (text && (root == "maps" || size <= SMALL))
    }
}

/// What was left out: `root/rel` -> size.
pub type Omitted = BTreeMap<String, u64>;

pub fn manifest_fields(manifest: &mut Value, content: Content, omitted: &Omitted) {
    if content == Content::All {
        return;
    }
    manifest["content"] = json!(content.key());
    manifest["omitted"] = json!(omitted);
}

/// Notes the previews a snapshot does without: how many, and which (paths under `uploads/`).
pub fn note_previews(manifest: &mut Value, previews: &BTreeSet<PathBuf>) {
    if !previews.is_empty() {
        manifest["previews_left_out"] = json!(previews.len());
        manifest["previews_left"] = json!(previews.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>());
    }
}

/// What a copy of `dir` silently does without: symbolic links, other special files, and folders that cannot be read (paths relative to `dir`).
pub fn skipped(dir: &Path, skip_work: bool) -> Vec<String> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    let name_of = |p: &Path| p.strip_prefix(dir).unwrap_or(p).to_string_lossy().to_string();
    while let Some(at) = stack.pop() {
        let entries = match std::fs::read_dir(&at) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                out.push(name_of(&at));
                continue;
            }
        };
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if skip_work && (name.starts_with('.') || name == "_chunks" || name == "_gateway") {
                continue;
            }
            match e.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(e.path()),
                Ok(kind) if kind.is_file() => {}
                _ => out.push(name_of(&e.path())),
            }
        }
    }
    out.sort();
    out
}

pub fn omitted_of(manifest: &Value) -> Omitted {
    manifest["omitted"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0))).collect()).unwrap_or_default()
}

/// The path under one of the three roots that `key` (`uploads/a/b.png`) names; None for anything that is not a plain path below it.
pub fn below(key: &str) -> Option<(&str, &Path)> {
    let (root, rel) = key.split_once('/')?;
    let rel = Path::new(rel);
    (matches!(root, "uploads" | "maps" | "cartographer") && rel.components().all(|c| matches!(c, std::path::Component::Normal(_)))).then_some((root, rel))
}

/// Previews the app makes itself from a picture (`imaging`): the grid thumbnail and the lightbox's display copy, and the longest side each can have.
const PREVIEWS: [(&str, u32); 2] = [("_thumb", 440), ("_display", 2560)];

/// Pictures a preview can be made again from. Not AVIF: what this server can decode it with loses transparency.
const ORIGINALS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];

fn lower_ext(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// The size of an AVIF or WebP picture, from its header alone.
fn size_of(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(64 * 1024).read_to_end(&mut head).ok()?;
    if head.starts_with(b"RIFF") {
        return image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok();
    }
    // AVIF: every `ispe` box says the size of a picture in the file
    let number = |at: usize| head.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    head.windows(4).enumerate().filter(|(_, w)| *w == b"ispe").filter_map(|(i, _)| Some((number(i + 8)?, number(i + 12)?))).max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
}

/// Whether `size` is exactly what this app makes of the picture `original` for a preview of at most `max`: upright, or (made by an earlier version) as stored.
fn made_from(original: &Path, size: (u32, u32), max: u32, thumbnail: bool) -> bool {
    let Ok((w, h)) = image::image_dimensions(original) else { return false };
    [(w, h), (h, w)].into_iter().any(|(w, h)| match crate::imaging::thumbnail_size(w, h, max) {
        Some(small) => small == size,
        // a thumbnail of a small picture keeps its size; no display copy is made of one
        None => thumbnail && (w, h) == size,
    })
}

/// Which of `files` (below `dir`) are previews that can be made again: named `..._thumb` or `..._display`, AVIF or WebP, exactly the size this app makes such
/// a preview of the picture beside it, which is not an AVIF. Anything else of that name is somebody's own file.
pub fn previews(dir: &Path, files: &[(PathBuf, u64)]) -> BTreeSet<PathBuf> {
    let stem = |p: &Path| p.file_stem().and_then(|s| s.to_str()).map(str::to_string);
    let is_preview_name = |s: &str| PREVIEWS.iter().any(|(suffix, _)| s.ends_with(suffix));
    // (folder and name without ending) -> the pictures of that name
    let mut originals: BTreeMap<PathBuf, Vec<&PathBuf>> = BTreeMap::new();
    let mut avif: BTreeSet<PathBuf> = BTreeSet::new();
    for (rel, _) in files {
        let ext = lower_ext(rel);
        if stem(rel).is_none_or(|s| is_preview_name(&s)) {
            continue;
        }
        if ext == "avif" {
            avif.insert(rel.with_extension(""));
        } else if ORIGINALS.contains(&ext.as_str()) {
            originals.entry(rel.with_extension("")).or_default().push(rel);
        }
    }
    files
        .iter()
        .filter(|(rel, _)| {
            if !matches!(lower_ext(rel).as_str(), "avif" | "webp") {
                return false;
            }
            let Some(name) = stem(rel) else { return false };
            PREVIEWS.iter().any(|(suffix, max)| {
                let Some(base) = name.strip_suffix(suffix) else { return false };
                // no display copy is made of a GIF
                let base = rel.with_file_name(base);
                let Some(made_of) = originals.get(&base).filter(|_| !avif.contains(&base)) else { return false };
                let Some(size) = size_of(&dir.join(rel)) else { return false };
                // no display copy is made of a GIF
                made_of.iter().filter(|o| *suffix == "_thumb" || lower_ext(o) != "gif").any(|o| made_from(&dir.join(o), size, *max, *suffix == "_thumb"))
            })
        })
        .map(|(rel, _)| rel.clone())
        .collect()
}

/// The plain files below `dir`, as (path relative to it, size). `skip_work` leaves out the upload folder's own work files.
pub fn files(dir: &Path, skip_work: bool) -> Vec<(PathBuf, u64)> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for e in std::fs::read_dir(&at).into_iter().flatten().flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if skip_work && (name.starts_with('.') || name == "_chunks" || name == "_gateway") {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                stack.push(e.path());
            } else if meta.is_file() {
                if let Ok(rel) = e.path().strip_prefix(dir) {
                    out.push((rel.to_path_buf(), meta.len()));
                }
            }
        }
    }
    out
}

/// Makes `to` hold the files of `from` (the folder `root`) that such a destination receives: hard links, or copies with the same time where a link cannot be
/// made. What the choice leaves out is noted. The files of `previews` (see `previews`) are left out without a note: they are made again, so their lack does not
/// make a backup partial.
pub fn filtered_tree(content: Content, root: &str, from: &Path, to: &Path, previews: &BTreeSet<PathBuf>, omitted: &mut Omitted) -> std::io::Result<()> {
    crate::auto_backup::settings::make_dir(to)?;
    for (rel, size) in files(from, root == "uploads") {
        if previews.contains(&rel) || model_file(root, &rel) {
            continue;
        }
        if !content.keeps(root, &rel, size) {
            if let Some(rel) = rel.to_str() {
                omitted.insert(format!("{root}/{rel}"), size);
            }
            continue;
        }
        let (source, target) = (from.join(&rel), to.join(&rel));
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let done = std::fs::hard_link(&source, &target).or_else(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                // never copied over: it may be a link to the source itself, which writing would empty
                std::fs::remove_file(&target)?;
                if std::fs::hard_link(&source, &target).is_ok() {
                    return Ok(());
                }
            } else if e.kind() == std::io::ErrorKind::NotFound {
                return Err(e);
            }
            std::fs::copy(&source, &target)?;
            let time = std::fs::metadata(&source)?.modified()?;
            std::fs::File::options().write(true).open(&target)?.set_modified(time)
        });
        match done {
            // deleted meanwhile
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            other => other?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_judged_by_type_in_any_case_and_recordings_are_audio() {
        let keeps = |c: Content, root: &str, rel: &str| c.keeps(root, Path::new(rel), 100);
        for av in ["audio/a.MP3", "video/b.WebM", "session_media/3/c.mov", "live/3/r1/000001.webm", "live/3/r1/000002.bin", "Session_Audio/_jobs/x", "page_docs/y.M4A"] {
            assert!(!keeps(Content::NoAv, "uploads", av) && !keeps(Content::Data, "uploads", av), "{av}");
            assert!(keeps(Content::All, "uploads", av));
        }
        for other in ["portraits/a.PNG", "session_media/3/d.jpg", "books/e.pdf", "f", "schematics/g.svg"] {
            assert!(keeps(Content::NoAv, "uploads", other) && !keeps(Content::Data, "uploads", other), "{other}");
        }
        for text in ["schematics/h.HTML", "notes.md", "live/3/r1/meta.json", "themes/1/i.css"] {
            assert!(keeps(Content::NoAv, "uploads", text) && keeps(Content::Data, "uploads", text), "{text}");
        }
        assert!(!Content::Data.keeps("uploads", Path::new("big.txt"), SMALL + 1));
        assert!(Content::Data.keeps("maps", Path::new("big.json"), SMALL + 1));
    }

    #[test]
    fn no_av_and_av_share_every_file_between_them() {
        let names = ["a.mp3", "a.MP4", "a.png", "a.json", "a.pdf", "a", "a.webm", "a.bin", "a.txt", "a.flac", "a.svg"];
        let folders = ["", "audio/", "live/1/r/", "session_audio/_jobs/", "session_media/2/", "a/b/c/"];
        for root in ["uploads", "maps", "cartographer"] {
            for folder in folders {
                for name in names {
                    for size in [1, SMALL + 1] {
                        let p = PathBuf::from(format!("{folder}{name}"));
                        assert!(Content::NoAv.keeps(root, &p, size) != Content::Av.keeps(root, &p, size), "{root}/{folder}{name}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_tag_carries_the_choice() {
        for c in [Content::All, Content::NoAv, Content::Av, Content::Data] {
            for base in ["full", "world-3-old-town"] {
                assert_eq!(Content::of_tag(&c.tag(base)), (base, c));
            }
        }
        assert_eq!(Content::of_tag("world-3-a.all"), ("world-3-a.all", Content::All));
    }

    #[test]
    fn only_paths_below_the_three_folders_are_followed() {
        assert_eq!(below("uploads/a/b.png"), Some(("uploads", Path::new("a/b.png"))));
        for bad in ["uploads/../world.db", "uploads//etc/passwd", "secrets/a", "uploads", "maps/./../x"] {
            assert_eq!(below(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_link_that_is_already_there_is_not_copied_into_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("a.bin"), b"the only copy").unwrap();
        std::fs::hard_link(from.join("a.bin"), to.join("a.bin")).unwrap();
        filtered_tree(Content::All, "uploads", &from, &to, &Default::default(), &mut Omitted::new()).unwrap();
        assert_eq!(std::fs::read(from.join("a.bin")).unwrap(), b"the only copy");
        assert_eq!(std::fs::read(to.join("a.bin")).unwrap(), b"the only copy");
    }

    #[test]
    fn only_a_preview_that_can_be_made_again_counts_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let webp = |name: &str, w: u32, h: u32| {
            std::fs::write(dir.path().join(name), webp::Encoder::from_rgb(&vec![7; (w * h * 3) as usize], w, h).encode_lossless().to_vec()).unwrap();
        };
        let picture = |name: &str, w: u32, h: u32| image::DynamicImage::new_rgb8(w, h).save(dir.path().join(name)).unwrap();
        picture("a.png", 3000, 30);
        picture("g.gif", 100, 20);
        picture("small.jpg", 80, 40);
        picture("own.jpg", 900, 900);
        webp("a_thumb.webp", 440, 4);
        webp("a_display.webp", 2560, 26);
        webp("g_thumb.webp", 100, 20);
        webp("g_display.webp", 100, 20);
        webp("small_thumb.webp", 80, 40);
        // somebody's own files that are only named like previews
        webp("own_thumb.webp", 300, 200);
        webp("own_display.webp", 900, 900);
        webp("lost_thumb.webp", 20, 20);
        // a preview of an AVIF cannot be made again with its transparency
        image::DynamicImage::new_rgba8(60, 60).save_with_format(dir.path().join("clear.avif"), image::ImageFormat::Avif).unwrap();
        webp("clear_thumb.webp", 60, 60);
        let found: Vec<String> = previews(dir.path(), &files(dir.path(), false)).iter().map(|p| p.to_string_lossy().to_string()).collect();
        assert_eq!(found, ["a_display.webp", "a_thumb.webp", "g_thumb.webp", "small_thumb.webp"]);
    }
}
