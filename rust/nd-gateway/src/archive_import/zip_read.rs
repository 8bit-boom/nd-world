//! Reading a zip (docs/IMPORT_PLAN.md IM-03): the listing never decompresses (`by_index_raw`), names are decoded per archive (`names.rs`) and cleaned
//! (`safety::clean_path`), and a member is only ever copied through `safety::copy_limited` into a file whose name is `m<idx>.bin`.

use super::names;
use super::safety::{self, ArchiveReader, Budget, Entry, Extracted, Refusal};
use std::io::Read;
use std::path::Path;

pub const DAMAGED: &str = "This file is not a zip archive the app can read (it may be damaged).";

pub struct ZipReader {
    za: zip::ZipArchive<std::fs::File>,
    /// the GM's choice of name encoding ("auto" or None: decided from the names)
    enc_override: Option<String>,
    /// the encoding the names were read with (set by `list`)
    pub encoding: String,
}

impl ZipReader {
    pub fn open(path: &Path, enc_override: Option<&str>) -> Result<ZipReader, Refusal> {
        let f = std::fs::File::open(path).map_err(|_| Refusal::new(500, "The uploaded archive could not be opened"))?;
        let za = zip::ZipArchive::new(f).map_err(|_| Refusal::new(422, DAMAGED))?;
        let enc_override = enc_override.filter(|e| names::is_known(e)).map(|e| e.to_string());
        Ok(ZipReader { za, enc_override, encoding: "utf8".into() })
    }
}

struct Raw {
    raw: Vec<u8>,
    size: u64,
    packed: u64,
    is_dir: bool,
    special: Option<&'static str>,
    encrypted: bool,
    method: String,
    bad: Option<String>,
}

fn special_of(mode: Option<u32>, symlink: bool) -> Option<&'static str> {
    if symlink {
        return Some("a symbolic link");
    }
    match mode.map(|m| m & 0o170000) {
        Some(0o120000) => Some("a symbolic link"),
        Some(0o020000) | Some(0o060000) => Some("a device file"),
        Some(0o010000) => Some("a named pipe"),
        Some(0o140000) => Some("a socket"),
        _ => None,
    }
}

impl ArchiveReader for ZipReader {
    fn encoding(&self) -> String {
        self.encoding.clone()
    }

