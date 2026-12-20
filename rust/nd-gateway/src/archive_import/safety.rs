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

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// One member of an archive as listed (nothing has been decompressed yet).
#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub idx: usize,
    /// the name as stored (zip: the bytes of the name; 7z/RAR5: UTF-8)
    pub raw_name: Vec<u8>,
    /// the decoded, cleaned relative path (for a refused entry: a printable form of what was there)
    pub path: String,
    pub size: u64,
    pub packed: u64,
    pub is_dir: bool,
    /// symlink, hard link, device, FIFO, anti-item, ...: listed, never extracted
    pub special: Option<&'static str>,
    pub encrypted: bool,
    pub method: String,
    /// the entry cannot be used, and why (unsafe path, bomb ratio, ...)
    pub refused: Option<String>,
    pub notes: Vec<String>,
    /// the same path as an earlier entry
    pub duplicate: bool,
    /// the same path as another entry apart from letter case
    pub case_collision: bool,
}

/// A decoded name made safe: `\` is a separator, a leading `/`, `\` or `C:` is stripped (with a note), `.` components are dropped, and a `..`
/// component, a NUL or other control character, a direction override or an over-long name refuses the entry (it is never "repaired").
pub fn clean_path(decoded: &str, l: &Limits) -> Result<(String, Vec<String>), &'static str> {
    if decoded.chars().any(|c| c.is_control() || ('\u{202a}'..='\u{202e}').contains(&c) || ('\u{2066}'..='\u{2069}').contains(&c)) {
        return Err("the name has control characters");
    }
    let mut notes = Vec::new();
    let mut s: String = decoded.replace('\\', "/");
    let mut b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        s = s[2..].to_string();
        notes.push("the drive letter was removed".to_string());
        b = s.as_bytes();
    }
    if b.first() == Some(&b'/') {
        s = s.trim_start_matches('/').to_string();
        notes.push("the leading slash was removed".to_string());
    }
    let mut parts: Vec<&str> = Vec::new();
    for c in s.split('/') {
        match c {
            "" | "." => {}
            ".." => return Err("the name goes up a folder (..)"),
            c => parts.push(c),
        }
    }
    if parts.is_empty() {
        return Err("the name is empty");
    }
    if parts.len() > l.max_components {
        return Err("the folders are nested too deep");
    }
    if parts.iter().any(|c| c.len() > l.max_component_bytes) {
        return Err("a name in the path is too long");
    }
    let joined = parts.join("/");
    if joined.len() > l.max_path_bytes {
        return Err("the path is too long");
    }
    Ok((joined, notes))
}

/// A printable form of a name that was refused, for the list: control characters shown as `?`, cut to 200 characters.
pub fn display_name(decoded: &str) -> String {
    decoded.chars().map(|c| if c.is_control() || ('\u{202a}'..='\u{202e}').contains(&c) || ('\u{2066}'..='\u{2069}').contains(&c) { '?' } else { c }).take(200).collect()
}

/// The ratio rule and the per-class size cap for one member. `class` is "" while it is not known yet (only the ratio and the largest cap apply).
pub fn check_entry(e: &Entry, l: &Limits, class: &str) -> Result<(), String> {
    if e.size > l.ratio_floor && e.size / e.packed.max(1) > l.ratio {
        return Err(format!("It unpacks to {} MB from {} KB, which looks like a zip bomb, so it is not opened", e.size.div_ceil(MIB), e.packed.div_ceil(1024).max(1)));
    }
    let cap = l.per_file(class);
    if e.size > cap {
        return Err(format!("It is {} MB; the limit for this kind of file is {} MB", e.size.div_ceil(MIB), cap / MIB));
    }
    Ok(())
}

/// What one run (listing or extraction) has used so far, and what it may still use.
pub struct Budget {
    pub limits: Limits,
    pub entries: usize,
    pub files: usize,
    pub declared: u64,
    pub written: u64,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
    /// where to look at free disk space while writing (None: not checked)
    pub disk_dir: Option<PathBuf>,
    /// called by the readers when one member is done (its idx and what came of it), so a caller can show progress and use the file at once
    pub on_member: Option<Box<dyn FnMut(usize, &Result<u64, String>)>>,
}

