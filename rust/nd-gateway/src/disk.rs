//! Free-disk checks: uploads and snapshots are refused before they can fill the data folder.
use std::path::Path;

/// Bytes available to an unprivileged writer on the filesystem holding `path`, or None when it cannot be read.
pub fn free_bytes(path: &Path) -> Option<u64> {
    let c = std::ffi::CString::new(path.to_str()?).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// Space that must stay free after a write: `ND_MIN_FREE_MB` (default 512) in bytes.
pub fn reserve_bytes() -> u64 {
    std::env::var("ND_MIN_FREE_MB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(512)
        .saturating_mul(1024 * 1024)
}

/// The nearest existing folder at or above `path` (a snapshot folder may not exist yet).
pub fn existing_dir(path: &Path) -> &Path {
    let mut p = path;
    while !p.exists() {
        match p.parent() {
            Some(q) if !q.as_os_str().is_empty() => p = q,
            _ => return Path::new("."),
        }
    }
    p
}

/// Whether a copy of the database (twice its size, plus the reserve) fits next to `dir`. Unknown free space counts as fitting.
pub fn snapshot_fits(db_path: &Path, dir: &Path) -> bool {
    let size = std::fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);
    match free_bytes(existing_dir(dir)) {
        Some(free) => free >= size.saturating_mul(2).saturating_add(reserve_bytes()),
        None => true,
    }
}

pub fn mb(n: u64) -> u64 {
    n.div_ceil(1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_bytes_reads_a_real_folder() {
        let d = tempfile::tempdir().unwrap();
        assert!(free_bytes(d.path()).unwrap() > 0);
        assert!(free_bytes(&d.path().join("nope")).is_none());
        assert_eq!(existing_dir(&d.path().join("a/b")), d.path());
    }
}
