//! What a destination receives: everything, everything but video and audio, or the database and text only. A file is judged by its type (its extension, in any
//! case), and everything in the recording folders counts as audio. The database and the list of what was left out are in every snapshot.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Content {
    #[default]
    All,
    NoAv,
    Data,
}

/// Text larger than this is not "text and small data" (map files are kept whatever their size).
const SMALL: u64 = 10 * 1024 * 1024;

const VIDEO_AUDIO: &[&str] = &[
    "mp4", "m4v", "webm", "mkv", "mov", "avi", "wmv", "flv", "mpg", "mpeg", "ts", "m2ts", "3gp", "3g2", "ogv", // video
    "mp3", "m4a", "m4b", "aac", "wav", "flac", "ogg", "oga", "opus", "wma", "amr", "aif", "aiff", "caf", "mka", "weba", "mid", "midi", // audio
];

const TEXT: &[&str] = &["json", "jsonl", "ndjson", "txt", "md", "markdown", "csv", "tsv", "yaml", "yml", "toml", "xml", "html", "htm", "css", "js", "vtt", "srt"];

/// Folders under `uploads/` that hold recordings, whatever their files are called.
const RECORDINGS: [&str; 2] = ["live", "session_audio"];

impl Content {
    /// "" is a destination saved before there was a choice.
    pub fn parse(s: &str) -> Option<Content> {
        match s {
            "" | "all" => Some(Content::All),
            "no_av" => Some(Content::NoAv),
            "data" => Some(Content::Data),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Content::All => "all",
            Content::NoAv => "no_av",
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
        if recording || VIDEO_AUDIO.contains(&ext.as_str()) {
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

pub fn omitted_of(manifest: &Value) -> Omitted {
    manifest["omitted"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0))).collect()).unwrap_or_default()
}

/// The path under one of the three roots that `key` (`uploads/a/b.png`) names; None for anything that is not a plain path below it.
pub fn below(key: &str) -> Option<(&str, &Path)> {
    let (root, rel) = key.split_once('/')?;
    let rel = Path::new(rel);
    (matches!(root, "uploads" | "maps" | "cartographer") && rel.components().all(|c| matches!(c, std::path::Component::Normal(_)))).then_some((root, rel))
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
/// made. What is left out is noted.
pub fn filtered_tree(content: Content, root: &str, from: &Path, to: &Path, omitted: &mut Omitted) -> std::io::Result<()> {
    crate::auto_backup::settings::make_dir(to)?;
    for (rel, size) in files(from, root == "uploads") {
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
            if e.kind() == std::io::ErrorKind::NotFound {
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
    fn a_tag_carries_the_choice() {
        for c in [Content::All, Content::NoAv, Content::Data] {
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
}