impl Budget {
    pub fn new(limits: Limits, secs: u64, cancel: Arc<AtomicBool>) -> Budget {
        Budget { limits, entries: 0, files: 0, declared: 0, written: 0, deadline: Instant::now() + Duration::from_secs(secs), cancel, disk_dir: None, on_member: None }
    }

    /// A copy of what a writer that outlives this borrow needs: the stop flag, the deadline and the disk folder (a library that writes through its own
    /// `Box<dyn Write>` cannot hold `&mut Budget`).
    pub fn guard(&self) -> Guard {
        Guard { cancel: self.cancel.clone(), deadline: self.deadline, disk_dir: self.disk_dir.clone() }
    }

    /// A reader finished a member.
    pub fn member_done(&mut self, idx: usize, result: &Result<u64, String>) {
        if let Some(f) = self.on_member.as_mut() {
            f(idx, result);
        }
    }

    pub fn with_disk(mut self, dir: &Path) -> Budget {
        self.disk_dir = Some(dir.to_path_buf());
        self
    }

    /// Time and cancel flag.
    pub fn check_alive(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Stopped".into());
        }
        if Instant::now() > self.deadline {
            return Err("Reading this archive took too long, so it was given up. Try a smaller archive.".into());
        }
        Ok(())
    }

    /// One more header (folders count too).
    pub fn charge_entry(&mut self) -> Result<(), String> {
        self.entries += 1;
        if self.entries > self.limits.max_entries {
            return Err(format!("This archive has more than {} entries, which is more than this version reads. Split it into smaller archives.", self.limits.max_entries));
        }
        Ok(())
    }

    /// One more file with the size its header declares.
    pub fn charge_file(&mut self, declared: u64) -> Result<(), String> {
        self.files += 1;
        if self.files > self.limits.max_files {
            return Err(format!("This archive holds more than {} files, which is more than one import takes. Split it into smaller archives.", self.limits.max_files));
        }
        self.declared = self.declared.saturating_add(declared);
        if self.declared > self.limits.max_declared_total {
            return Err(format!("This archive unpacks to more than {} GB, which is more than one import takes (it may also be a zip bomb).", self.limits.max_declared_total / (1024 * MIB)));
        }
        Ok(())
    }

    /// Bytes really written.
    pub fn charge_written(&mut self, n: u64) -> Result<(), String> {
        self.written = self.written.saturating_add(n);
        if self.written > self.limits.max_written_total {
            return Err(format!("More than {} GB were unpacked, which is the limit for one import, so it was stopped.", self.limits.max_written_total / (1024 * MIB)));
        }
        Ok(())
    }
}

/// The stop flag, deadline and disk folder of a budget, owned (see `Budget::guard`).
#[derive(Clone)]
pub struct Guard {
    cancel: Arc<AtomicBool>,
    deadline: Instant,
    disk_dir: Option<PathBuf>,
}

impl Guard {
    pub fn check_alive(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Stopped".into());
        }
        if Instant::now() > self.deadline {
            return Err("Reading this archive took too long, so it was given up. Try a smaller archive.".into());
        }
        Ok(())
    }

    pub fn disk_ok(&self, extra: u64) -> Result<(), String> {
        if let Some(dir) = &self.disk_dir {
            if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(dir)) {
                if free < extra.saturating_add(crate::disk::reserve_bytes()) {
                    return Err(format!("Not enough free disk space ({} MB free; {} MB are kept in reserve)", free / MIB, crate::disk::reserve_bytes() / MIB));
                }
            }
        }
        Ok(())
    }
}

