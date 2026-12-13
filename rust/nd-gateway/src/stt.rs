//! Speech-to-text for the gateway's audio jobs (app/ai.py `transcribe_audio` and its helpers, app/unsloth_extras.py `stt`): a recording
//! longer than STT_CHUNK_SECONDS x 1.5 is split by ffmpeg into ~STT_CHUNK_SECONDS pieces, each piece goes to Unsloth Studio's
//! `/v1/audio/transcriptions` (re-encoded to Opus - or MP3 when Studio refuses Opus - and split again when it would pass Studio's 25 MiB
//! limit), a checkpoint is written after each piece, and runs of 4 or more identical lines are collapsed.

use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ai::Backend;

const STUDIO_MAX_BYTES: u64 = 23 * 1024 * 1024;
const STUDIO_CHUNK_SECONDS: f64 = 600.0;

/// `SttError`: the message, and the transcript of the pieces done before it
pub struct SttError {
    pub message: String,
    pub partial: String,
    /// the same audio may succeed later (Studio unreachable, overloaded, restarting): the live recording waits and retries instead of stopping
    pub retryable: bool,
}

fn err(message: impl Into<String>) -> SttError {
    SttError { message: message.into(), partial: String::new(), retryable: false }
}

/// STT_CHUNK_SECONDS (or WHISPER_CHUNK_SECONDS), at least 60, default 10 minutes
pub fn chunk_seconds() -> f64 {
    let v = std::env::var("STT_CHUNK_SECONDS").ok().filter(|v| !v.is_empty()).or_else(|| std::env::var("WHISPER_CHUNK_SECONDS").ok().filter(|v| !v.is_empty()));
    v.and_then(|v| v.parse::<f64>().ok()).unwrap_or(600.0).max(60.0)
}

/// `_collapse_repeated_transcript_lines`: a run of 4+ identical lines kept once
pub fn collapse_repeats(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut out, mut i) = (vec![], 0);
    while i < lines.len() {
        let mut j = i;
        while j < lines.len() && lines[j] == lines[i] {
            j += 1;
        }
        if j - i >= 4 { out.push(lines[i]) } else { out.extend(&lines[i..j]) }
        i = j;
    }
    out.join("\n")
}

/// `_probe_audio_duration`: seconds, via ffprobe
pub async fn duration(path: &Path) -> Option<f64> {
    let out = tokio::process::Command::new("ffprobe").args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"]).arg(path)
        .stderr(std::process::Stdio::null()).output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// The loudest sample of a file in dB (ffmpeg `volumedetect`, `max_volume: -NN.N dB`), or None when ffmpeg is missing or cannot read it.
/// The live recorder uses it to confirm a segment the browser called silent before the GPU is spared.
/// Without ffmpeg (or when it cannot read the file) a 16-bit PCM WAV is measured here, see `wav_max_db`.
pub async fn max_volume_db(path: &Path) -> Option<f64> {
    let ff = match tokio::process::Command::new("ffmpeg").args(["-hide_banner", "-nostats", "-i"]).arg(path).args(["-af", "volumedetect", "-f", "null", "-"])
        .stdout(std::process::Stdio::null()).output().await
    {
        Ok(out) if out.status.success() => parse_max_volume(&String::from_utf8_lossy(&out.stderr)),
        _ => None,
    };
    if ff.is_some() {
        return ff;
    }
    let p = path.to_path_buf();
    tokio::task::spawn_blocking(move || std::fs::read(&p).ok().and_then(|b| wav_max_db(&b))).await.ok().flatten()
}

/// The loudest sample (dBFS) of a 16-bit PCM WAV, any channel count; None for anything else (other formats, a broken header, no samples).
pub fn wav_max_db(bytes: &[u8]) -> Option<f64> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (mut pos, mut pcm16) = (12usize, false);
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body = pos + 8;
        if id == b"fmt " && body + 16 <= bytes.len() {
            let fmt = u16::from_le_bytes(bytes[body..body + 2].try_into().ok()?);
            let bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().ok()?);
            pcm16 = fmt == 1 && bits == 16;
        } else if id == b"data" {
            if !pcm16 {
                return None;
            }
            let end = body.saturating_add(size).min(bytes.len());
            let data = &bytes[body..end];
            if data.len() < 2 {
                return None;
            }
            let peak = data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs() as f64).fold(0.0, f64::max);
            return Some(if peak <= 0.0 { -91.0 } else { 20.0 * (peak / 32768.0).log10() });
        }
        pos = body.saturating_add(size).saturating_add(size & 1);
    }
    None
}

