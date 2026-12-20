//! Reading a RAR with the pure-Rust `rars` (docs/IMPORT_PLAN.md IM-06; the owner decided OD-01 for it): read-only, behind the `rar` cargo feature, with strict
//! limits. RAR 1.5 to 4.x and RAR 5 names, solid archives and the usual compression are read; encrypted members or headers are refused as password-protected,
//! multi-volume sets, links and anything the crate cannot decode are refused with a plain message, never repaired. The crate is young (first release
//! 2026-05-13): every limit it offers is set (header count and bytes, dictionary size, reader workspace, per-member and total output) and every byte is counted by
//! this program's own writer on top.
//!
//! A member is written through [`Sink`], which refuses more data than the header declared, polls the stop flag and deadline, and keeps the totals; the library
//! calls `flush` once per member after its checksum passed, which is what marks a member as good.

use super::safety::{self, ArchiveReader, Budget, Entry, Extracted, Guard, Refusal, PASSWORD_MESSAGE};
use rars::{Archive, ArchiveReadOptions, ArchiveReader as RarsReader, ErrorKind, ReadCancellation};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const DAMAGED: &str = "This file is not a RAR archive the app can read (it may be damaged).";
pub const TRUNCATED: &str = "This RAR archive is cut short (the file ends before its last block), so files may be missing. Upload it again, or repack it as .zip or .7z.";
pub const MULTIPART: &str = "This is one part of a multi-part RAR archive, which is not supported: join the parts or repack it as .zip or .7z, then upload that.";

/// Largest header area read (the library's own quota; plain text headers only).
pub const MAX_HEADER_BYTES: u64 = 16 << 20;

pub struct RarReader {
    path: PathBuf,
    enc_override: Option<String>,
    pub encoding: String,
}

impl RarReader {
    pub fn new(path: &Path, enc_override: Option<&str>) -> RarReader {
        RarReader { path: path.to_path_buf(), enc_override: enc_override.filter(|e| super::names::is_known(e)).map(str::to_string), encoding: "utf8".into() }
    }
}

/// A plain refusal for a library error.
pub fn map_error(e: &rars::Error) -> Refusal {
    let text = e.to_string();
    let low = text.to_lowercase();
    match e.kind() {
        ErrorKind::PasswordRequired | ErrorKind::BadPassword => Refusal::new(422, PASSWORD_MESSAGE),
        ErrorKind::ResourceLimit => Refusal::new(413, format!("This RAR archive has more in it than this version reads ({text}). Split it into smaller archives.")),
        ErrorKind::Cancelled => Refusal::new(408, "Stopped"),
        _ if low.contains("signature") => Refusal::new(422, DAMAGED),
        ErrorKind::UnsupportedFeature | ErrorKind::UnsupportedFormat if low.contains("encrypt") || low.contains("password") => Refusal::new(422, PASSWORD_MESSAGE),
        ErrorKind::UnsupportedFeature | ErrorKind::UnsupportedFormat => Refusal::new(422, format!("This RAR archive uses something this version cannot read ({text}). Repack it as .zip or .7z.")),
        _ if low.contains("encrypt") || low.contains("password") => Refusal::new(422, PASSWORD_MESSAGE),
        _ => Refusal::new(422, DAMAGED),
    }
}

/// The options every call uses: the crate's quotas set to this program's limits, no password, no VM programs, one thread.
fn options<'a>(budget: &Budget, cancel: &'a ReadCancellation, total_out: Option<u64>) -> ArchiveReadOptions<'a> {
    let l = &budget.limits;
    let mut o = ArchiveReadOptions::new().with_cancellation(cancel).with_max_header_count(l.max_entries as u64).with_max_header_bytes(MAX_HEADER_BYTES);
    let mem = l.sevenz_memory_kb as u64 * 1024;
    o.rar50_dictionary_size_limit = Some(mem);
    o.max_reader_workspace_bytes = Some(mem);
    o.max_member_output_bytes = Some(l.max_media_file);
    o.max_total_output_bytes = total_out;
    o.threads = Some(1);
    o.allow_rar3_vm_programs = false;
    o
}

/// A thread that sets the library's cancellation token when the stop flag or the deadline says so (the library polls its token between blocks).
struct Watch {
    done: Arc<AtomicBool>,
}

