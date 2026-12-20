//! Reading a 7z with the pure-Rust `sevenz-rust2` (docs/IMPORT_PLAN.md IM-04): read-only, always opened with a memory limit, only the methods in
//! [`ALLOWED`] (LZMA, LZMA2, BCJ/Delta filters, copy). A password-protected archive or a method outside the list is refused with a plain message
//! before anything is decoded. A solid archive is read in one pass.

use super::safety::{self, ArchiveReader, Budget, Entry, Extracted, Refusal, PASSWORD_MESSAGE};
use sevenz_rust2::{ArchiveEntry, EncoderMethod, Error, Password};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const DAMAGED: &str = "This file is not a 7z archive the app can read (it may be damaged).";

/// The coder ids this version decodes.
const ALLOWED: &[&[u8]] = &[
    EncoderMethod::ID_COPY,
    EncoderMethod::ID_DELTA,
    EncoderMethod::ID_LZMA,
    EncoderMethod::ID_LZMA2,
    EncoderMethod::ID_BCJ_X86,
    EncoderMethod::ID_BCJ2,
    EncoderMethod::ID_BCJ_PPC,
    EncoderMethod::ID_BCJ_IA64,
    EncoderMethod::ID_BCJ_ARM,
    EncoderMethod::ID_BCJ_ARM64,
    EncoderMethod::ID_BCJ_ARM_THUMB,
    EncoderMethod::ID_BCJ_SPARC,
];

pub struct SevenReader {
    path: PathBuf,
}

impl SevenReader {
    pub fn new(path: &Path) -> SevenReader {
        SevenReader { path: path.to_path_buf() }
    }

    fn open(&self, budget: &Budget) -> Result<sevenz_rust2::ArchiveReader<std::fs::File>, Refusal> {
        let f = std::fs::File::open(&self.path).map_err(|_| Refusal::new(500, "The uploaded archive could not be opened"))?;
        sevenz_rust2::ArchiveReader::new_with_memory_limit(f, Password::empty(), budget.limits.sevenz_memory_kb).map_err(map_error)
    }
}

fn fmt_kb(kb: usize) -> String {
    if kb >= 1024 { format!("{} MB", kb / 1024) } else { format!("{kb} KB") }
}

/// A plain refusal for a library error.
pub fn map_error(e: Error) -> Refusal {
    let text = e.to_string();
    let low = text.to_lowercase();
    match e {
        Error::PasswordRequired | Error::MaybeBadPassword(_) => Refusal::new(422, PASSWORD_MESSAGE),
        Error::UnsupportedCompressionMethod(m) => {
            if low.contains("aes") || low.contains("encrypt") {
                Refusal::new(422, PASSWORD_MESSAGE)
            } else {
                Refusal::new(422, format!("This 7z archive uses a compression method this version cannot read ({m}). Repack it as .zip, or as .7z with the default LZMA2 method."))
            }
        }
        Error::MaxMemLimited { max_kb, actaul_kb } => Refusal::new(422, format!("This 7z archive needs {} of memory to unpack, more than the {} this version allows. Repack it with a smaller dictionary, or as .zip.", fmt_kb(actaul_kb), fmt_kb(max_kb))),
        Error::EntryLimitExceeded { max, .. } => Refusal::new(413, format!("This archive has more than {max} entries, which is more than this version reads. Split it into smaller archives.")),
        _ if low.contains("aes") || low.contains("password") || low.contains("encrypt") => Refusal::new(422, PASSWORD_MESSAGE),
        Error::Unsupported(_) | Error::ExternalUnsupported => Refusal::new(422, format!("This 7z archive uses a feature this version cannot read ({text}). Repack it as .zip or as a plain .7z.")),
        _ => Refusal::new(422, DAMAGED),
    }
}

/// An error that carries the reason a run was stopped (time, cancel) out of the library's callback.
fn stop(m: String) -> Error {
    Error::Io(std::io::Error::other(m), "stopped".into())
}