/// `max_volume: -12.3 dB` out of ffmpeg's stderr
pub fn parse_max_volume(stderr: &str) -> Option<f64> {
    let rest = stderr.split("max_volume:").nth(1)?;
    rest.split_whitespace().next()?.parse().ok()
}

/// Well-known Whisper outputs on silence or music (credits and sign-offs learnt from subtitle data), lower-case, without punctuation.
pub const HALLUCINATION_PHRASES: &[&str] = &[
    "редактор субтитров", "субтитры сделал", "субтитры создавал", "продолжение следует", "спасибо за просмотр",
    "корректор", "семкин", "егорова", // the credit line that follows "Редактор субтитров"
    "thank you for watching", "thanks for watching",
    "subtitles by the amara org community", "untertitel im auftrag des zdf", "sous titrage st 501",
];

fn normalise_words(text: &str) -> String {
    let lower: String = text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    lower.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when the text is nothing but known silence-hallucinations: after removing every listed phrase fewer than 3 letters remain.
pub fn hallucination_only(text: &str) -> bool {
    let mut t = format!(" {} ", normalise_words(text));
    if t.trim().is_empty() {
        return false; // nothing at all is not a hallucination, just empty
    }
    let mut phrases: Vec<String> = HALLUCINATION_PHRASES.iter().map(|p| normalise_words(p)).collect();
    phrases.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for p in &phrases {
        t = t.replace(&format!(" {p} "), "  ");
        t = t.replace(&format!(" {p} "), "  "); // the replacement shares a space with a neighbour
    }
    t.chars().filter(|c| c.is_alphabetic()).count() < 3
}

/// `_split_audio_into_chunks`: the pieces (stream-copied) and their folder, or just the file when ffmpeg cannot split it
async fn split(path: &Path, seconds: f64) -> (Vec<PathBuf>, Option<tempfile::TempDir>) {
    let Ok(dir) = tempfile::Builder::new().prefix("nd-stt-chunks-").tempdir() else { return (vec![path.to_path_buf()], None) };
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let pattern = dir.path().join(format!("chunk_%04d{ext}"));
    let ok = tokio::process::Command::new("ffmpeg").args(["-y", "-i"]).arg(path).args(["-f", "segment", "-segment_time", &(seconds as i64).to_string(),
        "-reset_timestamps", "1", "-c", "copy"]).arg(&pattern).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
        .status().await.map(|s| s.success()).unwrap_or(false);
    if !ok {
        return (vec![path.to_path_buf()], None);
    }
    let mut chunks: Vec<PathBuf> = std::fs::read_dir(dir.path()).map(|r| r.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().map(|n| { let n = n.to_string_lossy(); n.starts_with("chunk_") && n.ends_with(&ext) }).unwrap_or(false)).collect()).unwrap_or_default();
    chunks.sort();
    if chunks.is_empty() {
        return (vec![path.to_path_buf()], None);
    }
    (chunks, Some(dir))
}

/// Studio refused an Opus re-encode once (MP3 got through): MP3 from then on, until restart
static OPUS_REJECTED: AtomicBool = AtomicBool::new(false);

fn upload_format() -> &'static str {
    if OPUS_REJECTED.load(Ordering::Relaxed) || std::env::var("STT_UPLOAD_FORMAT").map(|f| f.trim().to_lowercase() == "mp3").unwrap_or(false) { "mp3" } else { "opus" }
}

