//! The zip an export is written into, streamed to the browser while it is made (docs/IMPORT_PLAN.md EX-02). `ChanWriter` is the same one the Full Backup
//! uses: it hands the zip to the response in 256 KiB pieces and blocks while the client reads slower than the zip is made.

use std::collections::HashSet;
use std::io::Write;

/// Bytes handed to the response at a time.
pub const CHUNK: usize = 256 * 1024;

/// A `Write` that hands the zip to the response in `CHUNK` pieces.
pub struct ChanWriter {
    tx: tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>,
    buf: Vec<u8>,
}

impl ChanWriter {
    pub fn new(tx: tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>) -> Self {
        ChanWriter { tx, buf: Vec::with_capacity(CHUNK) }
    }
}

impl Write for ChanWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        if self.buf.len() >= CHUNK {
            self.flush()?;
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let piece = bytes::Bytes::from(std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK)));
        self.tx.blocking_send(Ok(piece)).map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the download was closed"))
    }
}

/// Media that is compressed already goes in stored: deflating it again costs minutes on a big instance and saves nothing.
pub fn stored_kind(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "avif" | "gif" | "mp3" | "mp4" | "m4a" | "webm" | "ogg" | "opus" | "mkv" | "mov"
        | "wav" | "flac" | "zip" | "gz" | "7z" | "pdf" | "glb")
}

/// Most characters of one path component of an entry.
pub const MAX_COMPONENT: usize = 120;

/// One path component: `/ \ : * ? " < > |` and control characters become `_`, Cyrillic and every other letter stay, at most `MAX_COMPONENT` characters,
/// never empty, never `.` or `..`.
pub fn safe_component(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c }).collect();
    let t: String = cleaned.trim().chars().take(MAX_COMPONENT).collect();
    let t = t.trim_end_matches(['.', ' ']).to_string();
    if t.is_empty() || t == "." || t == ".." { "_".to_string() } else { t }
}

/// A path that is not in `used` yet (compared without case): a collision gets ` (2)`, ` (3)`… before the extension.
pub fn unique_path(used: &mut HashSet<String>, path: &str) -> String {
    let (stem, ext) = match path.rsplit_once('.') {
        Some((s, e)) if !e.contains('/') && !s.is_empty() && !s.ends_with('/') => (s.to_string(), format!(".{e}")),
        _ => (path.to_string(), String::new()),
    };
    let mut n = 1;
    let mut candidate = path.to_string();
    while !used.insert(candidate.to_lowercase()) {
        n += 1;
        candidate = format!("{stem} ({n}){ext}");
    }
    candidate
}

/// A zip being written: entries with the export's own timestamp, stored for media, deflated for text, names unique.
pub struct ZipOut<W: Write> {
    zf: zip9::ZipWriter<zip9::write::StreamWriter<W>>,
    stamp: zip9::DateTime,
    pub names: Vec<String>,
}

fn io_err(e: zip9::result::ZipError) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

impl<W: Write> ZipOut<W> {
    /// `unix_secs` is the export's start; every entry carries it, so two exports of unchanged data differ only where the content does.
    pub fn new(w: W, unix_secs: u64) -> Self {
        let (y, m, d) = crate::export::civil_from_days((unix_secs / 86400) as i64);
        let rem = unix_secs % 86400;
        let stamp = zip9::DateTime::from_date_and_time(y.clamp(1980, 2107) as u16, m as u8, d as u8, (rem / 3600) as u8, (rem % 3600 / 60) as u8, (rem % 60 / 2 * 2) as u8).unwrap_or_default();
        ZipOut { zf: zip9::ZipWriter::new_stream(w), stamp, names: vec![] }
    }

    fn opts(&self, name: &str, size: u64) -> zip9::write::SimpleFileOptions {
        zip9::write::SimpleFileOptions::default()
            .compression_method(if stored_kind(name) { zip9::CompressionMethod::Stored } else { zip9::CompressionMethod::Deflated })
            .last_modified_time(self.stamp)
            .large_file(size >= 0xFFFF_0000)
    }

    pub fn add_bytes(&mut self, name: &str, data: &[u8]) -> std::io::Result<()> {
        let o = self.opts(name, data.len() as u64);
        self.zf.start_file(name, o).map_err(io_err)?;
        self.zf.write_all(data)?;
        self.names.push(name.to_string());
        Ok(())
    }

    /// A file of the instance (a picture, a clip). A file that has gone is `Ok(false)`: the export goes on without it.
    pub fn add_file(&mut self, name: &str, path: &std::path::Path) -> std::io::Result<bool> {
        let Ok(mut f) = std::fs::File::open(path) else { return Ok(false) };
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        let o = self.opts(name, size);
        self.zf.start_file(name, o).map_err(io_err)?;
        std::io::copy(&mut f, &mut self.zf)?;
        self.names.push(name.to_string());
        Ok(true)
    }

    pub fn finish(self) -> std::io::Result<W> {
        self.zf.finish().map(|w| w.into_inner()).map_err(io_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_names_are_safe_and_keep_cyrillic() {
        assert_eq!(safe_component("a/b\\c:d*e?f\"g<h>i|j\u{7}k"), "a_b_c_d_e_f_g_h_i_j_k");
        assert_eq!(safe_component("Мира Сорокина"), "Мира Сорокина");
        assert_eq!(safe_component(".."), "_");
        assert_eq!(safe_component("  "), "_");
        assert_eq!(safe_component(&"я".repeat(300)).chars().count(), MAX_COMPONENT);
        assert_eq!(safe_component("name. "), "name");
    }

    #[test]
    fn collisions_get_a_counter_before_the_extension() {
        let mut used = HashSet::new();
        assert_eq!(unique_path(&mut used, "A/Mira.md"), "A/Mira.md");
        assert_eq!(unique_path(&mut used, "A/mira.md"), "A/mira (2).md");
        assert_eq!(unique_path(&mut used, "A/Mira.md"), "A/Mira (3).md");
        assert_eq!(unique_path(&mut used, "A/Plain"), "A/Plain");
        assert_eq!(unique_path(&mut used, "A/Plain"), "A/Plain (2)");
    }
}

/// Counts the bytes that pass through (the size of the finished export, for the log).
pub struct CountWriter<W: Write> {
    pub inner: W,
    pub n: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl<W: Write> Write for CountWriter<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let k = self.inner.write(data)?;
        self.n.fetch_add(k as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(k)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