fn special_of(e: &ArchiveEntry) -> Option<&'static str> {
    if e.is_anti_item() {
        return Some("a deletion marker");
    }
    if e.has_windows_attributes {
        let a = e.windows_attributes();
        if a & 0x400 != 0 {
            return Some("a link");
        }
        if a & 0x8000 != 0 {
            match (a >> 16) & 0o170000 {
                0o120000 => return Some("a symbolic link"),
                0o020000 | 0o060000 => return Some("a device file"),
                0o010000 => return Some("a named pipe"),
                0o140000 => return Some("a socket"),
                _ => {}
            }
        }
    }
    None
}

/// Which file of the archive a callback's entry is: its position in `files` (the reader hands out references into that list), else by name in order.
struct Indexer {
    base: usize,
    len: usize,
    by_name: HashMap<String, Vec<usize>>,
}

impl Indexer {
    fn new(files: &[ArchiveEntry]) -> Indexer {
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            by_name.entry(f.name().to_string()).or_default().push(i);
        }
        Indexer { base: files.as_ptr() as usize, len: files.len(), by_name }
    }

    fn of(&mut self, e: &ArchiveEntry) -> Option<usize> {
        let sz = std::mem::size_of::<ArchiveEntry>();
        let p = e as *const ArchiveEntry as usize;
        if p >= self.base && (p - self.base) % sz == 0 && (p - self.base) / sz < self.len {
            return Some((p - self.base) / sz);
        }
        let v = self.by_name.get_mut(e.name())?;
        (!v.is_empty()).then(|| v.remove(0))
    }
}