fn opus_kbps() -> i64 {
    let v = std::env::var("STT_OPUS_BITRATE").unwrap_or_default().trim().to_lowercase();
    match v.strip_suffix('k').filter(|d| !d.is_empty() && d.len() <= 3 && d.bytes().all(|b| b.is_ascii_digit())).and_then(|d| d.parse::<i64>().ok()) {
        Some(n) if n >= 8 => n.min(128),
        _ => 24,
    }
}

enum Failure {
    Stt(SttError),
    OpusUnusable,
}

async fn transcode(path: &Path, dir: &Path, fmt: &str) -> Result<PathBuf, Failure> {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let (out, args): (PathBuf, Vec<String>) = if fmt == "opus" {
        (dir.join(format!("{stem}-nd-stt.ogg")), ["-vn", "-ac", "1", "-ar", "16000", "-c:a", "libopus", "-b:a"].iter().map(|s| s.to_string())
            .chain([format!("{}k", opus_kbps()), "-application".into(), "voip".into(), "-f".into(), "ogg".into()]).collect())
    } else {
        (dir.join(format!("{stem}-nd-stt.mp3")), ["-ac", "1", "-ar", "16000", "-b:a", "64k"].iter().map(|s| s.to_string()).collect())
    };
    let status = tokio::process::Command::new("ffmpeg").args(["-y", "-v", "error", "-i"]).arg(path).args(&args).arg(&out)
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().await;
    match status {
        Err(_) if fmt == "opus" => Err(Failure::OpusUnusable),
        Err(_) => Err(Failure::Stt(err("ffmpeg isn't available in this deployment, so the oversized audio can't be prepared for Studio's 25 MiB limit — convert it to MP3/OGG manually."))),
        Ok(s) if s.success() && out.is_file() => Ok(out),
        Ok(_) if fmt == "opus" => Err(Failure::OpusUnusable),
        Ok(_) => Err(Failure::Stt(err(format!("Re-encoding {} for Studio's 25 MiB limit failed (ffmpeg returned an error — it may be built without the MP3 encoder). Convert it to MP3/OGG manually.",
            path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())))),
    }
}

/// `unsloth_extras._error_message`
pub fn studio_message_pub(bytes: &[u8], status: u16) -> String {
    studio_message(bytes, status)
}

fn studio_message(bytes: &[u8], status: u16) -> String {
    let py = |v: &Value| match v { Value::String(s) => s.clone(), other => other.to_string() };
    let msg = match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(o)) => {
            let mut m = match o.get("error") {
                Some(Value::Object(e)) => e.get("message").filter(|m| crate::edits::py_truthy_pub(Some(m))).map(py).unwrap_or_default(),
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(a)) if !a.is_empty() => a.iter().map(py).collect::<Vec<_>>().join("; "),
                _ => String::new(),
            };
            if m.is_empty() {
                m = match o.get("detail") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(a)) if !a.is_empty() => a.iter().map(|d| d.get("msg").map(py).unwrap_or_else(|| py(d))).collect::<Vec<_>>().join("; "),
                    Some(d @ Value::Object(_)) => d.get("message").filter(|m| crate::edits::py_truthy_pub(Some(m))).map(py).unwrap_or_else(|| d.to_string()),
                    _ => String::new(),
                };
            }
            if m.is_empty() && !o.is_empty() { Value::Object(o).to_string() } else { m }
        }
        Ok(Value::String(s)) if !s.is_empty() => s,
        Ok(v @ Value::Array(_)) if v.as_array().is_some_and(|a| !a.is_empty()) => v.to_string(),
        _ => String::new(),
    };
    let msg = if msg.is_empty() { crate::edits::py_strip_pub(&String::from_utf8_lossy(bytes)) } else { msg };
    if msg.is_empty() { format!("HTTP {status}") } else { msg.chars().take(300).collect() }
}