    fn list(&mut self, budget: &mut Budget) -> Result<Vec<Entry>, Refusal> {
        let n = self.za.len();
        if n > budget.limits.max_entries {
            return Err(Refusal::new(413, format!("This archive has {n} entries, which is more than the {} this version reads. Split it into smaller archives.", budget.limits.max_entries)));
        }
        let mut raws: Vec<Raw> = Vec::with_capacity(n);
        for i in 0..n {
            budget.check_alive().map_err(|m| Refusal::new(408, m))?;
            budget.charge_entry().map_err(|m| Refusal::new(413, m))?;
            match self.za.by_index_raw(i) {
                Ok(f) => raws.push(Raw {
                    raw: f.name_raw().to_vec(),
                    size: f.size(),
                    packed: f.compressed_size(),
                    is_dir: f.is_dir(),
                    special: special_of(f.unix_mode(), f.is_symlink()),
                    encrypted: f.encrypted(),
                    method: format!("{:?}", f.compression()),
                    bad: None,
                }),
                Err(_) => raws.push(Raw { raw: b"?".to_vec(), size: 0, packed: 0, is_dir: false, special: None, encrypted: false, method: String::new(), bad: Some("Its header could not be read (the archive may be damaged)".into()) }),
            }
        }
        let name_refs: Vec<&[u8]> = raws.iter().map(|r| r.raw.as_slice()).collect();
        self.encoding = match &self.enc_override {
            Some(e) => e.clone(),
            None => names::choose_encoding(&name_refs).to_string(),
        };
        let enc = self.encoding.clone();
        let forced = self.enc_override.is_some();
        let mut out: Vec<Entry> = Vec::with_capacity(n);
        for (idx, r) in raws.into_iter().enumerate() {
            let decoded = if r.raw.is_ascii() {
                String::from_utf8_lossy(&r.raw).into_owned()
            } else if !forced && std::str::from_utf8(&r.raw).is_ok() {
                String::from_utf8_lossy(&r.raw).into_owned()
            } else {
                names::decode(&r.raw, &enc)
            };
            let mut e = Entry { idx, raw_name: r.raw, size: r.size, packed: r.packed, is_dir: r.is_dir, special: r.special, encrypted: r.encrypted, method: r.method, ..Default::default() };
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
            if let Some(b) = r.bad {
                e.refused = Some(b);
            }
            if e.refused.is_none() {
                if e.encrypted {
                    e.refused = Some("This file is password-protected, and this version cannot open those".into());
                } else if let Some(s) = e.special {
                    e.refused = Some(format!("Not extracted: it is {s}, not a file"));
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
        for (idx, n) in wanted {
            budget.check_alive().map_err(|m| Refusal::new(408, m))?;
            let Ok(zf) = self.za.by_index(*idx) else { continue };
            if zf.encrypted() || zf.is_dir() {
                continue;
            }
            let mut buf = Vec::with_capacity(*n);
            if zf.take(*n as u64).read_to_end(&mut buf).is_ok() {
                f(*idx, &buf);
            }
        }
        Ok(())
    }

    fn extract(&mut self, wanted: &[usize], tmp: &Path, budget: &mut Budget) -> Result<Extracted, Refusal> {
        let mut out: Extracted = Vec::new();
        let mut fatal: Option<String> = None;
        for idx in wanted {
            if let Some(f) = &fatal {
                let res = Err(format!("Not unpacked: {f}"));
                budget.member_done(*idx, &res);
                out.push((*idx, res));
                continue;
            }
            let res = (|| -> Result<u64, String> {
                budget.check_alive()?;
                if self.za.by_index_raw(*idx).map(|f| f.encrypted()).unwrap_or(false) {
                    return Err("It is password-protected, and this version cannot open those".into());
                }
                let mut zf = self.za.by_index(*idx).map_err(|e| format!("It could not be opened in the archive ({e})"))?;
                let declared = zf.size();
                safety::disk_ok(budget, declared)?;
                let mut file = safety::create_member(tmp, *idx).map_err(|e| format!("It could not be written ({e})"))?;
                let r = safety::copy_limited(&mut zf, &mut file, declared, budget);
                if r.is_err() {
                    drop(file);
                    let _ = std::fs::remove_file(safety::member_path(tmp, *idx));
                }
                r
            })();
            if res.is_err() {
                if let Err(m) = budget.check_alive() {
                    fatal = Some(m);
                }
            }
            budget.member_done(*idx, &res);
            out.push((*idx, res));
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

    fn list_with(bytes: &[u8], enc: Option<&str>, b: &mut Budget) -> Result<(Vec<Entry>, String), Refusal> {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.zip");
        std::fs::write(&p, bytes).unwrap();
        let mut r = ZipReader::open(&p, enc)?;
        let v = r.list(b)?;
        Ok((v, r.encoding.clone()))
    }

    fn list(bytes: &[u8]) -> (Vec<Entry>, String) {
        list_with(bytes, None, &mut budget()).unwrap()
    }

    fn paths(v: &[Entry]) -> Vec<String> {
        v.iter().filter(|e| !e.is_dir).map(|e| e.path.clone()).collect()
    }

    #[test]
    fn list_reads_sizes_folders_and_flags_without_decompressing() {
        let (v, enc) = list(&zip_of(&[("Harbor/", b""), ("Harbor/Mira.md", &vec![b'a'; 5000]), ("readme.txt", b"hi")]));
        assert_eq!(enc, "utf8");
        assert_eq!(v.len(), 3);
        assert!(v[0].is_dir && v[0].path == "Harbor");
        assert_eq!((v[1].path.as_str(), v[1].size), ("Harbor/Mira.md", 5000));
        assert!(v[1].packed > 0 && v[1].packed < 5000, "deflated");
        assert!(v.iter().all(|e| e.refused.is_none() && e.special.is_none() && !e.encrypted));
    }

    #[test]
    fn cyrillic_names_flagged_unflagged_cp866_and_cp1251() {
        // flagged UTF-8 (zip 2's writer)
        let (v, enc) = list(&zip_of(&[("Персонажи/Мира.md", b"x")]));
        assert_eq!((enc.as_str(), paths(&v)), ("utf8", vec!["Персонажи/Мира.md".to_string()]));
        // UTF-8 bytes without the flag: still UTF-8
        let n = "Персонажи/Мира.md".as_bytes();
        let (v, enc) = list(&zip_raw_names(&[(n, b"x")]));
        assert_eq!((enc.as_str(), paths(&v)), ("utf8", vec!["Персонажи/Мира.md".to_string()]));
        // CP866 (Windows Explorer on a Russian system), no flag
        let (a, b, c) = (cp866("Персонажи/Мира.md"), cp866("Локации/Гавань.md"), cp866("Заметки.txt"));
        let z = zip_raw_names(&[(&a, b"1"), (&b, b"2"), (&c, b"3")]);
        let (v, enc) = list(&z);
        assert_eq!(enc, "cp866");
        assert_eq!(paths(&v), vec!["Персонажи/Мира.md", "Локации/Гавань.md", "Заметки.txt"]);
        // the same bytes read as CP1251 when the GM says so (and the raw bytes are kept for that)
        let (v, enc) = list_with(&z, Some("cp1251"), &mut budget()).unwrap();
        assert_eq!(enc, "cp1251");
        assert_ne!(paths(&v)[0], "Персонажи/Мира.md");
        assert_eq!(v[0].raw_name, a);
        // CP1251 (WinRAR / 7-Zip on a Russian system)
        let (a, b) = (cp1251("Фракции/Стража порта.md"), cp1251("Заметки сессии 3.txt"));
        let (v, enc) = list(&zip_raw_names(&[(&a, b"1"), (&b, b"2")]));
        assert_eq!(enc, "cp1251");
        assert_eq!(paths(&v), vec!["Фракции/Стража порта.md", "Заметки сессии 3.txt"]);
        // a Backslash path as old Windows tools write it
        let a = cp866("Папка\\Файл.md");
        let (v, _) = list(&zip_raw_names(&[(&a, b"1"), (&cp866("Папка\\Второй.md"), b"2")]));
        assert_eq!(paths(&v)[0], "Папка/Файл.md");
    }

    #[test]
    fn the_unicode_path_extra_field_is_trusted() {
        // Info-ZIP 0x7075: version 1, CRC32 of the header name, the UTF-8 name
        let old = cp866("Мира.md");
        let new = "Мира.md".as_bytes();
        let mut extra = vec![0x75, 0x70];
        extra.extend(((1 + 4 + new.len()) as u16).to_le_bytes());
        extra.push(1);
        extra.extend(crc32(&old).to_le_bytes());
        extra.extend(new);
        let mut e = ZE::new(&old, b"x");
        e.extra = &extra;
        let (v, enc) = list(&zip_raw(&[e]));
        assert_eq!((enc.as_str(), paths(&v)), ("utf8", vec!["Мира.md".to_string()]));
    }

    #[test]
    fn unsafe_names_are_refused_and_listed() {
        let z = zip_raw_names(&[
            (b"../evil.md", b"x"),
            (b"/abs.md", b"x"),
            (b"a/../../b.md", b"x"),
            (b"C:\\win\\x.md", b"x"),
            (b"back\\..\\slash.md", b"x"),
            (b"ctrl\x07.md", b"x"),
            (b"ok/fine.md", b"x"),
        ]);
        let (v, _) = list(&z);
        let by = |p: &str| v.iter().find(|e| e.path == p).unwrap_or_else(|| panic!("no {p}: {:?}", paths(&v))).clone();
        assert!(v.iter().any(|e| e.path.contains("slash.md") && e.refused.is_some()), "a backslash name with .. is refused");
        assert!(by("../evil.md").refused.as_ref().unwrap().contains("goes up a folder"));
        assert!(by("a/../../b.md").refused.is_some());
        assert!(v.iter().any(|e| e.path.starts_with("ctrl") && e.refused.as_ref().is_some_and(|r| r.contains("control"))));
        // absolute and drive-letter names are cleaned, with a note
        let abs = by("abs.md");
        assert!(abs.refused.is_none() && abs.notes.iter().any(|n| n.contains("slash")), "{abs:?}");
        let win = by("win/x.md");
        assert!(win.refused.is_none() && win.notes.iter().any(|n| n.contains("drive")));
        assert!(by("ok/fine.md").refused.is_none());
        // nothing keeps a dangerous path
        assert!(v.iter().all(|e| e.refused.is_some() || (!e.path.starts_with('/') && !e.path.split('/').any(|c| c == ".."))));
    }

    #[test]
    fn symlinks_and_encrypted_entries_are_listed_but_not_usable() {
        let (v, _) = list(&zip_with_symlink());
        let link = v.iter().find(|e| e.path == "link.md").unwrap();
        assert_eq!(link.special, Some("a symbolic link"));
        assert!(link.refused.as_ref().unwrap().contains("symbolic link"));
        assert!(v.iter().find(|e| e.path == "note.md").unwrap().refused.is_none());
        let mut e = ZE::new(b"secret.md", b"ciphertext");
        e.flags = 1;
        let (v, _) = list(&zip_raw(&[e, ZE::new(b"open.md", b"x")]));
        assert!(v[0].encrypted && v[0].refused.as_ref().unwrap().contains("password-protected"));
        assert!(!v[1].encrypted);
        // device / fifo modes
        let mut d = ZE::new(b"dev", b"");
        d.attrs = 0o060644 << 16;
        let mut f = ZE::new(b"pipe", b"");
        f.attrs = 0o010644 << 16;
        let (v, _) = list(&zip_raw(&[d, f]));
        assert_eq!((v[0].special, v[1].special), (Some("a device file"), Some("a named pipe")));
    }

    #[test]
    fn a_bomb_by_ratio_is_refused_per_entry() {
        // headers claim 300 MB from 40 bytes (nothing is decompressed while listing)
        let mut e = ZE::new(b"bomb.txt", b"0123456789012345678901234567890123456789");
        e.claim_size = Some(300 * 1024 * 1024);
        let (v, _) = list(&zip_raw(&[e, ZE::new(b"fine.txt", b"hi")]));
        assert!(v[0].refused.as_ref().unwrap().contains("zip bomb"), "{:?}", v[0]);
        assert!(v[1].refused.is_none());
    }

    #[test]
    fn a_bomb_by_total_size_refuses_the_archive() {
        let mut l = Limits::default();
        l.max_declared_total = 10_000;
        let mut b = Budget::new(l, 600, Arc::new(AtomicBool::new(false)));
        let big = vec![b'a'; 6000];
        let e = list_with(&zip_of(&[("a.txt", &big), ("b.txt", &big)]), None, &mut b).unwrap_err();
        assert_eq!(e.status, 413);
        assert!(e.message.contains("unpacks to more than"), "{}", e.message);
        // the default 2 GiB: three members that each claim 800 MiB with a believable packed size
        let mut es: Vec<ZE> = Vec::new();
        let data = [0u8; 8];
        for n in [&b"a"[..], b"b", b"c"] {
            let mut e = ZE::new(n, &data);
            e.claim_size = Some(800 * 1024 * 1024);
            e.claim_packed = Some(8 * 1024 * 1024);
            es.push(e);
        }
        let e = list_with(&zip_raw(&es), None, &mut budget()).unwrap_err();
        assert!(e.message.contains("unpacks to more than 2 GB"), "{}", e.message);
    }

    #[test]
    fn too_many_entries_and_files_refuse_the_archive() {
        let names: Vec<String> = (0..12).map(|i| format!("f{i}.md")).collect();
        let es: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
        let z = zip_of(&es);
        let mut l = Limits::default();
        l.max_entries = 10;
        let e = list_with(&z, None, &mut Budget::new(l, 600, Arc::new(AtomicBool::new(false)))).unwrap_err();
        assert!(e.message.contains("more than the 10"), "{}", e.message);
        let mut l = Limits::default();
        l.max_files = 5;
        let e = list_with(&z, None, &mut Budget::new(l, 600, Arc::new(AtomicBool::new(false)))).unwrap_err();
        assert!(e.message.contains("more than 5 files"), "{}", e.message);
    }

    #[test]
    fn case_colliding_names_are_flagged_and_the_zip_library_collapses_exact_duplicates() {
        // the zip crate keeps one entry per exact name (a second "a/Mira.md" is not reachable through it), so the duplicate rule is exercised in
        // safety.rs and for 7z; here the case collision (kept, flagged) is what the listing shows
        let (v, _) = list(&zip_raw_names(&[(b"a/Mira.md", b"1"), (b"a/Mira.md", b"2"), (b"a/mira.md", b"3"), (b"b.md", b"4")]));
        let names = paths(&v);
        assert_eq!(names.iter().filter(|p| *p == "a/Mira.md").count(), 1);
        let mira = v.iter().find(|e| e.path == "a/Mira.md").unwrap();
        let lower = v.iter().find(|e| e.path == "a/mira.md").unwrap();
        assert!(mira.case_collision && lower.case_collision && !v.iter().find(|e| e.path == "b.md").unwrap().case_collision);
        assert!(mira.refused.is_none() && lower.refused.is_none(), "case collisions are kept: files are never written by name");
    }

    #[test]
    fn a_truncated_or_junk_zip_is_refused_plainly() {
        let z = zip_of(&[("a.md", &vec![b'q'; 4000]), ("b.md", b"two")]);
        for cut in [z.len() / 2, z.len() - 10, 10] {
            let e = list_with(&z[..cut], None, &mut budget()).unwrap_err();
            assert_eq!((e.status, e.message.as_str()), (422, DAMAGED), "cut at {cut}");
        }
        assert!(list_with(b"PK\x03\x04 and then nothing a zip has", None, &mut budget()).is_err());
    }

    #[test]
    fn extraction_writes_generated_names_and_isolates_failures() {
        let mut enc = ZE::new(b"secret.md", b"ciphertext");
        enc.flags = 1;
        let z = zip_raw(&[ZE::new(b"../../evil.md", b"EVIL"), ZE::new("Мира.md".as_bytes(), "Капитан".as_bytes()), enc, ZE::new(b"b.md", b"bee")]);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.zip");
        std::fs::write(&p, &z).unwrap();
        let mut r = ZipReader::open(&p, None).unwrap();
        let mut b = budget();
        let v = r.list(&mut b).unwrap();
        let tmp = d.path().join("out");
        std::fs::create_dir(&tmp).unwrap();
        let wanted: Vec<usize> = v.iter().filter(|e| e.refused.is_none()).map(|e| e.idx).collect();
        assert_eq!(wanted, vec![1, 3]);
        let mut all = wanted.clone();
        all.push(2); // an encrypted member asked for anyway: fails alone
        let res = r.extract(&all, &tmp, &mut b).unwrap();
        assert_eq!(res.len(), 3);
        assert_eq!(res[0].1, Ok("Капитан".len() as u64));
        assert_eq!(res[1].1, Ok(3));
        assert!(res[2].1.as_ref().unwrap_err().contains("password-protected"));
        assert_eq!(std::fs::read(tmp.join("m1.bin")).unwrap(), "Капитан".as_bytes());
        assert_eq!(std::fs::read(tmp.join("m3.bin")).unwrap(), b"bee");
        let mut names: Vec<String> = std::fs::read_dir(&tmp).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        names.sort();
        assert_eq!(names, vec!["m1.bin", "m3.bin"], "only generated names, nothing from the archive");
        assert!(!d.path().join("evil.md").exists() && !d.path().parent().unwrap().join("evil.md").exists());
        assert_eq!(b.written, "Капитан".len() as u64 + 3);
    }

    #[test]
    fn extraction_stops_when_the_batch_is_cancelled() {
        let z = zip_of(&[("a.md", b"aaa"), ("b.md", b"bbb")]);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.zip");
        std::fs::write(&p, &z).unwrap();
        let mut r = ZipReader::open(&p, None).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut b = Budget::new(Limits::default(), 600, cancel.clone());
        r.list(&mut b).unwrap();
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let res = r.extract(&[0, 1], d.path(), &mut b).unwrap();
        assert!(res.iter().all(|(_, r)| r.is_err()));
        assert!(!d.path().join("m0.bin").exists());
    }

    #[test]
    fn a_zip64_archive_is_read() {
        let mut buf = Vec::new();
        {
            use std::io::Write;
            let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            zw.start_file("big.md", zip::write::SimpleFileOptions::default().large_file(true)).unwrap();
            zw.write_all(b"zip64 entry").unwrap();
            zw.finish().unwrap();
        }
        let (v, _) = list(&buf);
        assert_eq!((v[0].path.as_str(), v[0].size), ("big.md", 11));
    }
}