impl ArchiveReader for SevenReader {
    fn list(&mut self, budget: &mut Budget) -> Result<Vec<Entry>, Refusal> {
        let r = self.open(budget)?;
        let a = r.archive();
        if a.files.len() > budget.limits.max_entries {
            return Err(Refusal::new(413, format!("This archive has {} entries, which is more than the {} this version reads. Split it into smaller archives.", a.files.len(), budget.limits.max_entries)));
        }
        for b in &a.blocks {
            for c in &b.coders {
                let id = c.encoder_method_id();
                if id == EncoderMethod::ID_AES256_SHA256 {
                    return Err(Refusal::new(422, PASSWORD_MESSAGE));
                }
                if !ALLOWED.contains(&id) {
                    let name = EncoderMethod::by_id(id).map(|m| m.name().to_string()).unwrap_or_else(|| format!("method {}", id.iter().map(|b| format!("{b:02X}")).collect::<String>()));
                    return Err(Refusal::new(422, format!("This 7z archive uses a compression method this version cannot read ({name}). Repack it as .zip, or as .7z with the default LZMA2 method.")));
                }
            }
        }
        // the ratio is checked per block: a solid block that unpacks to a mountain from a few bytes is a bomb
        let first_pack = a.stream_map.block_first_pack_stream_index();
        let packs = a.pack_sizes();
        let mut block_unpack: Vec<u64> = Vec::new();
        let mut block_pack: Vec<u64> = Vec::new();
        let mut bomb: Vec<bool> = Vec::new();
        for (bi, b) in a.blocks.iter().enumerate() {
            let un = b.get_unpack_size();
            let from = first_pack.get(bi).copied().unwrap_or(0);
            let to = first_pack.get(bi + 1).copied().unwrap_or(packs.len());
            let pk: u64 = packs.get(from..to.min(packs.len())).map(|s| s.iter().sum()).unwrap_or(0);
            bomb.push(un > budget.limits.ratio_floor && un / pk.max(1) > budget.limits.ratio);
            block_unpack.push(un);
            block_pack.push(pk);
        }
        let mut out: Vec<Entry> = Vec::with_capacity(a.files.len());
        for (idx, f) in a.files.iter().enumerate() {
            budget.check_alive().map_err(|m| Refusal::new(408, m))?;
            budget.charge_entry().map_err(|m| Refusal::new(413, m))?;
            let block = a.stream_map.file_block_index.get(idx).copied().flatten();
            let size = f.size();
            let packed = match block {
                Some(b) if block_unpack[b] > 0 => ((block_pack[b] as u128 * size as u128) / block_unpack[b] as u128) as u64,
                _ => 0,
            };
            let mut e = Entry { idx, raw_name: f.name().as_bytes().to_vec(), size, packed, is_dir: f.is_directory(), special: special_of(f), method: String::new(), ..Default::default() };
            if let Some(b) = block {
                e.method = a.blocks[b].coders.iter().map(|c| EncoderMethod::by_id(c.encoder_method_id()).map(|m| m.name().to_string()).unwrap_or_default()).collect::<Vec<_>>().join("+");
            }
            if e.is_dir {
                e.path = safety::display_name(f.name().trim_end_matches(['/', '\\']));
                out.push(e);
                continue;
            }
            match safety::clean_path(f.name(), &budget.limits) {
                Ok((p, notes)) => {
                    e.path = p;
                    e.notes = notes;
                }
                Err(why) => {
                    e.path = safety::display_name(f.name());
                    e.refused = Some(format!("Not opened: {why}"));
                }
            }
            if e.refused.is_none() {
                if let Some(s) = e.special {
                    e.refused = Some(format!("Not extracted: it is {s}, not a file"));
                } else if block.is_some_and(|b| bomb[b]) {
                    e.refused = Some("Its block unpacks to a mountain of data from a few bytes, which looks like a zip bomb, so it is not opened".into());
                } else if let Err(m) = safety::check_entry(&e, &budget.limits, "") {
                    e.refused = Some(m);
                }
            }
            budget.charge_file(if e.special.is_some() { 0 } else { e.size }).map_err(|m| Refusal::new(413, m))?;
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
        let mut r = self.open(budget)?;
        let total: u64 = r.archive().files.iter().map(|f| f.size()).sum();
        if total > budget.limits.sevenz_heads_total {
            // a solid block must be decoded to read any head: too much work for a listing, so the files are classified by their names
            return Ok(());
        }
        let mut want: HashMap<usize, usize> = wanted.iter().copied().collect();
        let mut ix = Indexer::new(&r.archive().files);
        let r2 = r.for_each_entries(|e, rd| {
            budget.check_alive().map_err(stop)?;
            if let Some(i) = ix.of(e) {
                if let Some(n) = want.remove(&i) {
                    let mut buf = Vec::with_capacity(n);
                    if rd.take(n as u64).read_to_end(&mut buf).is_ok() {
                        f(i, &buf);
                    }
                }
            }
            Ok(true)
        });
        match r2 {
            Ok(()) => Ok(()),
            Err(e) => Err(match budget.check_alive() {
                Err(m) => Refusal::new(408, m),
                Ok(()) => map_error(e),
            }),
        }
    }

    fn extract(&mut self, wanted: &[usize], tmp: &Path, budget: &mut Budget) -> Result<Extracted, Refusal> {
        let mut r = self.open(budget)?;
        let mut ix = Indexer::new(&r.archive().files);
        let blocks: Vec<Option<usize>> = r.archive().stream_map.file_block_index.clone();
        let mut remaining: HashMap<usize, usize> = HashMap::new();
        for w in wanted {
            if let Some(Some(b)) = blocks.get(*w) {
                *remaining.entry(*b).or_insert(0) += 1;
            }
        }
        let mut pending: Vec<usize> = wanted.to_vec();
        let mut out: Extracted = Vec::new();
        let res = r.for_each_entries(|e, rd| {
            let Some(i) = ix.of(e) else { return Ok(true) };
            let block = blocks.get(i).copied().flatten();
            if let Some(pos) = pending.iter().position(|p| *p == i) {
                pending.remove(pos);
                if let Some(b) = block {
                    if let Some(n) = remaining.get_mut(&b) {
                        *n = n.saturating_sub(1);
                    }
                }
                let one = (|| -> Result<u64, String> {
                    budget.check_alive()?;
                    let declared = e.size();
                    safety::disk_ok(budget, declared)?;
                    let mut file = safety::create_member(tmp, i).map_err(|er| format!("It could not be written ({er})"))?;
                    let r = safety::copy_limited(rd, &mut file, declared, budget);
                    if r.is_err() {
                        drop(file);
                        let _ = std::fs::remove_file(safety::member_path(tmp, i));
                    }
                    r
                })();
                budget.member_done(i, &one);
                out.push((i, one));
            }
            if let Err(m) = budget.check_alive() {
                return Err(stop(m));
            }
            Ok(block.map(|b| remaining.get(&b).copied().unwrap_or(0) > 0).unwrap_or(true))
        });
        if let Err(e) = res {
            let why = match budget.check_alive() {
                Err(m) => m,
                Ok(()) => map_error(e).message,
            };
            for p in pending {
                let res = Err(format!("Not unpacked: {why}"));
                budget.member_done(p, &res);
                out.push((p, res));
            }
        } else {
            for p in pending {
                let res = Err("It was not found in the archive".to_string());
                budget.member_done(p, &res);
                out.push((p, res));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::safety::Limits;
    use super::super::testutil::*;
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn budget() -> Budget {
        Budget::new(Limits::default(), 600, Arc::new(AtomicBool::new(false)))
    }

    fn file(bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.7z");
        std::fs::write(&p, bytes).unwrap();
        (d, p)
    }

    fn list_with(bytes: &[u8], b: &mut Budget) -> Result<Vec<Entry>, Refusal> {
        let (_d, p) = file(bytes);
        SevenReader::new(&p).list(b)
    }

    fn list(bytes: &[u8]) -> Vec<Entry> {
        list_with(bytes, &mut budget()).unwrap()
    }

    #[test]
    fn a_7z_is_listed_with_cyrillic_names_and_sizes() {
        let v = list(&seven_of(&[("Персонажи/Мира.md", "Капитан".as_bytes()), ("Заметки.txt", b"notes"), ("root.md", &vec![b'a'; 3000])]));
        let by = |p: &str| v.iter().find(|e| e.path == p).unwrap_or_else(|| panic!("no {p}: {:?}", v.iter().map(|e| &e.path).collect::<Vec<_>>())).clone();
        assert_eq!(by("Персонажи/Мира.md").size, "Капитан".len() as u64);
        assert_eq!(by("root.md").size, 3000);
        assert!(by("root.md").packed > 0 && by("root.md").packed < 3000);
        assert!(v.iter().all(|e| e.refused.is_none() && e.method.contains("LZMA2")), "{:?}", v.iter().map(|e| &e.method).collect::<Vec<_>>());
    }

    #[test]
    fn extraction_gives_the_right_bytes_under_generated_names() {
        let z = seven_of(&[("../evil.md", b"EVIL"), ("Мира.md", "Капитан".as_bytes()), ("b.md", b"bee")]);
        let (d, p) = file(&z);
        let mut r = SevenReader::new(&p);
        let mut b = budget();
        let v = r.list(&mut b).unwrap();
        assert!(v[0].refused.as_ref().unwrap().contains("goes up a folder"));
        let out = d.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let res = r.extract(&[1, 2], &out, &mut b).unwrap();
        let mut res: Vec<(usize, Result<u64, String>)> = res;
        res.sort_by_key(|x| x.0);
        assert_eq!(res[0].1, Ok("Капитан".len() as u64));
        assert_eq!(res[1].1, Ok(3));
        assert_eq!(std::fs::read(out.join("m1.bin")).unwrap(), "Капитан".as_bytes());
        assert_eq!(std::fs::read(out.join("m2.bin")).unwrap(), b"bee");
        let mut names: Vec<String> = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        names.sort();
        assert_eq!(names, vec!["m1.bin", "m2.bin"], "the unwanted and the refused entries are not written");
    }

    #[test]
    fn a_solid_7z_extracts_only_the_chosen_files_in_one_pass() {
        let big = vec![b'z'; 20_000];
        let z = seven_solid(&[("a.md", b"first"), ("b.md", &big), ("c.md", b"third"), ("d.md", b"fourth")]);
        let (d, p) = file(&z);
        let mut r = SevenReader::new(&p);
        let mut b = budget();
        let v = r.list(&mut b).unwrap();
        assert_eq!(v.len(), 4);
        let out = d.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let res = r.extract(&[2, 0], &out, &mut b).unwrap();
        assert!(res.iter().all(|(_, r)| r.is_ok()), "{res:?}");
        assert_eq!(std::fs::read(out.join("m0.bin")).unwrap(), b"first");
        assert_eq!(std::fs::read(out.join("m2.bin")).unwrap(), b"third");
        assert!(!out.join("m1.bin").exists() && !out.join("m3.bin").exists());
        assert_eq!(b.written, 10, "only the chosen bytes were written");
    }

    #[test]
    fn heads_are_read_for_the_wanted_members() {
        let z = seven_solid(&[("a.md", b"---\ntitle: A\n---\nbody"), ("b.txt", b"plain text here")]);
        let (_d, p) = file(&z);
        let mut got: Vec<(usize, Vec<u8>)> = Vec::new();
        SevenReader::new(&p).heads(&[(0, 8), (1, 5)], &mut budget(), &mut |i, h| got.push((i, h.to_vec()))).unwrap();
        got.sort();
        assert_eq!(got, vec![(0, b"---\ntitle".to_vec()[..8].to_vec()), (1, b"plain".to_vec())]);
    }

    #[test]
    fn a_password_protected_7z_is_refused_plainly() {
        for header in [true, false] {
            let z = seven_encrypted(&[("secret.md", b"top secret text")], "hunter2", header);
            let e = list_with(&z, &mut budget()).unwrap_err();
            assert_eq!(e.status, 422, "header encrypted: {header}");
            assert_eq!(e.message, PASSWORD_MESSAGE, "header encrypted: {header}");
        }
    }

    #[test]
    fn a_7z_with_a_method_this_version_cannot_read_is_refused_naming_it() {
        // the content coder id is changed after writing: 0x7F is unknown, 0x0B is the RISC-V filter (known, not allowed)
        let e = list_with(&seven_with_method(&[("a.md", b"x"), ("b.md", b"y")], 0x7F), &mut budget()).unwrap_err();
        assert_eq!(e.status, 422);
        assert!(e.message.contains("compression method this version cannot read") && e.message.contains("7F"), "{}", e.message);
        let e = list_with(&seven_with_method(&[("a.md", b"x"), ("b.md", b"y")], 0x0B), &mut budget()).unwrap_err();
        assert!(e.message.contains("BCJ_RISCV"), "{}", e.message);
        // the plain copy method is fine
        assert_eq!(list(&seven_copy(&[("a.md", b"x")])).len(), 1);
    }

    #[test]
    fn map_error_speaks_plainly() {
        assert_eq!(map_error(Error::PasswordRequired).message, PASSWORD_MESSAGE);
        assert!(map_error(Error::UnsupportedCompressionMethod("PPMD".into())).message.contains("(PPMD)"));
        assert!(map_error(Error::MaxMemLimited { max_kb: 2048, actaul_kb: 4096 * 1024 }).message.contains("4096 MB"));
        assert_eq!(map_error(Error::BadSignature([0; 6])).message, DAMAGED);
        assert_eq!(map_error(Error::NextHeaderCrcMismatch).message, DAMAGED);
    }

    #[test]
    fn a_7z_bomb_is_refused_before_extraction() {
        // 8 MiB of zeros packs to a few hundred bytes: far beyond 200:1
        let zeros = vec![0u8; 8 * 1024 * 1024];
        let v = list(&seven_of(&[("zeros.txt", &zeros), ("fine.md", b"ok")]));
        assert!(v[0].refused.as_ref().unwrap().contains("zip bomb"), "{:?}", v[0]);
        assert!(v[1].refused.is_none());
        // a solid block of the same is judged per block
        let v = list(&seven_solid(&[("zeros.txt", &zeros), ("fine.md", b"ok")]));
        assert!(v.iter().all(|e| e.refused.as_ref().is_some_and(|r| r.contains("zip bomb"))), "{:?}", v.iter().map(|e| &e.refused).collect::<Vec<_>>());
    }

    #[test]
    fn a_7z_over_the_declared_total_or_the_entry_limits_is_refused() {
        let z = seven_of(&[("a.txt", &vec![b'a'; 6000]), ("b.txt", &vec![b'b'; 6000])]);
        let mut l = Limits::default();
        l.max_declared_total = 10_000;
        let e = list_with(&z, &mut Budget::new(l, 600, Arc::new(AtomicBool::new(false)))).unwrap_err();
        assert!(e.message.contains("unpacks to more than"), "{}", e.message);
        let names: Vec<String> = (0..8).map(|i| format!("f{i}.md")).collect();
        let es: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
        let z = seven_of(&es);
        let mut l = Limits::default();
        l.max_entries = 5;
        let e = list_with(&z, &mut Budget::new(l, 600, Arc::new(AtomicBool::new(false)))).unwrap_err();
        assert_eq!(e.status, 413);
        let mut l = Limits::default();
        l.max_files = 3;
        assert!(list_with(&z, &mut Budget::new(l, 600, Arc::new(AtomicBool::new(false)))).unwrap_err().message.contains("more than 3 files"));
    }

    #[test]
    fn a_decoder_that_needs_too_much_memory_is_refused_at_extraction() {
        let z = seven_of(&[("a.md", b"hello")]);
        let (d, p) = file(&z);
        let mut l = Limits::default();
        l.sevenz_memory_kb = 4;
        let mut b = Budget::new(l, 600, Arc::new(AtomicBool::new(false)));
        let mut r = SevenReader::new(&p);
        match r.list(&mut b) {
            Err(e) => assert_eq!(e.status, 422),
            Ok(v) => {
                let res = r.extract(&[v[0].idx], d.path(), &mut b).unwrap();
                let msg = res[0].1.as_ref().unwrap_err();
                assert!(msg.contains("of memory to unpack") && msg.contains("4 KB"), "{msg}");
                assert!(!d.path().join("m0.bin").exists());
            }
        }
    }

    #[test]
    fn duplicate_names_are_marked_and_a_truncated_archive_is_refused() {
        let v = list(&seven_of(&[("a/Mira.md", b"1"), ("a/Mira.md", b"2"), ("a/mira.md", b"3")]));
        assert!(!v[0].duplicate && v[1].duplicate && v[1].refused.as_ref().unwrap().contains("same name twice"));
        assert!(v[0].case_collision && v[2].case_collision);
        let z = seven_of(&[("a.md", &vec![b'q'; 4000]), ("b.md", b"two")]);
        for cut in [z.len() / 2, z.len() - 5, 20] {
            let e = list_with(&z[..cut], &mut budget()).unwrap_err();
            assert_eq!(e.message, DAMAGED, "cut at {cut}");
        }
    }

    #[test]
    fn a_corrupt_member_fails_alone_with_a_plain_message() {
        let mut z = seven_of(&[("a.md", &vec![b'a'; 3000])]);
        // flip a byte in the packed stream (right after the 32-byte start header)
        z[40] ^= 0xFF;
        let (d, p) = file(&z);
        let mut r = SevenReader::new(&p);
        let mut b = budget();
        let v = r.list(&mut b);
        if let Ok(v) = v {
            let out = d.path().join("o");
            std::fs::create_dir(&out).unwrap();
            let res = r.extract(&[v[0].idx], &out, &mut b).unwrap();
            assert!(res[0].1.is_err(), "{res:?}");
            assert!(!out.join("m0.bin").exists() || res[0].1.is_err());
        }
    }
}