/// Copy a member into `w`, 1 MiB at a time. Stops with a plain message when the member yields more than it declared (a lying header) or fewer, when
/// any budget is used up, when the cancel flag is set or the deadline has passed, and (every 64 MiB) when free disk space would fall below the reserve.
pub fn copy_limited(r: &mut dyn Read, w: &mut dyn Write, declared: u64, budget: &mut Budget) -> Result<u64, String> {
    let mut buf = vec![0u8; MIB as usize];
    let mut total = 0u64;
    let mut since_check = 0u64;
    loop {
        budget.check_alive()?;
        // read at most one byte past the declared size, to notice a header that lies
        let room = (declared.saturating_sub(total) + 1).min(buf.len() as u64) as usize;
        let n = match r.read(&mut buf[..room]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(format!("It could not be read from the archive ({e})")),
        };
        total += n as u64;
        if total > declared {
            return Err("It has more data than the archive says, so it was cut and refused".into());
        }
        budget.charge_written(n as u64)?;
        w.write_all(&buf[..n]).map_err(|e| format!("It could not be written ({e})"))?;
        since_check += n as u64;
        if since_check >= 64 * MIB {
            since_check = 0;
            disk_ok(budget, 0)?;
        }
    }
    if total != declared {
        return Err("It has less data than the archive says (the archive may be damaged)".into());
    }
    Ok(total)
}

/// Free space must stay above the reserve after `extra` more bytes.
pub fn disk_ok(budget: &Budget, extra: u64) -> Result<(), String> {
    if let Some(dir) = &budget.disk_dir {
        if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(dir)) {
            if free < extra.saturating_add(crate::disk::reserve_bytes()) {
                return Err(format!("Not enough free disk space ({} MB free; {} MB are kept in reserve)", free / MIB, crate::disk::reserve_bytes() / MIB));
            }
        }
    }
    Ok(())
}

/// Where member `idx` is written: `m<idx>.bin` inside the batch's private folder. The name never comes from the archive.
pub fn member_path(tmp: &Path, idx: usize) -> PathBuf {
    tmp.join(format!("m{idx}.bin"))
}

/// Create the member's file: new (never overwritten), mode 0600.
pub fn create_member(tmp: &Path, idx: usize) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(member_path(tmp, idx))
}

/// The result of extracting one member: the bytes written, or the plain reason it failed. A failed member never stops the others.
pub type Extracted = Vec<(usize, Result<u64, String>)>;

/// What a format implements. `extract` must read a solid archive in one pass.
pub trait ArchiveReader {
    /// Every member's header (names decoded and cleaned, flags set). Fails when the archive as a whole is refused.
    fn list(&mut self, budget: &mut Budget) -> Result<Vec<Entry>, Refusal>;
    /// The start of some members, for classification: (idx, bytes wanted). `f` is called once per member read.
    fn heads(&mut self, wanted: &[(usize, usize)], budget: &mut Budget, f: &mut dyn FnMut(usize, &[u8])) -> Result<(), Refusal>;
    /// The code page the names were read with (`utf8` unless the format has legacy names).
    fn encoding(&self) -> String {
        "utf8".into()
    }
    /// Write the wanted members to `m<idx>.bin` files in `tmp`.
    fn extract(&mut self, wanted: &[usize], tmp: &Path, budget: &mut Budget) -> Result<Extracted, Refusal>;
}

