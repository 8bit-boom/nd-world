//! Archives built inside the tests (docs/IMPORT_PLAN.md 3.6): no binary fixtures, no outside program. Shared by `tests/archive_import*.rs` and by the unit tests
//! in `src/archive_import/` (which include this file by path).
#![allow(dead_code)]

use std::io::{Cursor, Write};

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for b in data {
        crc ^= *b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// One entry of a hand-written zip: the raw name bytes (no UTF-8 flag unless `flags` has bit 11), stored without compression.
#[derive(Clone)]
pub struct ZE<'a> {
    pub name: &'a [u8],
    pub data: &'a [u8],
    pub flags: u16,
    /// the high 16 bits are the unix mode (0o120777 << 16 is a symlink)
    pub attrs: u32,
    pub extra: &'a [u8],
    /// what the headers claim (a lying archive); None = the real sizes
    pub claim_size: Option<u32>,
    pub claim_packed: Option<u32>,
}

impl<'a> ZE<'a> {
    pub fn new(name: &'a [u8], data: &'a [u8]) -> ZE<'a> {
        ZE { name, data, flags: 0, attrs: 0, extra: &[], claim_size: None, claim_packed: None }
    }
}

fn u16le(v: &mut Vec<u8>, n: u16) {
    v.extend(n.to_le_bytes());
}

fn u32le(v: &mut Vec<u8>, n: u32) {
    v.extend(n.to_le_bytes());
}

/// A zip written by hand, so names can be any bytes (zip 2's writer marks every non-ASCII name as UTF-8), flags and sizes can lie.
pub fn zip_raw(entries: &[ZE]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for e in entries {
        let offset = out.len() as u32;
        let crc = crc32(e.data);
        let (usize_, csize) = (e.claim_size.unwrap_or(e.data.len() as u32), e.claim_packed.unwrap_or(e.data.len() as u32));
        u32le(&mut out, 0x0403_4b50);
        u16le(&mut out, 20);
        u16le(&mut out, e.flags);
        u16le(&mut out, 0);
        u16le(&mut out, 0);
        u16le(&mut out, 33);
        u32le(&mut out, crc);
        u32le(&mut out, csize);
        u32le(&mut out, usize_);
        u16le(&mut out, e.name.len() as u16);
        u16le(&mut out, e.extra.len() as u16);
        out.extend(e.name);
        out.extend(e.extra);
        out.extend(e.data);
        u32le(&mut central, 0x0201_4b50);
        u16le(&mut central, (3 << 8) | 20);
        u16le(&mut central, 20);
        u16le(&mut central, e.flags);
        u16le(&mut central, 0);
        u16le(&mut central, 0);
        u16le(&mut central, 33);
        u32le(&mut central, crc);
        u32le(&mut central, csize);
        u32le(&mut central, usize_);
        u16le(&mut central, e.name.len() as u16);
        u16le(&mut central, e.extra.len() as u16);
        u16le(&mut central, 0);
        u16le(&mut central, 0);
        u16le(&mut central, 0);
        u32le(&mut central, e.attrs);
        u32le(&mut central, offset);
        central.extend(e.name);
        central.extend(e.extra);
    }
    let cd_offset = out.len() as u32;
    out.extend(&central);
    u32le(&mut out, 0x0605_4b50);
    u16le(&mut out, 0);
    u16le(&mut out, 0);
    u16le(&mut out, entries.len() as u16);
    u16le(&mut out, entries.len() as u16);
    u32le(&mut out, central.len() as u32);
    u32le(&mut out, cd_offset);
    u16le(&mut out, 0);
    out
}

/// Entries with raw name bytes and no flags: `[(name bytes, data)]`.
pub fn zip_raw_names(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
    zip_raw(&entries.iter().map(|(n, d)| ZE::new(n, d)).collect::<Vec<_>>())
}

