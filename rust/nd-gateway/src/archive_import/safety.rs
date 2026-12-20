//! The safety rules for archives (docs/IMPORT_PLAN.md 2.2). An archive is UNTRUSTED input: nothing in it chooses a file name, a mode or a place on the
//! disk, no link is followed, nothing is opened by an outside program, and every size, count and time is capped *before* and *while* reading.
//!
//! * [`Limits`] holds the numbers (the shipped defaults are the plan's recommended values; changing them is the owner's decision OD-03);
//! * [`clean_path`] turns a decoded entry name into a safe relative path or refuses it (`..`, control characters, over-long);
//! * [`check_entry`] applies the per-file size caps and the zip-bomb ratio;
//! * [`Budget`] counts entries, files, declared and written bytes, the deadline and the cancel flag;
//! * [`copy_limited`] copies a member in 1 MiB steps and stops at the first limit it meets;
//! * [`create_member`] makes the one file a member is written to: `m<idx>.bin`, mode 0600, never overwritten;
//! * [`ArchiveReader`] is what a format (zip, 7z) implements.

pub const MIB: u64 = 1024 * 1024;

/// Every limit of an import. `Limits::default()` is the shipped default (the plan's recommended values, OD-03); [`Limits::from_env`] reads the one
/// documented override, `ND_ARCHIVE_MAX_MB`.
#[derive(Debug, Clone)]
pub struct Limits {
    /// the archive as uploaded (OD-03: 512 MiB)
    pub upload_bytes: u64,
    /// headers in an archive, folders included
    pub max_entries: usize,
    /// files an archive may hold (OD-03: 5,000)
    pub max_files: usize,
    /// what the headers say the archive unpacks to (OD-03: 2 GiB)
    pub max_declared_total: u64,
    /// what is really written, per batch (2 GiB)
    pub max_written_total: u64,
    /// per file: prose, structured text and JSON (the document importer's own limit)
    pub max_text_file: u64,
    pub max_image_file: u64,
    pub max_media_file: u64,
    pub max_map_file: u64,
    /// a nested archive
    pub max_nested_file: u64,
    /// unpacked / packed above this is "looks like a zip bomb" (OD-03: 200:1) ...
    pub ratio: u64,
    /// ... for members that unpack to more than this
    pub ratio_floor: u64,
    /// archives inside the upload that may be opened (OD-03: depth 1) and how many of them
    pub max_depth: u32,
    pub max_nested: usize,
    pub max_path_bytes: usize,
    pub max_component_bytes: usize,
    pub max_components: usize,
    pub list_secs: u64,
    pub extract_secs: u64,
    /// memory a 7z decoder may ask for, in KiB
    pub sevenz_memory_kb: usize,
    /// how long the upload and the extracted files wait for apply/discard (OD-06: 24 h)
    pub keep_secs: i64,
    /// the bytes read from the start of a member to classify it
    pub head_bytes: usize,
    /// 7z: heads are read only while the archive unpacks to no more than this (a solid block must be decoded to read any head)
    pub sevenz_heads_total: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            upload_bytes: 512 * MIB,
            max_entries: 20_000,
            max_files: 5_000,
            max_declared_total: 2048 * MIB,
            max_written_total: 2048 * MIB,
            max_text_file: 25 * MIB,
            max_image_file: 50 * MIB,
            max_media_file: 1024 * MIB,
            max_map_file: 50 * MIB,
            max_nested_file: 512 * MIB,
            ratio: 200,
            ratio_floor: MIB,
            max_depth: 1,
            max_nested: 20,
            max_path_bytes: 1024,
            max_component_bytes: 255,
            max_components: 32,
            list_secs: 60,
            extract_secs: 600,
            sevenz_memory_kb: 262_144,
            keep_secs: 24 * 3600,
            head_bytes: 8192,
            sevenz_heads_total: 128 * MIB,
        }
    }
}

impl Limits {
    pub fn from_env() -> Limits {
        let mut l = Limits::default();
        if let Some(mb) = std::env::var("ND_ARCHIVE_MAX_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|n| *n > 0) {
            l.upload_bytes = mb.saturating_mul(MIB);
        }
        l
    }

    /// The largest a member of this class may unpack to. Classes that are never extracted have no cap (they are never written).
    pub fn per_file(&self, class: &str) -> u64 {
        match class {
            "prose" | "structured" | "ndexport" => self.max_text_file,
            "image" => self.max_image_file,
            "audio" | "video" => self.max_media_file,
            "map" => self.max_map_file,
            "archive" => self.max_nested_file,
            _ => u64::MAX,
        }
    }
}

/// Why an archive (or an operation on it) is refused: the HTTP status and the plain message shown to the GM.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub message: String,
}

impl Refusal {
    pub fn new(status: u16, message: impl Into<String>) -> Refusal {
        Refusal { status, message: message.into() }
    }
}

/// The message for an archive that needs a password (OD-02: refused in this version).
pub const PASSWORD_MESSAGE: &str = "This archive is password-protected. This version cannot open those: extract it on your computer and upload a normal archive.";

