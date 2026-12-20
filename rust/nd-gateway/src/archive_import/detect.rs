//! What kind of archive an upload is, by what its first bytes say (never by its name alone), and the plain message for the ones that cannot be opened
//! (docs/IMPORT_PLAN.md IM-05).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
    Rar,
    Tar,
    Gzip,
    Bzip2,
    Xz,
    Other,
}

impl Format {
    /// the word stored in `archive_imports.format`
    pub fn word(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::Rar => "rar",
            Format::Tar => "tar",
            Format::Gzip => "gzip",
            Format::Bzip2 => "bzip2",
            Format::Xz => "xz",
            Format::Other => "other",
        }
    }
}

/// `head` is the first bytes of the file (at least 512 when the file has them), `name` the uploaded name (used only for a tar without the `ustar` mark).
pub fn sniff(head: &[u8], name: &str) -> Format {
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") || head.starts_with(b"PK\x07\x08") {
        return Format::Zip;
    }
    if head.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return Format::SevenZ;
    }
    // RAR 1.5-4.x and RAR 5.0
    if head.starts_with(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00]) || head.starts_with(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00]) {
        return Format::Rar;
    }
    if head.starts_with(&[0x1F, 0x8B]) {
        return Format::Gzip;
    }
    if head.starts_with(b"BZh") {
        return Format::Bzip2;
    }
    if head.starts_with(&[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00]) {
        return Format::Xz;
    }
    if (head.len() >= 262 && &head[257..262] == b"ustar") || name.to_lowercase().ends_with(".tar") {
        return Format::Tar;
    }
    Format::Other
}

/// Whether this version opens the format.
pub fn supported(f: Format) -> bool {
    matches!(f, Format::Zip | Format::SevenZ) || (cfg!(feature = "rar") && f == Format::Rar)
}

/// The refusal for a format that cannot be opened: (status, plain message).
pub fn refusal(f: Format) -> (u16, &'static str) {
    match f {
        Format::Rar => (415, "This is a RAR archive. This version cannot open RAR files (it was built without RAR support): repack it as .zip or .7z and upload that."),
        Format::Tar | Format::Gzip | Format::Bzip2 | Format::Xz => (415, "tar and gzip archives (.tar, .tar.gz, .tgz, .bz2, .xz) are not supported yet: repack it as .zip or .7z and upload that."),
        _ => (415, if cfg!(feature = "rar") { "This file is not an archive nd-world can open (.zip, .7z or .rar)." } else { "This file is not an archive nd-world can open (.zip or .7z)." }),
    }
}

/// The extensions the dialog offers.
pub fn formats() -> Vec<&'static str> {
    if cfg!(feature = "rar") { vec![".zip", ".7z", ".rar"] } else { vec![".zip", ".7z"] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_are_told_apart() {
        assert_eq!(sniff(b"PK\x03\x04rest", "a.zip"), Format::Zip);
        assert_eq!(sniff(b"PK\x05\x06\0\0", "empty.zip"), Format::Zip);
        assert_eq!(sniff(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 4], "a.7z"), Format::SevenZ);
        assert_eq!(sniff(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00, 1, 2], "a.rar"), Format::Rar);
        assert_eq!(sniff(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00, 1], "a.rar"), Format::Rar);
        assert_eq!(sniff(&[0x1F, 0x8B, 8], "a.tar.gz"), Format::Gzip);
        assert_eq!(sniff(b"BZh91AY", "a.bz2"), Format::Bzip2);
        assert_eq!(sniff(&[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00], "a.xz"), Format::Xz);
        let mut tar = vec![0u8; 512];
        tar[257..262].copy_from_slice(b"ustar");
        assert_eq!(sniff(&tar, "x"), Format::Tar);
        assert_eq!(sniff(b"just text", "notes.txt"), Format::Other);
        assert_eq!(sniff(b"just text", "renamed.zip"), Format::Other, "the name alone never makes a zip");
    }

    #[test]
    fn only_zip_and_7z_are_supported() {
        assert!(supported(Format::Zip) && supported(Format::SevenZ));
        assert_eq!(supported(Format::Rar), cfg!(feature = "rar"), "RAR is read only when the build has the rar feature");
        for f in [Format::Tar, Format::Gzip, Format::Bzip2, Format::Xz, Format::Other] {
            assert!(!supported(f));
        }
        assert!(refusal(Format::Rar).1.contains("repack it as .zip or .7z"));
        assert_eq!(formats().contains(&".rar"), cfg!(feature = "rar"));
    }
}