/// A normal zip from zip 2's writer (deflated; non-ASCII names are flagged UTF-8). A name ending in `/` is a folder.
pub fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut z = zip::ZipWriter::new(Cursor::new(&mut buf));
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            if name.ends_with('/') {
                z.add_directory(*name, opt).unwrap();
            } else {
                z.start_file(*name, opt).unwrap();
                z.write_all(data).unwrap();
            }
        }
        z.finish().unwrap();
    }
    buf
}

/// A zip whose first entry is a symbolic link (unix mode 0o120777).
pub fn zip_with_symlink() -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut z = zip::ZipWriter::new(Cursor::new(&mut buf));
        let opt = zip::write::SimpleFileOptions::default();
        z.start_file("note.md", opt).unwrap();
        z.write_all(b"# Note\nText").unwrap();
        z.add_symlink("link.md", "/etc/passwd", opt).unwrap();
        z.finish().unwrap();
    }
    buf
}

/// A 7z with LZMA2 (the writer's default), one block per file (non-solid).
pub fn seven_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    for (name, data) in entries {
        w.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(Cursor::new(data.to_vec()))).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// A solid 7z: all the files in one block.
pub fn seven_solid(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    let list: Vec<sevenz_rust2::ArchiveEntry> = entries.iter().map(|(n, _)| sevenz_rust2::ArchiveEntry::new_file(n)).collect();
    let readers: Vec<sevenz_rust2::SourceReader<Cursor<Vec<u8>>>> = entries.iter().map(|(_, d)| sevenz_rust2::SourceReader::new(Cursor::new(d.to_vec()))).collect();
    w.push_archive_entries(list, readers).unwrap();
    w.finish().unwrap().into_inner()
}

/// A 7z with AES-256 content and encrypted header (password protected).
pub fn seven_encrypted(entries: &[(&str, &[u8])], password: &str, encrypt_header: bool) -> Vec<u8> {
    let mut w = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![sevenz_rust2::encoder_options::AesEncoderOptions::new(password.into()).into(), sevenz_rust2::encoder_options::Lzma2Options::from_level(5).into()]);
    w.set_encrypt_header(encrypt_header);
    for (name, data) in entries {
        w.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(Cursor::new(data.to_vec()))).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// A 7z whose content coder id was changed to `new_id` (one byte) after writing, with the header CRCs fixed: a method nd-world does not read.
/// Only works while the header is stored plain (a few tiny files). Panics when no LZMA2 coder is found.
pub fn seven_with_method(entries: &[(&str, &[u8])], new_id: u8) -> Vec<u8> {
    let mut b = seven_of(entries);
    let off = u64::from_le_bytes(b[12..20].try_into().unwrap()) as usize + 32;
    let len = u64::from_le_bytes(b[20..28].try_into().unwrap()) as usize;
    assert_eq!(b[off], 0x01, "the header must be plain (kHeader) for this helper");
    let hits: Vec<usize> = (off..off + len - 2).filter(|i| b[*i..*i + 3] == [0x21, 0x21, 0x01]).collect();
    assert!(!hits.is_empty(), "an LZMA2 coder in the header");
    for h in hits {
        b[h + 1] = new_id;
    }
    let crc = crc32(&b[off..off + len]);
    b[28..32].copy_from_slice(&crc.to_le_bytes());
    let crc = crc32(&b[12..32]);
    b[8..12].copy_from_slice(&crc.to_le_bytes());
    b
}

/// A 7z with Delta and BCJ filters chained before LZMA2 is not needed; this is a plain Copy (stored) archive.
pub fn seven_copy(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![sevenz_rust2::EncoderConfiguration::new(sevenz_rust2::EncoderMethod::COPY)]);
    for (name, data) in entries {
        w.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(Cursor::new(data.to_vec()))).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// CP866 / CP1251 bytes of a Russian name.
pub fn cp866(s: &str) -> Vec<u8> {
    encoding_rs::IBM866.encode(s).0.into_owned()
}

pub fn cp1251(s: &str) -> Vec<u8> {
    encoding_rs::WINDOWS_1251.encode(s).0.into_owned()
}