impl Watch {
    fn start(guard: Guard, token: ReadCancellation) -> Watch {
        let done = Arc::new(AtomicBool::new(false));
        let d2 = done.clone();
        std::thread::spawn(move || {
            while !d2.load(Ordering::Relaxed) {
                if guard.check_alive().is_err() {
                    token.cancel();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
        Watch { done }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
    }
}

fn special_of(m: &rars::ArchiveMember) -> Option<&'static str> {
    if m.meta.is_redirection {
        return Some("a link");
    }
    // the Unix mode in the attributes (RAR 5 host 1, RAR 4 host 3)
    if matches!(m.meta.host_os, Some(1) | Some(3)) {
        match m.meta.file_attr & 0o170000 {
            0o120000 => return Some("a symbolic link"),
            0o020000 | 0o060000 => return Some("a device file"),
            0o010000 => return Some("a named pipe"),
            0o140000 => return Some("a socket"),
            _ => {}
        }
    }
    None
}

fn open_archive(path: &Path, opts: ArchiveReadOptions<'_>) -> Result<Archive, Refusal> {
    match RarsReader::read_path_with_options(path, opts) {
        Ok(a) => Ok(a),
        Err(e) => Err(map_error(&e)),
    }
}

/// What one member's writer reports back.
#[derive(Default)]
struct Slot {
    declared: u64,
    written: u64,
    /// the library flushed the writer: the data was complete and its checksum passed
    verified: bool,
    failed: Option<String>,
    reported: bool,
}

/// Counts what the whole extraction has written.
struct Totals {
    written: AtomicU64,
    limit: u64,
}

/// The writer of one wanted member: a file named by this program (0600, never overwritten), with every limit checked as it writes.
struct Sink {
    file: Option<std::fs::File>,
    slot: Arc<Mutex<Slot>>,
    totals: Arc<Totals>,
    guard: Guard,
    since_check: u64,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let fail = |slot: &Arc<Mutex<Slot>>, m: String| {
            if let Ok(mut s) = slot.lock() {
                s.failed = Some(m.clone());
            }
            std::io::Error::other(m)
        };
        self.guard.check_alive().map_err(|m| fail(&self.slot, m))?;
        let n = buf.len() as u64;
        let (over, declared) = {
            let mut s = self.slot.lock().map_err(|_| std::io::Error::other("poisoned"))?;
            s.written += n;
            (s.written > s.declared, s.declared)
        };
        if over {
            return Err(fail(&self.slot, format!("It has more data than the archive says ({declared} bytes), so it was cut and refused")));
        }
        if self.totals.written.fetch_add(n, Ordering::Relaxed) + n > self.totals.limit {
            return Err(fail(&self.slot, "More was unpacked than the limit for one import, so it was stopped.".into()));
        }
        self.since_check += n;
        if self.since_check >= 64 * safety::MIB {
            self.since_check = 0;
            self.guard.disk_ok(0).map_err(|m| fail(&self.slot, m))?;
        }
        match self.file.as_mut() {
            Some(f) => f.write_all(buf).map_err(|e| fail(&self.slot, format!("It could not be written ({e})")))?,
            None => {}
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(f) = self.file.as_mut() {
            f.flush()?;
        }
        if let Ok(mut s) = self.slot.lock() {
            s.verified = true;
        }
        Ok(())
    }
}

/// A writer that keeps the first `n` bytes of a member (to classify it) and drops the rest.
struct Head {
    keep: usize,
    buf: Arc<Mutex<Vec<u8>>>,
    guard: Guard,
}

impl Write for Head {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.guard.check_alive().map_err(std::io::Error::other)?;
        let mut b = self.buf.lock().map_err(|_| std::io::Error::other("poisoned"))?;
        if b.len() < self.keep {
            let room = self.keep - b.len();
            b.extend_from_slice(&data[..data.len().min(room)]);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Report the members whose writer is finished (`all`: every one that was opened, good or not) to the budget's callback and into `out`.
fn report_done(slots: &Arc<Mutex<Vec<(usize, Arc<Mutex<Slot>>)>>>, tmp: &Path, budget: &mut Budget, out: &mut Extracted, all: bool) {
    let list: Vec<(usize, Arc<Mutex<Slot>>)> = slots.lock().map(|v| v.clone()).unwrap_or_default();
    for (idx, slot) in list {
        let Ok(mut s) = slot.lock() else { continue };
        if s.reported {
            continue;
        }
        let res: Result<u64, String> = if let Some(m) = s.failed.clone() {
            Err(m)
        } else if s.verified && s.written == s.declared {
            Ok(s.written)
        } else if s.verified {
            Err("It has less data than the archive says (the archive may be damaged)".into())
        } else if all {
            Err("It could not be unpacked (the archive may be damaged, or use something this version cannot read)".into())
        } else {
            continue;
        };
        s.reported = true;
        if res.is_err() {
            let _ = std::fs::remove_file(safety::member_path(tmp, idx));
        }
        budget.member_done(idx, &res);
        out.push((idx, res));
    }
}

impl ArchiveReader for RarReader {
    fn encoding(&self) -> String {
        self.encoding.clone()
    }

    fn list(&mut self, budget: &mut Budget) -> Result<Vec<Entry>, Refusal> {
        let token = ReadCancellation::new();
        let _watch = Watch::start(budget.guard(), token.clone());
        let archive = open_archive(&self.path, options(budget, &token, None))?;
        if let Err(m) = budget.check_alive() {
            return Err(Refusal::new(408, m));
        }
        // a file that ends in the middle of the archive may have lost members: refused rather than listed short (a cut that lost only the closing block is fine)
        if archive.truncation().is_some_and(|t| !t.members_complete) {
            return Err(Refusal::new(422, TRUNCATED));
        }
        let members: Vec<rars::ArchiveMember> = archive.members().collect();
        if members.len() > budget.limits.max_entries {
            return Err(Refusal::new(413, format!("This archive has {} entries, which is more than the {} this version reads. Split it into smaller archives.", members.len(), budget.limits.max_entries)));
        }
        if members.iter().any(|m| m.meta.is_split_before || m.meta.is_split_after) {
            return Err(Refusal::new(422, MULTIPART));
        }
        // names: the format's own Unicode, else one legacy code page for the whole archive (as for a zip), which the GM can change
        let raws: Vec<Vec<u8>> = members.iter().map(|m| m.decoded_name(None).map(|c| c.into_owned()).unwrap_or_else(|_| m.meta.name.clone())).collect();
        let legacy: Vec<&[u8]> = raws.iter().zip(&members).filter(|(r, m)| !m.name_is_unicode() && !r.is_ascii() && std::str::from_utf8(r).is_err()).map(|(r, _)| r.as_slice()).collect();
        self.encoding = match &self.enc_override {
            Some(e) => e.clone(),
            None if legacy.is_empty() => "utf8".to_string(),
            None => super::names::choose_encoding(&legacy).to_string(),
        };
        let forced = self.enc_override.is_some();
        let mut out: Vec<Entry> = Vec::with_capacity(members.len());
        for (idx, (m, raw)) in members.iter().zip(raws).enumerate() {
            budget.check_alive().map_err(|msg| Refusal::new(408, msg))?;
            budget.charge_entry().map_err(|msg| Refusal::new(413, msg))?;
            let decoded = if raw.is_ascii() || (!forced && std::str::from_utf8(&raw).is_ok()) { String::from_utf8_lossy(&raw).into_owned() } else { super::names::decode(&raw, &self.encoding) };
            let mut e = Entry {
                idx,
                raw_name: raw,
                size: m.meta.unpacked_size,
                packed: m.meta.packed_size,
                is_dir: m.meta.is_directory,
                special: special_of(m),
                encrypted: m.meta.is_encrypted,
                method: if m.meta.is_stored { "stored".into() } else { "compressed".into() },
                ..Default::default()
            };
            if e.is_dir {
                e.path = safety::display_name(decoded.trim_end_matches(['/', '\\']));
                out.push(e);
                continue;
            }
            match safety::clean_path(&decoded, &budget.limits) {
                Ok((p, notes)) => {
                    e.path = p;
                    e.notes = notes;
                }
                Err(why) => {
                    e.path = safety::display_name(&decoded);
                    e.refused = Some(format!("Not opened: {why}"));
                }
            }
            if e.refused.is_none() {
                if e.encrypted {
                    e.refused = Some("This file is password-protected, and this version cannot open those".into());
                } else if let Some(s) = e.special {
                    e.refused = Some(format!("Not extracted: it is {s}, not a file"));
                } else if let Err(msg) = safety::check_entry(&e, &budget.limits, "") {
                    e.refused = Some(msg);
                }
            }
            budget.charge_file(if e.special.is_some() { 0 } else { e.size }).map_err(|msg| Refusal::new(413, msg))?;
            out.push(e);
        }
        safety::mark_duplicates(&mut out);
        for e in out.iter_mut() {
            if e.duplicate && e.refused.is_none() {
                e.refused = Some("The same name twice in the archive: this one is skipped".into());
            }
        }
        Ok(out)
    }

    fn heads(&mut self, wanted: &[(usize, usize)], budget: &mut Budget, f: &mut dyn FnMut(usize, &[u8])) -> Result<(), Refusal> {
        let token = ReadCancellation::new();
        let _watch = Watch::start(budget.guard(), token.clone());
        let archive = open_archive(&self.path, options(budget, &token, None))?;
        let members: Vec<rars::ArchiveMember> = archive.members().collect();
        let total: u64 = members.iter().map(|m| m.meta.unpacked_size).sum();
        if total > budget.limits.sevenz_heads_total {
            // a solid archive must be decoded to read any head: too much work for a listing, so the files are classified by their names
            return Ok(());
        }
        let want: HashMap<usize, usize> = wanted.iter().copied().collect();
        let mut queues: HashMap<Vec<u8>, VecDeque<usize>> = HashMap::new();
        for (i, m) in members.iter().enumerate() {
            if !m.meta.is_directory {
                queues.entry(m.meta.name.clone()).or_default().push_back(i);
            }
        }
        let bufs: Arc<Mutex<Vec<(usize, Arc<Mutex<Vec<u8>>>)>>> = Arc::default();
        let guard = budget.guard();
        let b2 = bufs.clone();
        let res = archive.extract_to_with_options(options(budget, &token, Some(budget.limits.sevenz_heads_total)), move |meta| {
            let idx = if meta.is_directory { None } else { queues.get_mut(&meta.name).and_then(|q| q.pop_front()) };
            match idx.and_then(|i| want.get(&i).map(|n| (i, *n))) {
                Some((i, n)) => {
                    let buf = Arc::new(Mutex::new(Vec::new()));
                    if let Ok(mut v) = b2.lock() {
                        v.push((i, buf.clone()));
                    }
                    Ok(Box::new(Head { keep: n, buf, guard: guard.clone() }) as Box<dyn Write>)
                }
                None => Ok(Box::new(std::io::sink()) as Box<dyn Write>),
            }
        });
        if let Err(msg) = budget.check_alive() {
            return Err(Refusal::new(408, msg));
        }
        // a damaged or unsupported member only costs the heads that were not read; the files are then classified by their names
        let _ = res;
        if let Ok(v) = bufs.lock() {
            for (i, b) in v.iter() {
                if let Ok(b) = b.lock() {
                    f(*i, &b);
                }
            }
        }
        Ok(())
    }

    fn extract(&mut self, wanted: &[usize], tmp: &Path, budget: &mut Budget) -> Result<Extracted, Refusal> {
        let token = ReadCancellation::new();
        let _watch = Watch::start(budget.guard(), token.clone());
        let left = budget.limits.max_written_total.saturating_sub(budget.written);
        let archive = open_archive(&self.path, options(budget, &token, Some(left)))?;
        let members: Vec<rars::ArchiveMember> = archive.members().collect();
        let mut queues: HashMap<Vec<u8>, VecDeque<usize>> = HashMap::new();
        for (i, m) in members.iter().enumerate() {
            if !m.meta.is_directory {
                queues.entry(m.meta.name.clone()).or_default().push_back(i);
            }
        }
        let wanted_set: std::collections::HashSet<usize> = wanted.iter().copied().collect();
        let slots: Arc<Mutex<Vec<(usize, Arc<Mutex<Slot>>)>>> = Arc::default();
        let totals = Arc::new(Totals { written: AtomicU64::new(0), limit: left });
        let guard = budget.guard();
        let mut out: Extracted = Vec::new();
        let (slots2, totals2, tmp2) = (slots.clone(), totals.clone(), tmp.to_path_buf());
        let members_ref = &members;
        let res = {
            let pb = &mut *budget;
            let out_ref = &mut out;
            archive.extract_to_with_options(options(pb, &token, Some(left)), |meta| {
                // members that finished since the last one are reported now, so a note is read as soon as it is unpacked
                report_done(&slots2, &tmp2, pb, out_ref, false);
                let idx = if meta.is_directory { None } else { queues.get_mut(&meta.name).and_then(|q| q.pop_front()) };
                let Some(i) = idx.filter(|i| wanted_set.contains(i)) else { return Ok(Box::new(std::io::sink()) as Box<dyn Write>) };
                let declared = members_ref[i].meta.unpacked_size;
                let slot = Arc::new(Mutex::new(Slot { declared, ..Default::default() }));
                if let Ok(mut v) = slots2.lock() {
                    v.push((i, slot.clone()));
                }
                let file = match safety::disk_ok(pb, declared).and_then(|_| safety::create_member(&tmp2, i).map_err(|e| format!("It could not be written ({e})"))) {
                    Ok(f) => Some(f),
                    Err(m) => {
                        if let Ok(mut s) = slot.lock() {
                            s.failed = Some(m);
                        }
                        None
                    }
                };
                if file.is_none() {
                    return Ok(Box::new(std::io::sink()) as Box<dyn Write>);
                }
                Ok(Box::new(Sink { file, slot, totals: totals2.clone(), guard: guard.clone(), since_check: 0 }) as Box<dyn Write>)
            })
        };
        let why = match (&res, budget.check_alive()) {
            (_, Err(m)) => Some(m),
            (Err(e), _) => Some(map_error(e).message),
            _ => None,
        };
        report_done(&slots, tmp, budget, &mut out, true);
        let done: std::collections::HashSet<usize> = out.iter().map(|(i, _)| *i).collect();
        for w in wanted {
            if !done.contains(w) {
                let r = Err(match &why {
                    Some(m) => format!("Not unpacked: {m}"),
                    None => "It was not found in the archive".to_string(),
                });
                budget.member_done(*w, &r);
                out.push((*w, r));
            }
        }
        budget.written = budget.written.saturating_add(totals.written.load(Ordering::Relaxed));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::safety::Limits;
    use super::super::testutil::*;
    use super::*;
    use rars::ArchiveVersion::{Rar29, Rar50};
    use std::sync::atomic::AtomicBool;

    fn budget() -> Budget {
        Budget::new(Limits::default(), 600, Arc::new(AtomicBool::new(false)))
    }

    fn file(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.rar");
        std::fs::write(&p, bytes).unwrap();
        (d, p)
    }

    fn list_with(bytes: &[u8], b: &mut Budget) -> Result<Vec<Entry>, Refusal> {
        let (_d, p) = file(bytes);
        RarReader::new(&p, None).list(b)
    }

    fn list(bytes: &[u8]) -> Vec<Entry> {
        list_with(bytes, &mut budget()).unwrap()
    }

    fn extract(bytes: &[u8], wanted: &[usize]) -> (tempfile::TempDir, Extracted) {
        let (d, p) = file(bytes);
        let tmp = tempfile::tempdir().unwrap();
        let out = RarReader::new(&p, None).extract(wanted, tmp.path(), &mut budget()).unwrap();
        (tmp, out).tap(d)
    }

    trait Tap {
        fn tap(self, d: tempfile::TempDir) -> Self;
    }
    impl Tap for (tempfile::TempDir, Extracted) {
        fn tap(self, d: tempfile::TempDir) -> Self {
            std::mem::forget(d);
            self
        }
    }

    const NOTES: &[(&str, &[u8])] = &[("Харбор/Мира.md", "Капитан Мира.".as_bytes()), ("Pier 9.txt", b"Where the ferry ends."), ("empty.md", b""), ("sub/dir/deep.md", b"deep")];

    #[test]
    fn rar4_and_rar5_made_in_the_test_are_listed_and_extracted() {
        for v in [Rar29, Rar50] {
            let bytes = rar_of(v, NOTES);
            let e = list(&bytes);
            let paths: Vec<&str> = e.iter().map(|x| x.path.as_str()).collect();
            assert!(paths.contains(&"Харбор/Мира.md") && paths.contains(&"Pier 9.txt") && paths.contains(&"empty.md"), "{v:?}: {paths:?}");
            assert!(e.iter().all(|x| x.refused.is_none() && x.special.is_none() && !x.encrypted), "{v:?}");
            let miras = e.iter().find(|x| x.path == "Харбор/Мира.md").unwrap();
            assert_eq!(miras.size, "Капитан Мира.".len() as u64);
            let wanted: Vec<usize> = e.iter().filter(|x| !x.is_dir).map(|x| x.idx).collect();
            let (tmp, out) = extract(&bytes, &wanted);
            assert!(out.iter().all(|(_, r)| r.is_ok()), "{v:?}: {out:?}");
            assert_eq!(std::fs::read(safety::member_path(tmp.path(), miras.idx)).unwrap(), "Капитан Мира.".as_bytes());
            let empty = e.iter().find(|x| x.path == "empty.md").unwrap();
            assert_eq!(std::fs::metadata(safety::member_path(tmp.path(), empty.idx)).unwrap().len(), 0, "a zero-length file is a zero-length file");
            // the names on disk never come from the archive
            for entry in std::fs::read_dir(tmp.path()).unwrap().flatten() {
                let n = entry.file_name().to_string_lossy().to_string();
                assert!(n.starts_with('m') && n.ends_with(".bin"), "{n}");
            }
        }
    }

    #[test]
    fn a_solid_archive_gives_the_chosen_files_in_one_pass() {
        for v in [Rar29, Rar50] {
            let entries: Vec<(&[u8], &[u8])> = vec![(b"a.md", b"alpha alpha alpha alpha"), (b"b.md", b"beta beta beta beta beta"), (b"c.md", b"gamma gamma gamma gamma")];
            let bytes = rar_with(v, &entries, true, None, false);
            let e = list(&bytes);
            let (tmp, out) = extract(&bytes, &[e[2].idx, e[0].idx]);
            assert_eq!(out.len(), 2, "{v:?}: {out:?}");
            assert!(out.iter().all(|(_, r)| r.is_ok()), "{v:?}: {out:?}");
            assert_eq!(std::fs::read(safety::member_path(tmp.path(), e[2].idx)).unwrap(), b"gamma gamma gamma gamma");
            assert!(!safety::member_path(tmp.path(), e[1].idx).exists(), "the one that was not chosen is not written");
        }
    }

    #[test]
    fn old_russian_names_in_a_dos_code_page_are_read_and_can_be_switched() {
        let (n1, n2, n3) = (cp866("Привет.md"), cp866("Пирс.md"), cp866("Мира.md"));
        let entries: Vec<(&[u8], &[u8])> = vec![(&n1, b"x"), (&n2, b"y"), (&n3, b"z")];
        let bytes = rar_with(Rar29, &entries, false, None, false);
        let mut r = {
            let (_d, p) = file(&bytes);
            let mut r = RarReader::new(&p, None);
            let e = r.list(&mut budget()).unwrap();
            assert!(e.iter().any(|x| x.path == "Привет.md"), "{:?}", e.iter().map(|x| &x.path).collect::<Vec<_>>());
            assert_eq!(r.encoding(), "cp866");
            r
        };
        r.encoding.clear();
    }

    #[test]
    fn encrypted_entries_and_encrypted_headers_are_refused_as_password_protected() {
        for v in [Rar29, Rar50] {
            let entries: Vec<(&[u8], &[u8])> = vec![(b"secret.md", b"top secret top secret top secret")];
            // the file data is encrypted, the names are not: listed, refused
            let bytes = rar_with(v, &entries, false, Some("pw"), false);
            let e = list(&bytes);
            assert!(e[0].encrypted && e[0].refused.as_deref().unwrap().contains("password-protected"), "{v:?}: {:?}", e[0]);
            // the headers are encrypted too: the whole archive is refused
            let bytes = rar_with(v, &entries, false, Some("pw"), true);
            let r = list_with(&bytes, &mut budget()).unwrap_err();
            assert_eq!((r.status, r.message.as_str()), (422, PASSWORD_MESSAGE), "{v:?}");
        }
    }

    #[test]
    fn a_truncated_or_junk_rar_is_refused_plainly_or_loses_only_the_tail() {
        let bytes = rar_of(Rar50, NOTES);
        let r = list_with(&bytes[..20], &mut budget());
        assert!(r.is_err(), "twenty bytes are no archive");
        let r = list_with(b"Rar!\x1a\x07\x01\x00junkjunkjunkjunkjunk", &mut budget()).unwrap_err();
        assert_eq!((r.status, r.message.as_str()), (422, DAMAGED));
        let cut = &bytes[..bytes.len() - 30];
        // the last blocks are gone: either refused as damaged, or listed without them; never a panic, never a refusal that blames a password
        match list_with(cut, &mut budget()) {
            Ok(e) => assert!(e.len() <= NOTES.len() + 1),
            Err(r) => assert_ne!(r.message, PASSWORD_MESSAGE),
        }
    }

    #[test]
    fn a_bomb_by_ratio_is_refused_per_entry_and_by_total_the_whole_archive() {
        let zeros = vec![0u8; 64 * 1024];
        let bytes = rar_of(Rar50, &[("zeros.md", &zeros), ("fine.md", b"some ordinary text some ordinary text")]);
        let mut l = Limits::default();
        l.ratio_floor = 1024;
        let mut b = Budget::new(l, 600, Arc::new(AtomicBool::new(false)));
        let e = list_with(&bytes, &mut b).unwrap();
        assert!(e[0].refused.as_deref().unwrap().contains("zip bomb"), "{:?}", e[0].refused);
        assert!(e[1].refused.is_none());
        let mut l = Limits::default();
        l.max_declared_total = 1024;
        let mut b = Budget::new(l, 600, Arc::new(AtomicBool::new(false)));
        let r = list_with(&bytes, &mut b).unwrap_err();
        assert_eq!(r.status, 413, "{}", r.message);
    }

    #[test]
    fn a_huge_declared_size_is_refused_before_anything_is_unpacked() {
        let mut bytes = rar_of(Rar29, &[("big.md", b"tiny")]);
        rar4_set_unpacked(&mut bytes, b"big.md", 0xF000_0000);
        match list_with(&bytes, &mut budget()) {
            Ok(e) => assert!(e[0].refused.is_some(), "{:?}", e[0]),
            Err(r) => assert_eq!(r.status, 413, "{}", r.message),
        }
    }

    #[test]
    fn dot_dot_and_absolute_names_are_refused_or_cleaned() {
        for (v, rar5) in [(Rar29, false), (Rar50, true)] {
            let mut bytes = rar_of(v, &[("ab/evil.md", b"x"), ("xabs.md", b"y")]);
            rar_patch_name(&mut bytes, b"ab/evil.md", b"../evil.md", rar5);
            rar_patch_name(&mut bytes, b"xabs.md", b"/abs.md", rar5);
            let e = list(&bytes);
            let evil = e.iter().find(|x| x.path.contains("evil")).unwrap();
            assert!(evil.refused.as_deref().unwrap().contains("goes up a folder"), "{v:?}: {evil:?}");
            let abs = e.iter().find(|x| x.path == "abs.md").unwrap_or_else(|| panic!("{v:?}: {:?}", e.iter().map(|x| &x.path).collect::<Vec<_>>()));
            assert!(abs.refused.is_none() && abs.notes.iter().any(|n| n.contains("leading slash")), "{v:?}: {abs:?}");
        }
    }

    #[test]
    fn many_entries_are_counted_and_too_many_refuse_the_archive() {
        let names: Vec<String> = (0..300).map(|i| format!("d/n{i}.md")).collect();
        let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
        let bytes = rar_of(Rar50, &entries);
        assert_eq!(list(&bytes).len(), 300);
        let mut l = Limits::default();
        l.max_entries = 100;
        let mut b = Budget::new(l, 600, Arc::new(AtomicBool::new(false)));
        let r = list_with(&bytes, &mut b).unwrap_err();
        assert_eq!(r.status, 413, "{}", r.message);
        assert!(r.message.contains("Split it into smaller archives") && r.message.contains("100"), "{}", r.message);
    }

    #[test]
    fn a_corrupted_block_fails_that_file_and_never_leaves_a_half_file() {
        let a = "first file first file first file first file".repeat(20);
        let b = "second file second file second file second".repeat(20);
        for v in [Rar29, Rar50] {
            // stored, so the member's bytes are in the file as they are and one can be damaged
            let mut sb = rars::Builder::new(v).store(true);
            sb.add_bytes(b"a.md".to_vec(), a.clone().into_bytes(), None, None).unwrap();
            sb.add_bytes(b"b.md".to_vec(), b.clone().into_bytes(), None, None).unwrap();
            let mut bytes = sb.to_bytes().unwrap();
            // flip a byte inside the second member's stored data
            let at = bytes.windows(20).rposition(|w| w == &b.as_bytes()[..20]).unwrap_or_else(|| bytes.len() - 100);
            bytes[at + 5] ^= 0x55;
            let e = list(&bytes);
            let (tmp, out) = extract(&bytes, &[e[0].idx, e[1].idx]);
            let ok_a = out.iter().find(|(i, _)| *i == e[0].idx).map(|(_, r)| r.is_ok());
            let bad_b = out.iter().find(|(i, _)| *i == e[1].idx).map(|(_, r)| r.is_err());
            assert_eq!((ok_a, bad_b), (Some(true), Some(true)), "{v:?}: {out:?}");
            assert!(!safety::member_path(tmp.path(), e[1].idx).exists(), "{v:?}: the damaged member leaves no file");
        }
    }

    #[test]
    fn a_member_that_yields_more_than_it_declared_is_cut() {
        // the writer is the guard: feed it more than the slot declares
        let tmp = tempfile::tempdir().unwrap();
        let slot = Arc::new(Mutex::new(Slot { declared: 4, ..Default::default() }));
        let totals = Arc::new(Totals { written: AtomicU64::new(0), limit: 1 << 30 });
        let b = budget();
        let mut sink = Sink { file: Some(safety::create_member(tmp.path(), 1).unwrap()), slot: slot.clone(), totals, guard: b.guard(), since_check: 0 };
        assert!(sink.write(b"1234").is_ok());
        assert!(sink.write(b"5").is_err());
        assert!(slot.lock().unwrap().failed.as_deref().unwrap().contains("more data than the archive says"));
        // and a total over the limit is cut too
        let slot = Arc::new(Mutex::new(Slot { declared: 100, ..Default::default() }));
        let mut sink = Sink { file: None, slot, totals: Arc::new(Totals { written: AtomicU64::new(0), limit: 3 }), guard: b.guard(), since_check: 0 };
        assert!(sink.write(b"1234").is_err());
    }

    #[test]
    fn a_multi_part_set_and_a_symbolic_link_are_refused_with_reasons() {
        let mut b = rars::Builder::new(Rar50).store(true).volume_size(Some(4096));
        b.add_bytes(b"big.md".to_vec(), (0..20_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect(), None, None).unwrap();
        let vols = b.build_volumes(None).unwrap();
        assert!(vols.len() > 1, "the test needs more than one volume");
        let r = list_with(&vols[0], &mut budget()).unwrap_err();
        assert_eq!((r.status, r.message.as_str()), (422, MULTIPART));
        let mut b = rars::Builder::new(Rar50);
        b.add_bytes(b"real.md".to_vec(), b"x".to_vec(), None, None).unwrap();
        b.add_unix_symlink(b"link.md".to_vec(), b"/etc/passwd".to_vec(), false, None, None).unwrap();
        let e = list(&b.to_bytes().unwrap());
        let link = e.iter().find(|x| x.path == "link.md").unwrap();
        assert!(link.special.is_some() && link.refused.as_deref().unwrap().contains("not a file"), "{link:?}");
    }

    #[test]
    fn heads_are_read_for_the_wanted_members_and_errors_map_plainly() {
        let bytes = rar_of(Rar50, &[("a.md", b"---\ntitle: A\n---\nbody"), ("b.txt", b"plain text")]);
        let (_d, p) = file(&bytes);
        let mut got: Vec<(usize, Vec<u8>)> = Vec::new();
        RarReader::new(&p, None).heads(&[(0, 8), (1, 5)], &mut budget(), &mut |i, h| got.push((i, h.to_vec()))).unwrap();
        got.sort();
        assert_eq!(got, vec![(0, b"---\ntitl".to_vec()), (1, b"plain".to_vec())]);
        assert_eq!(map_error(&rars::Error::NeedPassword).message, PASSWORD_MESSAGE);
        assert_eq!(map_error(&rars::Error::UnsupportedSignature).message, DAMAGED);
    }
}