/// After listing: mark the same path twice (later ones are skipped) and paths that differ only by case.
pub fn mark_duplicates(entries: &mut [Entry]) {
    use std::collections::HashMap;
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut lower: HashMap<String, Vec<usize>> = HashMap::new();
    for i in 0..entries.len() {
        if entries[i].is_dir || entries[i].refused.is_some() {
            continue;
        }
        let p = entries[i].path.clone();
        if seen.contains_key(&p) {
            entries[i].duplicate = true;
            continue;
        }
        seen.insert(p.clone(), i);
        lower.entry(p.to_lowercase()).or_default().push(i);
    }
    for (_, v) in lower {
        if v.len() > 1 {
            for i in v {
                entries[i].case_collision = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l() -> Limits {
        Limits::default()
    }

    fn budget() -> Budget {
        Budget::new(l(), 600, Arc::new(AtomicBool::new(false)))
    }

    #[test]
    fn clean_path_refuses_dot_dot_and_control_chars() {
        for bad in ["a/../b", "..", "a\\..\\b", "a\0b", "../x", "x/..", "a\u{7}b", "a\u{202e}b.md", "a\nb"] {
            assert!(clean_path(bad, &l()).is_err(), "{bad:?} must be refused");
        }
        // a dot inside a name is fine
        assert_eq!(clean_path("a/..b/c.md", &l()).unwrap().0, "a/..b/c.md");
        assert_eq!(clean_path("a/./b", &l()).unwrap().0, "a/b");
    }

    #[test]
    fn clean_path_strips_absolute_and_drive() {
        let (p, notes) = clean_path("/etc/x", &l()).unwrap();
        assert_eq!(p, "etc/x");
        assert!(notes.iter().any(|n| n.contains("slash")));
        let (p, notes) = clean_path("C:\\x\\y", &l()).unwrap();
        assert_eq!(p, "x/y");
        assert!(notes.iter().any(|n| n.contains("drive")));
        assert_eq!(clean_path("\\\\server\\share\\f.md", &l()).unwrap().0, "server/share/f.md");
        assert_eq!(clean_path("Папка\\Файл.md", &l()).unwrap().0, "Папка/Файл.md");
        assert!(clean_path("/", &l()).is_err());
    }

    #[test]
    fn overlong_paths_are_refused() {
        assert!(clean_path(&"a".repeat(1025), &l()).is_err());
        assert!(clean_path(&"a".repeat(256), &l()).is_err());
        assert!(clean_path(&"a".repeat(255), &l()).is_ok());
        let deep = vec!["d"; 33].join("/");
        assert!(clean_path(&deep, &l()).is_err());
        assert!(clean_path(&vec!["d"; 32].join("/"), &l()).is_ok());
        // 5 components of 250 bytes pass the per-name rule but not the 1,024-byte total
        assert!(clean_path(&vec!["a".repeat(250); 5].join("/"), &l()).is_err());
    }

    #[test]
    fn ratio_rule_flags_a_bomb_but_not_text() {
        let mk = |size: u64, packed: u64| Entry { size, packed, ..Default::default() };
        assert!(check_entry(&mk(1024 * MIB, MIB), &l(), "").is_err());
        assert!(check_entry(&mk(20 * MIB, 2 * MIB), &l(), "").is_ok());
        assert!(check_entry(&mk(900 * 1024, 1024), &l(), "").is_ok(), "under 1 MiB the ratio is not checked");
        assert!(check_entry(&mk(300 * MIB, 1024), &l(), "").is_err());
        let msg = check_entry(&mk(300 * MIB, 1024), &l(), "").unwrap_err();
        assert!(msg.contains("zip bomb"), "{msg}");
        // the per-class caps
        assert!(check_entry(&mk(26 * MIB, 26 * MIB), &l(), "prose").is_err());
        assert!(check_entry(&mk(25 * MIB, 25 * MIB), &l(), "prose").is_ok());
        assert!(check_entry(&mk(51 * MIB, 51 * MIB), &l(), "image").is_err());
        assert!(check_entry(&mk(600 * MIB, 600 * MIB), &l(), "audio").is_ok());
        assert!(check_entry(&mk(600 * MIB, 600 * MIB), &l(), "archive").is_err());
    }

    #[test]
    fn copy_limited_stops_at_the_declared_size() {
        let mut b = budget();
        let mut out = Vec::new();
        let data = vec![7u8; 5000];
        // header says 100 bytes, the member yields 5000
        let e = copy_limited(&mut data.as_slice(), &mut out, 100, &mut b).unwrap_err();
        assert!(e.contains("more data than the archive says"), "{e}");
        assert!(out.len() <= 101, "nothing past the declared size is written");
        // exact
        let mut out = Vec::new();
        assert_eq!(copy_limited(&mut data.as_slice(), &mut out, 5000, &mut b).unwrap(), 5000);
        // less than declared
        let e = copy_limited(&mut data.as_slice(), &mut Vec::new(), 6000, &mut b).unwrap_err();
        assert!(e.contains("less data"), "{e}");
    }

    #[test]
    fn budget_refuses_past_totals() {
        let mut lim = l();
        lim.max_entries = 3;
        lim.max_files = 2;
        lim.max_declared_total = 100;
        lim.max_written_total = 10;
        let mut b = Budget::new(lim, 600, Arc::new(AtomicBool::new(false)));
        for _ in 0..3 {
            b.charge_entry().unwrap();
        }
        assert!(b.charge_entry().unwrap_err().contains("more than 3 entries"));
        b.charge_file(60).unwrap();
        assert!(b.charge_file(60).unwrap_err().contains("unpacks to more than"), "declared total");
        let mut lim = l();
        lim.max_files = 1;
        let mut b = Budget::new(lim, 600, Arc::new(AtomicBool::new(false)));
        b.charge_file(1).unwrap();
        assert!(b.charge_file(1).unwrap_err().contains("more than 1 files"));
        let mut lim = l();
        lim.max_written_total = 10;
        let mut b = Budget::new(lim, 600, Arc::new(AtomicBool::new(false)));
        b.charge_written(10).unwrap();
        assert!(b.charge_written(1).is_err());
    }

    #[test]
    fn budget_honours_cancel_and_deadline() {
        let cancel = Arc::new(AtomicBool::new(false));
        let b = Budget::new(l(), 600, cancel.clone());
        assert!(b.check_alive().is_ok());
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(b.check_alive().unwrap_err(), "Stopped");
        let b = Budget::new(l(), 0, Arc::new(AtomicBool::new(false)));
        std::thread::sleep(Duration::from_millis(5));
        assert!(b.check_alive().unwrap_err().contains("too long"));
    }

    #[test]
    fn member_files_are_0600_and_never_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let f = create_member(d.path(), 7).unwrap();
        drop(f);
        let p = member_path(d.path(), 7);
        assert_eq!(p.file_name().unwrap(), "m7.bin");
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(create_member(d.path(), 7).is_err(), "a second create must fail, not truncate");
    }

    #[test]
    fn duplicates_and_case_collisions_are_marked() {
        let mk = |p: &str| Entry { path: p.into(), ..Default::default() };
        let mut v = vec![mk("a/Mira.md"), mk("a/Mira.md"), mk("a/mira.md"), mk("b.md")];
        mark_duplicates(&mut v);
        assert!(!v[0].duplicate && v[1].duplicate && !v[2].duplicate && !v[3].duplicate);
        assert!(v[0].case_collision && v[2].case_collision && !v[3].case_collision);
    }

    #[test]
    fn copy_limited_stops_on_cancel_and_on_the_written_total() {
        let cancel = Arc::new(AtomicBool::new(true));
        let mut b = Budget::new(l(), 600, cancel);
        assert_eq!(copy_limited(&mut [1u8, 2, 3].as_slice(), &mut Vec::new(), 3, &mut b).unwrap_err(), "Stopped");
        let mut lim = l();
        lim.max_written_total = 100;
        let mut b = Budget::new(lim, 600, Arc::new(AtomicBool::new(false)));
        let data = vec![0u8; 80];
        copy_limited(&mut data.as_slice(), &mut Vec::new(), 80, &mut b).unwrap();
        let e = copy_limited(&mut data.as_slice(), &mut Vec::new(), 80, &mut b).unwrap_err();
        assert!(e.contains("were unpacked"), "{e}");
    }

    #[test]
    fn disk_guard_trips_when_the_reserve_is_huge() {
        let d = tempfile::tempdir().unwrap();
        let b = Budget::new(l(), 600, Arc::new(AtomicBool::new(false))).with_disk(d.path());
        assert!(disk_ok(&b, 0).is_ok());
        assert!(disk_ok(&b, u64::MAX / 2).unwrap_err().contains("free disk space"));
    }
}