/// What a request to Studio may carry besides `model` and `file`. Every field is optional and sent only when set: Studio may or may not accept it
/// (the probe in `mic.rs` finds out), and an OpenAI-style server may take a field and ignore it. `temperature` is only used by that probe.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SttOptions {
    pub language: Option<String>,
    pub prompt: Option<String>,
    pub verbose: bool,
    pub temperature: Option<f64>,
}

/// One transcription: the text, and the timed segments when Studio answered `verbose_json` (start s, end s, text)
#[derive(Clone, Debug, Default)]
pub struct SttResult {
    pub text: String,
    pub segments: Option<Vec<(f64, f64, String)>>,
}

/// The multipart body of a transcription request (pure, tested): `model`, then each optional field that is set, then `file`
pub fn multipart_body(boundary: &str, model: &str, filename: &str, audio: &[u8], opts: &SttOptions) -> Vec<u8> {
    let mut body = Vec::with_capacity(audio.len() + 768);
    let mut field = |name: &str, value: &str| body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    field("model", model);
    if let Some(l) = opts.language.as_deref().filter(|l| !l.is_empty()) {
        field("language", l);
    }
    if let Some(p) = opts.prompt.as_deref().filter(|p| !p.is_empty()) {
        field("prompt", p);
    }
    if let Some(t) = opts.temperature {
        field("temperature", &t.to_string());
    }
    if opts.verbose {
        field("response_format", "verbose_json");
    }
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
        filename.replace('"', "%22")).as_bytes());
    body.extend_from_slice(audio);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// `segments[].start/end/text` of a verbose_json answer
fn parse_segments(o: &serde_json::Map<String, Value>) -> Option<Vec<(f64, f64, String)>> {
    let arr = o.get("segments")?.as_array()?;
    Some(arr.iter().filter_map(|s| Some((s.get("start")?.as_f64()?, s.get("end")?.as_f64()?, s.get("text")?.as_str()?.trim().to_string()))).collect())
}

/// `unsloth_extras.stt`: one file to /v1/audio/transcriptions (multipart), its text; Err((status, message))
pub async fn stt_call_pub(b: &Backend, audio: Vec<u8>, filename: &str, model: &str) -> Result<String, (u16, String, bool)> {
    stt_call(b, audio, filename, model).await
}

async fn stt_call(b: &Backend, audio: Vec<u8>, filename: &str, model: &str) -> Result<String, (u16, String, bool)> {
    stt_call_with(b, audio, filename, model, &SttOptions::default()).await.map(|r| r.text)
}

/// The same with options; Err((status, message, retryable))
pub async fn stt_call_with(b: &Backend, audio: Vec<u8>, filename: &str, model: &str, opts: &SttOptions) -> Result<SttResult, (u16, String, bool)> {
    if audio.is_empty() {
        return Err((400, "No audio to transcribe".into(), false));
    }
    let boundary = format!("nd-{:032x}", rand::random::<u128>());
    let body = multipart_body(&boundary, model, filename, &audio, opts);
    let req = hyper::Request::builder().method("POST").uri(format!("{}/v1/audio/transcriptions", b.base_url()))
        .header("authorization", format!("Bearer {}", b.key)).header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(http_body_util::Full::new(bytes::Bytes::from(body))).map_err(|e| (503, e.to_string(), true))?;
    let resp = crate::ai::client().request(req).await.map_err(|e| (503, format!("Unsloth Studio unreachable: ConnectError: {e}"), true))?;
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.map_err(|e| (503, format!("Unsloth Studio unreachable: ReadError: {e}"), true))?.to_bytes();
    if status >= 400 {
        return Err((status, studio_message(&bytes, status), false));
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(o)) => Ok(SttResult { text: o.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string(), segments: if opts.verbose { parse_segments(&o) } else { None } }),
        Ok(_) => Err((502, "Studio returned an unexpected transcription response".into(), false)),
        Err(_) => Err((502, "Studio returned a non-JSON transcription response".into(), false)),
    }
}

/// `_stt_send_parts`: each part in order, the texts joined by newlines
async fn send_parts(b: &Backend, parts: &[PathBuf], opus: bool, model: &str, opts: &SttOptions) -> Result<SttResult, Failure> {
    let mut texts = vec![];
    let mut segments = None;
    for p in parts {
        let audio = tokio::fs::read(p).await.unwrap_or_default();
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        match stt_call_with(b, audio, &name, model, opts).await {
            Ok(r) => {
                if parts.len() == 1 {
                    segments = r.segments; // timed segments only for a single piece (a split recording would need each piece's offset)
                }
                texts.push(crate::edits::py_strip_pub(&r.text))
            }
            Err((status, _, _)) if opus && [400, 415, 422, 500].contains(&status) => return Err(Failure::OpusUnusable),
            Err((status, message, unreachable)) => {
                let mut e = err(format!("Unsloth Studio STT: {message}"));
                e.retryable = unreachable || [408, 425, 429].contains(&status) || status >= 500;
                return Err(Failure::Stt(e));
            }
        }
    }
    Ok(SttResult { text: texts.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n"), segments })
}

async fn reencoded(b: &Backend, path: &Path, duration: f64, fmt: &str, model: &str, opts: &SttOptions) -> Result<SttResult, Failure> {
    let dir = tempfile::Builder::new().prefix("nd-stt-").tempdir().map_err(|e| Failure::Stt(err(e.to_string())))?;
    let small = transcode(path, dir.path(), fmt).await?;
    let size = std::fs::metadata(&small).map(|m| m.len()).unwrap_or(0);
    let mut _split_dir = None;
    let parts = if size <= STUDIO_MAX_BYTES && duration <= STUDIO_CHUNK_SECONDS * 1.5 {
        vec![small]
    } else {
        let plan = if size <= STUDIO_MAX_BYTES { None } else { Some((duration * (STUDIO_MAX_BYTES as f64 / size as f64)).max(30.0)) };
        let (pieces, d) = split(&small, plan.unwrap_or(STUDIO_CHUNK_SECONDS).min(STUDIO_CHUNK_SECONDS)).await;
        _split_dir = d;
        pieces
    };
    send_parts(b, &parts, fmt == "opus", model, opts).await
}

/// `_transcribe_one_file`
pub async fn one_file(b: &Backend, path: &Path, model: &str) -> Result<String, SttError> {
    one_file_with(b, path, model, &SttOptions::default()).await.map(|r| r.text)
}

/// `_transcribe_one_file` with options (language, prompt, verbose segments)
pub async fn one_file_with(b: &Backend, path: &Path, model: &str, opts: &SttOptions) -> Result<SttResult, SttError> {
    if !path.is_file() {
        return Err(err(format!("Audio file not found: {}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())));
    }
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let dur = duration(path).await;
    let unwrap = |r: Result<SttResult, Failure>| match r { Ok(t) => Ok(t), Err(Failure::Stt(e)) => Err(e), Err(Failure::OpusUnusable) => Err(err("Unsloth Studio STT: the audio was refused")) };
    if !(size > STUDIO_MAX_BYTES || dur.is_some_and(|d| d > STUDIO_CHUNK_SECONDS * 1.5)) {
        return unwrap(send_parts(b, &[path.to_path_buf()], false, model, opts).await);
    }
    let Some(d) = dur.filter(|d| *d > 0.0) else {
        return Err(err(format!("{} is {} MiB — over Unsloth Studio's 25 MiB transcription request limit — and its duration couldn't be read to split it (ffmpeg/ffprobe missing?). Convert it to MP3/OGG first.",
            path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), (size + 1048575) / 1048576)));
    };
    if upload_format() == "opus" {
        match reencoded(b, path, d, "opus", model, opts).await {
            Err(Failure::OpusUnusable) => {}
            other => return unwrap(other),
        }
        let text = unwrap(reencoded(b, path, d, "mp3", model, opts).await)?;
        OPUS_REJECTED.store(true, Ordering::Relaxed);
        return Ok(text);
    }
    unwrap(reencoded(b, path, d, "mp3", model, opts).await)
}

/// `transcribe_audio`: the recording's transcript (a checkpoint after each piece of a long one, resumed from `resume`)
pub async fn transcribe(b: &Backend, path: &Path, model: &str, resume: Option<&Value>, progress: &(dyn Fn(usize, usize) + Sync),
                        checkpoint: &(dyn Fn(Value) + Sync)) -> Result<String, SttError> {
    transcribe_with(b, path, model, resume, progress, checkpoint, &SttOptions::default()).await
}

/// `transcribe_audio` with options (the world's language and vocabulary prompt)
pub async fn transcribe_with(b: &Backend, path: &Path, model: &str, resume: Option<&Value>, progress: &(dyn Fn(usize, usize) + Sync),
                             checkpoint: &(dyn Fn(Value) + Sync), opts: &SttOptions) -> Result<String, SttError> {
    let one_file = |b: &Backend, p: &Path, m: &str| { let o = opts.clone(); let (b, p, m) = (b.clone(), p.to_path_buf(), m.to_string()); async move { one_file_with(&b, &p, &m, &o).await.map(|r| r.text) } };
    let secs = chunk_seconds();
    let dur = duration(path).await;
    if !dur.is_some_and(|d| d > (15.0 * 60.0f64).max(secs * 1.5)) {
        return one_file(b, path, model).await.map(|t| collapse_repeats(&t));
    }
    let (chunks, _dir) = split(path, secs).await;
    if chunks.len() == 1 {
        return one_file(b, &chunks[0], model).await.map(|t| collapse_repeats(&t));
    }
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let (mut start, mut parts) = (0usize, vec![]);
    if let Some(r) = resume {
        if r.get("phase").and_then(|v| v.as_str()) == Some("transcribe") && r.get("chunk_total").and_then(|v| v.as_u64()) == Some(chunks.len() as u64)
            && r.get("chunk_seconds").and_then(|v| v.as_f64()) == Some(secs) && r.get("audio_size").and_then(|v| v.as_u64()) == Some(size) {
            start = r.get("chunks_done").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            parts.push(r.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string());
        }
    }
    let joined = |parts: &[String]| collapse_repeats(&parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join("\n"));
    for i in start..chunks.len() {
        progress(i + 1, chunks.len());
        match one_file(b, &chunks[i], model).await {
            Ok(t) => parts.push(t),
            Err(e) if !parts.is_empty() => {
                return Err(SttError { message: format!("Speech-to-text failed on part {} of {}: {}. The first {i} part(s) were transcribed and have been saved — you can re-summarize from the partial transcript, or re-upload to redo the whole recording.",
                    i + 1, chunks.len(), e.message), partial: joined(&parts), retryable: e.retryable });
            }
            Err(e) => return Err(e),
        }
        checkpoint(json!({"phase": "transcribe", "chunks_done": i + 1, "chunk_total": chunks.len(), "chunk_seconds": secs, "audio_size": size, "text": joined(&parts)}));
    }
    Ok(joined(&parts))
}

/// `get_stt_model()`: ai_models.json's stt_model, else "small"
pub fn stt_model(cfg: &crate::config::Config) -> String {
    cfg.db_path.parent().map(|p| p.join("ai_models.json")).and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.get("stt_model").and_then(|m| m.as_str()).filter(|m| !m.is_empty()).map(str::to_string))
        .unwrap_or_else(|| "small".into())
}

#[cfg(test)]
mod tests {
    fn wav16(samples: &[i16], channels: u16) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut b = b"RIFF".to_vec();
        b.extend((36 + data.len() as u32).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(channels.to_le_bytes());
        b.extend(16000u32.to_le_bytes());
        b.extend((16000 * 2 * channels as u32).to_le_bytes());
        b.extend((2 * channels).to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        b
    }

    #[test]
    fn a_pcm_wav_is_measured_without_ffmpeg() {
        let quiet = super::wav_max_db(&wav16(&[0, 3, -3, 0], 1)).unwrap();
        assert!(quiet < -75.0 && quiet > -85.0, "{quiet}");
        let loud = super::wav_max_db(&wav16(&[100, -16384, 5, 5], 2)).unwrap();
        assert!((loud + 6.02).abs() < 0.05, "{loud}");
        assert_eq!(super::wav_max_db(&wav16(&[0, 0], 1)), Some(-91.0));
        assert!(super::wav_max_db(&wav16(&[], 1)).is_none());
    }

    #[test]
    fn anything_but_16_bit_pcm_wav_is_not_measured() {
        assert!(super::wav_max_db(b"not a wav at all").is_none());
        assert!(super::wav_max_db(b"RIFF\0\0\0\0WAVE").is_none());
        let mut float = wav16(&[1, 2], 1);
        float[20] = 3; // format 3 (float)
        assert!(super::wav_max_db(&float).is_none());
        assert!(super::wav_max_db(&[1, 2, 3, 4, 5, 6, 7, 8]).is_none());
    }

    use super::*;

    #[test]
    fn hallucination_only_spots_the_classic_phrases() {
        assert!(hallucination_only("Редактор субтитров А.Семкин Корректор А.Егорова"));
        assert!(hallucination_only("Thanks for watching!"));
        assert!(hallucination_only("Продолжение следует... Спасибо за просмотр!"));
        assert!(hallucination_only("Thank you for watching. Thanks for watching!"));
        assert!(!hallucination_only("The goblin thanks you for watching the gate"));
        assert!(!hallucination_only("We roll initiative. Thanks for watching, goblin."));
        assert!(!hallucination_only(""), "empty is empty, not a hallucination");
        assert!(!hallucination_only("Капитан Варга достал меч"));
    }

    #[test]
    fn multipart_has_optional_fields_only_when_set() {
        let plain = String::from_utf8_lossy(&multipart_body("B", "small", "a.wav", b"AUDIO", &SttOptions::default())).to_string();
        assert!(plain.contains("name=\"model\"\r\n\r\nsmall"));
        assert!(plain.contains("name=\"file\"; filename=\"a.wav\"") && plain.contains("AUDIO"));
        for f in ["language", "prompt", "response_format", "temperature"] {
            assert!(!plain.contains(&format!("name=\"{f}\"")), "{f} must not be sent by default");
        }
        let empty = SttOptions { language: Some(String::new()), prompt: Some(String::new()), ..Default::default() };
        assert_eq!(multipart_body("B", "small", "a.wav", b"AUDIO", &empty), multipart_body("B", "small", "a.wav", b"AUDIO", &SttOptions::default()), "empty strings are not sent");
        let full = SttOptions { language: Some("ru".into()), prompt: Some("Names: Varga".into()), verbose: true, temperature: Some(0.0) };
        let t = String::from_utf8_lossy(&multipart_body("B", "small", "a.wav", b"AUDIO", &full)).to_string();
        assert!(t.contains("name=\"language\"\r\n\r\nru"));
        assert!(t.contains("name=\"prompt\"\r\n\r\nNames: Varga"));
        assert!(t.contains("name=\"response_format\"\r\n\r\nverbose_json"));
        assert!(t.contains("name=\"temperature\"\r\n\r\n0"));
        assert!(t.find("name=\"model\"").unwrap() < t.find("name=\"file\"").unwrap(), "the file part comes last");
    }

    #[test]
    fn the_loudest_sample_is_read_from_ffmpegs_report() {
        assert_eq!(parse_max_volume("[Parsed_volumedetect_0 @ 0x1] mean_volume: -91.0 dB\n[Parsed_volumedetect_0 @ 0x1] max_volume: -12.5 dB\n"), Some(-12.5));
        assert_eq!(parse_max_volume("nothing here"), None);
    }
}
