//! app/imaging.py for uploads (phase 3): convert an uploaded picture to the configured format (Settings -> System: static_format) and
//! write its grid thumbnail in the preview format (AVIF at quality 60 or WebP at 74, at most 440 px, Pillow's size rounding).
//! The encoders are not Pillow's (ravif for AVIF, libwebp for WebP, the image crate for PNG / JPEG), so the bytes differ from what
//! Python writes; the format, the file names, the pixel size and the alpha channel are the same. What this port does not do the way
//! Pillow does - animated pictures, GIF palettes, AVIF sources, a picture it cannot decode - returns None, and the request is Python's.

use std::io::Read;
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageEncoder};

const CONVERTIBLE: [&str; 6] = [".jpg", ".jpeg", ".png", ".webp", ".gif", ".avif"];
const CONVERT_QUALITY: u8 = 90;
const THUMBNAIL_MAX_DIM: u32 = 440;

fn suffix_lower(p: &Path) -> String {
    p.extension().map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase())).unwrap_or_default()
}

/// A picture this port reads exactly as Pillow would: not animated, not a GIF (Pillow keeps its palette mode), not AVIF
pub fn readable(path: &Path) -> Option<DynamicImage> {
    let ext = suffix_lower(path);
    if !CONVERTIBLE.contains(&ext.as_str()) || ext == ".gif" || ext == ".avif" {
        return None;
    }
    let mut head = vec![0u8; 64 * 1024];
    let n = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    let head = &head[..n];
    // animation: an APNG's acTL chunk, a WebP's ANIM chunk (Pillow's is_animated) - those are Python's
    if head.windows(4).any(|w| w == b"acTL") || (head.starts_with(b"RIFF") && head.windows(4).any(|w| w == b"ANIM")) {
        return None;
    }
    let format = image::ImageFormat::from_path(path).ok()?;
    let reader = image::ImageReader::with_format(std::io::BufReader::new(std::fs::File::open(path).ok()?), format);
    let mut decoder = reader.into_decoder().ok()?;
    let turned = image::ImageDecoder::orientation(&mut decoder).ok();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    // upright, as a browser shows the file: what is made from it carries no EXIF
    if let Some(o) = turned {
        img.apply_orientation(o);
    }
    // Pillow's PNG / JPEG / WebP modes map onto these; 16-bit and float sources are converted by Pillow in ways not copied here
    use image::ColorType::*;
    match img.color() {
        L8 | La8 | Rgb8 | Rgba8 => Some(img),
        _ => None,
    }
}

/// The first frame of a picture this port cannot read exactly (AVIF, GIF, an animated PNG / WebP), decoded by ffmpeg into PNG: only in an image with
/// no Python (ND_PYTHON_FREE), where the alternative is not answering at all. Pillow's own reading of such a picture differs slightly (an AVIF's
/// colour conversion, a GIF's palette), so next to Python these stay Python's.
pub fn first_frame(path: &Path) -> Option<DynamicImage> {
    if !crate::config::python_free() || !CONVERTIBLE.contains(&suffix_lower(path).as_str()) {
        return None;
    }
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"]).arg(path).args(["-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"])
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let img = image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).ok()?;
    use image::ColorType::*;
    match img.color() {
        L8 | La8 | Rgb8 | Rgba8 => Some(img),
        _ => Some(DynamicImage::ImageRgba8(img.to_rgba8())),
    }
}

/// The pixel size of such a picture, from ffprobe (cheap, unlike decoding it)
pub fn first_frame_dims(path: &Path) -> Option<(u32, u32)> {
    if !crate::config::python_free() || !CONVERTIBLE.contains(&suffix_lower(path).as_str()) {
        return None;
    }
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"]).arg(path)
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let (w, h) = text.lines().next()?.trim().split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// `readable`, else (without Python) the first frame ffmpeg reads
pub fn readable_or_frame(path: &Path) -> Option<DynamicImage> {
    readable(path).or_else(|| first_frame(path))
}

/// (LM-21) The long side a picture sent to a vision model may have; a map, with its small writing, may be larger
pub(crate) const MODEL_SIDE: u32 = 1600;
pub(crate) const MODEL_MAP_SIDE: u32 = 2048;

/// The long side for the picture at this url: maps are told apart by their folder
pub(crate) fn model_side(url: &str) -> u32 {
    if url.starts_with("/uploads/maps/") || url.starts_with("/static/maps/") { MODEL_MAP_SIDE } else { MODEL_SIDE }
}

/// The most pixels a picture is decoded from (8000 × 8000, about 250 MB as RGBA): a larger one is not sent to a model at all
const MODEL_MAX_PIXELS: u64 = 64_000_000;

/// The picture's size, read from its header only, is more than this server will decode
pub(crate) fn too_large_for_model(path: &Path) -> bool {
    image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.into_dimensions().ok()).or_else(|| first_frame_dims(path))
        .is_some_and(|(w, h)| u64::from(w) * u64::from(h) > MODEL_MAX_PIXELS)
}

/// (LM-21) A picture as it is sent to a vision model: `(mime, bytes)`, scaled down to at most `max_side` pixels on its long side (upright, whatever its EXIF
/// says). One that is small enough goes as the file is, except WebP and AVIF: llama.cpp (Unsloth Studio) cannot read them, so they are sent as a PNG (or,
/// when made smaller, as the smaller copy). AVIF is decoded by ffmpeg; without it the file goes as it is. The file itself is never changed. None: the file cannot be read, or it is [`too_large_for_model`].
pub(crate) fn for_model(path: &Path, max_side: u32) -> Option<(&'static str, Vec<u8>)> {
    if too_large_for_model(path) {
        return None;
    }
    let raw = std::fs::read(path).ok()?;
    let mime = match image::guess_format(&raw) {
        Ok(image::ImageFormat::Jpeg) => "image/jpeg",
        Ok(image::ImageFormat::WebP) => "image/webp",
        Ok(image::ImageFormat::Gif) => "image/gif",
        Ok(image::ImageFormat::Avif) => "image/avif",
        _ => "image/png",
    };
    let copy = if mime == "image/avif" { avif_copy(path, max_side) } else { scaled(&raw, max_side) };
    Some(copy.unwrap_or((mime, raw)))
}

/// This build cannot decode AVIF itself: ffmpeg reads the picture
fn avif_copy(path: &Path, max_side: u32) -> Option<(&'static str, Vec<u8>)> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"]).arg(path).args(["-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"])
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let mut img = image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).ok()?;
    if img.color().has_alpha() && img.to_rgba8().pixels().all(|p| p.0[3] == 255) {
        img = DynamicImage::ImageRgb8(img.to_rgb8());
    }
    let smaller = img.width().max(img.height()) > max_side;
    encode_copy(img, max_side, smaller)
}

/// The copy that is sent instead of the file, when one is needed and can be made: smaller, or a PNG of a WebP
fn scaled(raw: &[u8], max_side: u32) -> Option<(&'static str, Vec<u8>)> {
    use image::ImageDecoder;
    let reader = || image::ImageReader::new(std::io::Cursor::new(raw)).with_guessed_format().ok();
    let (w, h) = reader()?.into_dimensions().ok()?;
    let smaller = w.max(h) > max_side;
    let webp = image::guess_format(raw).is_ok_and(|f| f == image::ImageFormat::WebP);
    if !smaller && !webp {
        return None;
    }
    let mut decoder = reader()?.into_decoder().ok()?;
    let turned = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = turned {
        img.apply_orientation(o);
    }
    encode_copy(img, max_side, smaller)
}

fn encode_copy(mut img: DynamicImage, max_side: u32, smaller: bool) -> Option<(&'static str, Vec<u8>)> {
    if smaller {
        img = img.resize(max_side, max_side, image::imageops::FilterType::Triangle);
    }
    let mut out = vec![];
    // a picture that is not made smaller loses nothing more: PNG
    if !smaller && !img.color().has_alpha() {
        let img = img.to_rgb8();
        image::codecs::png::PngEncoder::new(&mut out).write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8).ok()?;
        return Some(("image/png", out));
    }
    if img.color().has_alpha() {
        let img = img.to_rgba8();
        image::codecs::png::PngEncoder::new(&mut out).write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8).ok()?;
        return Some(("image/png", out));
    }
    let img = img.to_rgb8();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8).ok()?;
    Some(("image/jpeg", out))
}

/// `_frame_mode`: RGBA when the picture has an alpha channel (and the target can hold one), else RGB
fn frame(img: &DynamicImage, jpeg: bool) -> DynamicImage {
    if !jpeg && img.color().has_alpha() {
        DynamicImage::ImageRgba8(img.to_rgba8())
    } else {
        DynamicImage::ImageRgb8(img.to_rgb8())
    }
}

/// rav1e's speed (0 slowest .. 10 fastest). Measured on a 6 MP photograph: speeds 4, 6 and 8 all took ~12 s, speed 10 took 3.9 s for a file 5% bigger, so a
/// running server (uploads, thumbnails) uses 10; the image build (`nd-assets`) sets 6 for the bundled maps, where the time is spent once.
static AVIF_SPEED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(10);

pub fn set_avif_speed(speed: u8) {
    AVIF_SPEED.store(speed.min(10), std::sync::atomic::Ordering::Relaxed);
}

fn encode(img: &DynamicImage, format: &str, quality: u8, dest: &Path) -> Option<()> {
    let (w, h) = (img.width(), img.height());
    let bytes: Vec<u8> = match format {
        "avif" => {
            let mut out = vec![];
            let enc = image::codecs::avif::AvifEncoder::new_with_speed_quality(&mut out, AVIF_SPEED.load(std::sync::atomic::Ordering::Relaxed), quality);
            enc.write_image(img.as_bytes(), w, h, img.color().into()).ok()?;
            out
        }
        "webp" => {
            let enc = match img {
                DynamicImage::ImageRgba8(b) => webp::Encoder::from_rgba(b.as_raw(), w, h),
                DynamicImage::ImageRgb8(b) => webp::Encoder::from_rgb(b.as_raw(), w, h),
                _ => return None,
            };
            enc.encode_simple(false, quality as f32).ok()?.to_vec()
        }
        "png" => {
            let mut out = vec![];
            let enc = image::codecs::png::PngEncoder::new_with_quality(&mut out, image::codecs::png::CompressionType::Best, image::codecs::png::FilterType::Adaptive);
            enc.write_image(img.as_bytes(), w, h, img.color().into()).ok()?;
            out
        }
        "jpg" => {
            let mut out = vec![];
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
            enc.write_image(img.as_bytes(), w, h, img.color().into()).ok()?;
            out
        }
        _ => return None,
    };
    write_beside(&bytes, dest)
}

/// Written beside the target and renamed into place: a request that arrives while it is being made (or a stop in the middle) never meets half a file.
fn write_beside(bytes: &[u8], dest: &Path) -> Option<()> {
    let tmp = dest.with_file_name(format!(".{}.tmp{}", dest.file_name()?.to_string_lossy(), std::process::id()));
    // on the disk before it takes the name: an original may be given up for it
    let written = std::fs::File::create(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, bytes).and_then(|_| f.sync_all()));
    let done = written.and_then(|_| std::fs::rename(&tmp, dest));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    if let Some(dir) = dest.parent() {
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Some(())
}

/// Whether nothing of a PNG is lost when only its pixels are kept: not 16-bit, and made of nothing but the chunks that are the pixels (so no text such as
/// generation prompts, no colour or camera data, density, time, animation or private chunks such as C2PA's).
fn pixels_say_it_all(png: &[u8]) -> bool {
    if png.len() < 33 || !png.starts_with(b"\x89PNG\r\n\x1a\n") || &png[12..16] != b"IHDR" || png[24] > 8 {
        return false;
    }
    let mut at = 8;
    while let Some(head) = png.get(at..at + 8) {
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        match &head[4..] {
            b"IHDR" | b"PLTE" | b"IDAT" | b"tRNS" | b"sRGB" => {}
            // bytes after the end are somebody's too
            b"IEND" => return png.len() == at + 12 + len,
            _ => return false,
        }
        at += 12 + len;
    }
    false
}

/// A PNG as lossless WebP (colours under full transparency included), only when every pixel reads back the same and it is at least 5% smaller.
fn lossless_webp(path: &Path) -> Option<Vec<u8>> {
    let png = std::fs::read(path).ok()?;
    if !pixels_say_it_all(&png) {
        return None;
    }
    let img = image::load_from_memory_with_format(&png, image::ImageFormat::Png).ok()?;
    let (w, h) = (img.width(), img.height());
    let alpha = img.color().has_alpha();
    let pixels = if alpha { img.to_rgba8().into_raw() } else { img.to_rgb8().into_raw() };
    let mut config = webp::WebPConfig::new().ok()?;
    config.lossless = 1;
    config.exact = 1;
    config.quality = 75.0;
    config.method = 4;
    let encoder = if alpha { webp::Encoder::from_rgba(&pixels, w, h) } else { webp::Encoder::from_rgb(&pixels, w, h) };
    let out = encoder.encode_advanced(&config).ok()?.to_vec();
    let back = image::load_from_memory_with_format(&out, image::ImageFormat::WebP).ok()?;
    (back.to_rgba8() == img.to_rgba8() && out.len() * 100 <= png.len() * 95).then_some(out)
}

/// What a picture upload leaves behind: the picture's final path, and every file written (to remove them all if the request
/// goes to Python after all)
pub struct Finished {
    pub path: PathBuf,
    pub written: Vec<PathBuf>,
    pub remove: Option<PathBuf>,
}

/// `convert_image(path, static_format, animated_format)` then `make_thumbnail(path)` - None when this port would not do it as Pillow
/// does (the request is then Python's). The original is listed in `remove` (delete it once the request is answered).
pub fn finish_upload(path: &Path, static_format: &str, preview_format: &str) -> Option<Finished> {
    finish(path, static_format, Some(preview_format))
}

/// `convert_image` alone (no thumbnail: calendar day icons)
pub fn convert_upload(path: &Path, static_format: &str) -> Option<Finished> {
    finish(path, static_format, None)
}

fn finish(path: &Path, static_format: &str, preview_format: Option<&str>) -> Option<Finished> {
    let (img, whole) = match readable(path) {
        Some(i) => (i, true),
        // no Python to hand it to: keep the picture as uploaded (its animation, its palette) and make the thumbnail from its first frame
        None => (first_frame(path)?, false),
    };
    let static_format = if whole { static_format } else { "none" };
    let (target, ext) = match static_format {
        "avif" => ("avif", "avif"),
        "webp" => ("webp", "webp"),
        "png" => ("png", "png"),
        "jpg" | "jpeg" => ("jpg", "jpg"),
        _ => ("", ""), // "none" and anything else: kept as uploaded
    };
    let mut written = vec![];
    let mut remove = None;
    let mut out = path.to_path_buf();
    if static_format == "lossless" && suffix_lower(path) == ".png" {
        // the pixels are the same, so this is only taken when it pays; a failure leaves the PNG
        let dest = path.with_extension("webp");
        if let Some(bytes) = lossless_webp(path).filter(|_| !dest.exists()) {
            written.push(dest.clone());
            write_beside(&bytes, &dest)?;
            remove = Some(path.to_path_buf());
            out = dest;
        }
    }
    if !target.is_empty() {
        let dest = path.with_extension(ext);
        if dest != path {
            let quality = CONVERT_QUALITY;
            let framed = frame(&img, target == "jpg");
            written.push(dest.clone());
            encode(&framed, target, quality, &dest)?;
            remove = Some(path.to_path_buf());
            out = dest;
        }
    }
    let Some(preview_format) = preview_format else { return Some(Finished { path: out, written, remove }) };
    // the thumbnail, from the converted picture's pixels as Pillow reads them back (same size and alpha as `img`)
    let (pil, suffix, q) = match preview_format {
        "webp" | "original" => ("webp", "_thumb.webp", 74u8),
        _ => ("avif", "_thumb.avif", 60u8),
    };
    let stem = out.file_stem()?.to_string_lossy().to_string();
    let thumb = out.with_file_name(format!("{stem}{suffix}"));
    // Python makes it from the converted file: a JPEG has no alpha left
    let framed = frame(&img, target == "jpg");
    let framed = frame(&framed, false);
    let small = match thumbnail_size(framed.width(), framed.height(), THUMBNAIL_MAX_DIM) {
        Some((w, h)) => framed.resize_exact(w, h, image::imageops::FilterType::Lanczos3),
        None => framed,
    };
    written.push(thumb.clone());
    encode(&small, pil, q, &thumb)?;
    let other = out.with_file_name(format!("{stem}{}", if suffix == "_thumb.avif" { "_thumb.webp" } else { "_thumb.avif" }));
    let _ = std::fs::remove_file(other);
    Some(Finished { path: out, written, remove })
}

/// Pillow's `Image.thumbnail((max, max))` size: None when the picture already fits (no resize)
pub fn thumbnail_size(w: u32, h: u32, max: u32) -> Option<(u32, u32)> {
    let (x, y) = (max as f64, max as f64);
    if x >= w as f64 && y >= h as f64 {
        return None;
    }
    let aspect = w as f64 / h as f64;
    let round_aspect = |number: f64, key: &dyn Fn(f64) -> f64| -> f64 {
        let (lo, hi) = (number.floor(), number.ceil());
        // min((floor, ceil), key=...) keeps the first on a tie
        let best = if key(hi) < key(lo) { hi } else { lo };
        best.max(1.0)
    };
    if x / y >= aspect {
        let nx = round_aspect(y * aspect, &|n| (aspect - n / y).abs());
        Some((nx as u32, y as u32))
    } else {
        let ny = round_aspect(x / aspect, &|n| if n == 0.0 { 0.0 } else { (aspect - x / n).abs() });
        Some((x as u32, ny as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_huge_picture_is_refused_from_its_header() {
        // a PNG that says 16000 x 16000 and holds nothing: decoding it would take 768 MB
        let chunk = |kind: &[u8; 4], data: &[u8]| {
            let mut crc = flate2::Crc::new();
            crc.update(kind);
            crc.update(data);
            [&(data.len() as u32).to_be_bytes()[..], kind, data, &crc.sum().to_be_bytes()[..]].concat()
        };
        let header = [&16_000u32.to_be_bytes()[..], &16_000u32.to_be_bytes()[..], &[8, 2, 0, 0, 0]].concat();
        let png = [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &header), &chunk(b"IDAT", &[]), &chunk(b"IEND", &[])].concat();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("map.png");
        std::fs::write(&path, png).unwrap();
        assert!(too_large_for_model(&path));
        assert!(for_model(&path, MODEL_MAP_SIDE).is_none(), "neither decoded nor sent as it is");
        DynamicImage::new_rgb8(2000, 10).save(&path).unwrap();
        assert!(!too_large_for_model(&path) && for_model(&path, MODEL_MAP_SIDE).is_some());
    }

    #[test]
    fn a_webp_goes_to_the_model_as_a_lossless_png() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portrait.webp");
        let picture = image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([x as u8, y as u8, 7]));
        picture.save(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let (mime, bytes) = for_model(&path, MODEL_MAP_SIDE).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgb8(), picture, "no pixel changes");
        assert_eq!(std::fs::read(&path).unwrap(), before, "the file is untouched");
    }

    #[test]
    fn an_avif_goes_to_the_model_as_a_png_or_a_smaller_copy() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portrait.avif");
        image::RgbImage::from_pixel(64, 48, image::Rgb([200, 20, 20])).save(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let (mime, bytes) = for_model(&path, MODEL_MAP_SIDE).unwrap();
        assert_eq!(mime, "image/png");
        let got = image::load_from_memory(&bytes).unwrap();
        assert_eq!((got.width(), got.height(), got.color().has_alpha()), (64, 48, false));
        let (mime, bytes) = for_model(&path, 32).unwrap();
        assert_eq!((mime, image::load_from_memory(&bytes).unwrap().width()), ("image/jpeg", 32));
        assert_eq!(std::fs::read(&path).unwrap(), before, "the file is untouched");
    }

    #[test]
    fn thumbnail_sizes_round_like_pillow() {
        assert_eq!(thumbnail_size(400, 300, 440), None);
        assert_eq!(thumbnail_size(1000, 1000, 440), Some((440, 440)));
        assert_eq!(thumbnail_size(1920, 1080, 440), Some((440, 248)));
        assert_eq!(thumbnail_size(1080, 1920, 440), Some((247, 440)));
        assert_eq!(thumbnail_size(5000, 3, 440), Some((440, 1)));
        assert_eq!(thumbnail_size(441, 440, 440), Some((440, 439)));
        // 400 random sizes, against Pillow 12.3's Image.thumbnail((440, 440))
        for (w, h, tw, th) in [(2653,1236,440,205),(3235,5333,267,440),(396,594,293,440),(4390,772,440,77),(2996,4775,276,440),(476,4157,50,440),(1759,308,440,77),(705,3553,87,440),(3426,573,440,74),(1972,744,440,166),(4515,3478,440,339),(485,4633,46,440),(1015,1829,244,440),(5167,5140,440,438),(4776,507,440,47),(4728,4797,434,440),(3250,407,440,55),(1812,382,440,93),(4561,1091,440,105),(2373,3434,304,440),(1182,4430,117,440),(965,4677,91,440),(2528,4590,242,440),(5587,1481,440,117),(845,4765,78,440),(4680,5234,393,440),(1540,3051,222,440),(799,4488,78,440),(5834,515,440,39),(4624,489,440,47),(5071,1688,440,146),(4067,5574,321,440),(4356,3503,440,354),(2574,3815,297,440),(4797,3713,440,341),(2963,2456,440,365),(2036,1473,440,318),(5727,2000,440,154),(671,4706,63,440),(2460,4303,252,440),(4056,2814,440,305),(5976,3677,440,271),(2359,4989,208,440),(600,968,273,440),(4194,3426,440,359),(1352,2803,212,440),(1246,4006,137,440),(3455,322,440,41),(5475,636,440,51),(4572,4695,428,440),(2571,2787,406,440),(5696,2869,440,222),(4870,4069,440,368),(4751,3738,440,346),(564,767,324,440),(2212,3884,251,440),(5711,5441,440,419),(533,498,440,411),(5990,5747,440,422),(2537,5302,211,440),(4735,5581,373,440),(3651,2332,440,281),(5871,3161,440,237),(5478,2843,440,228),(185,3783,22,440),(2912,1377,440,208),(5005,960,440,84),(4045,483,440,53),(1788,2355,334,440),(1060,2029,230,440),(3260,3203,440,432),(4068,661,440,71),(1363,3680,163,440),(3291,4502,322,440),(2277,1122,440,217),(3527,4508,344,440),(2281,5787,173,440),(3403,2940,440,380),(5593,3117,440,245),(1891,1237,440,288),(680,1444,207,440),(1240,1901,287,440),(5395,1912,440,156),(99,3973,11,440),(4827,1494,440,136),(2153,2310,410,440),(34,1194,13,440),(3433,4380,345,440),(3025,4996,266,440),(4640,2611,440,248),(1029,5657,80,440),(4223,5060,367,440),(5366,5540,426,440),(443,3741,52,440),(5576,4582,440,362),(3215,3261,434,440),(3269,3229,440,435),(849,3945,95,440),(5197,3281,440,278),(510,1562,144,440),(552,1711,142,440),(3610,1330,440,162),(901,2786,142,440),(4922,431,440,39),(839,2,440,1),(4644,1240,440,117),(4396,832,440,83),(2979,5028,261,440),(209,577,159,440),(1704,5031,149,440),(3083,1217,440,174),(5198,2067,440,175),(2846,4934,254,440),(2984,3885,338,440),(1007,945,440,413),(3999,3818,440,420),(3936,3964,437,440),(2555,704,440,121),(1181,838,440,312),(2807,2169,440,340),(3921,5670,304,440),(1323,4230,138,440),(190,1682,50,440),(4328,2964,440,301),(1201,5654,93,440),(4450,222,440,22),(4327,2442,440,248),(5267,746,440,62),(5704,2140,440,165),(4247,3005,440,311),(1369,2914,207,440),(1826,4363,184,440),(4437,4119,440,408),(2701,5214,228,440),(1828,5024,160,440),(1599,1962,359,440),(3283,1858,440,249),(1638,4241,170,440),(4037,2913,440,317),(5989,238,440,17),(229,2289,44,440),(3869,2124,440,242),(1587,5674,123,440),(4958,2821,440,250),(3664,5924,272,440),(2864,2988,422,440),(660,1807,161,440),(837,1859,198,440),(3851,1612,440,184),(2767,1675,440,266),(3954,5113,340,440),(5000,16,440,2),(3928,5350,323,440),(2819,5269,235,440),(695,5412,57,440),(983,3183,136,440),(5829,1633,440,123),(3917,1463,440,164),(3555,5209,300,440),(2724,711,440,115),(5914,3243,440,241),(3795,3289,440,381),(696,5938,52,440),(1302,1393,411,440),(1041,226,440,96),(1239,4840,113,440),(3813,5373,312,440),(1198,5011,105,440),(4882,3886,440,350),(5385,2871,440,235),(1278,4495,125,440),(4492,1074,440,105),(176,117,176,117),(5951,5323,440,394),(842,4314,86,440),(1141,3554,141,440),(1596,1729,406,440),(230,2064,49,440),(1744,2400,320,440),(4106,1971,440,211),(4805,2671,440,245),(2125,4460,210,440),(3433,1074,440,138),(499,2899,76,440),(3754,5427,304,440),(4779,4234,440,390),(3446,4110,369,440),(1072,4357,108,440),(1244,4289,128,440),(4183,154,440,16),(3606,1501,440,183),(4986,33,440,3),(1228,1412,383,440),(1160,3879,132,440),(5072,5941,376,440),(986,4559,95,440),(506,2671,83,440),(5590,4247,440,334),(4348,4551,420,440),(3953,870,440,97),(4590,466,440,45),(2036,1568,440,339),(2269,346,440,67),(801,4160,85,440),(3705,4602,354,440),(229,520,194,440),(3632,2668,440,323),(5018,4142,440,363),(4966,4196,440,372),(1634,5675,127,440),(2271,3706,270,440),(4163,4369,419,440),(3917,4160,414,440),(2029,5728,156,440),(4287,2127,440,218),(4584,1660,440,159),(3667,1124,440,135),(3414,997,440,128),(3215,3622,391,440),(2589,595,440,101),(5499,1972,440,158),(3509,600,440,75),(1743,5485,140,440),(2481,1003,440,178),(1266,5867,95,440),(5272,5409,429,440),(3000,1172,440,172),(2074,1125,440,239),(3832,1799,440,207),(772,3263,104,440),(3992,1334,440,147),(5471,1833,440,147),(1323,5787,101,440),(3536,4224,368,440),(3309,2779,440,370),(3452,1604,440,204),(2922,2610,440,393),(756,5916,56,440),(2998,160,440,23),(2769,4539,268,440),(3758,3609,440,423),(5761,149,440,11),(3149,2716,440,379),(4239,5112,365,440),(2421,4197,254,440),(527,925,251,440),(1873,859,440,202),(689,2176,139,440),(2228,325,440,64),(1488,2216,295,440),(1062,3460,135,440),(5538,2119,440,168),(3326,1224,440,162),(4396,4218,440,422),(4675,4052,440,381),(5738,2680,440,206),(733,2287,141,440),(472,5638,37,440),(1502,3485,190,440),(594,2204,119,440),(138,5198,12,440),(726,2135,150,440),(687,4983,61,440),(1822,546,440,132),(2167,997,440,202),(3718,95,440,11),(2779,4531,270,440),(3423,2195,440,282),(5093,1059,440,91),(354,4317,36,440),(5813,1954,440,148),(897,1323,298,440),(2146,413,440,85),(1484,1653,395,440),(2556,5151,218,440),(2499,4351,253,440),(1687,2376,312,440),(3652,4097,392,440),(5507,1458,440,116),(2217,2843,343,440),(149,2052,32,440),(303,126,303,126),(152,4143,16,440),(4515,1553,440,151),(4213,3890,440,406),(2013,3663,242,440),(871,5393,71,440),(5326,3541,440,293),(5379,4056,440,332),(4473,3221,440,317),(4151,2522,440,267),(5634,1763,440,138),(1881,2808,295,440),(1628,5790,124,440),(5971,5210,440,384),(1145,3316,152,440),(2848,446,440,69),(1064,117,440,48),(580,5124,50,440),(2094,3529,261,440),(1338,454,440,149),(693,5450,56,440),(3121,4145,331,440),(5494,2310,440,185),(4906,1985,440,178),(5675,2401,440,186),(371,3764,43,440),(1519,1291,440,374),(2204,3653,265,440),(30,2157,6,440),(2984,2695,440,397),(4482,2651,440,260),(2003,283,440,62),(2536,1785,440,310),(2922,1499,440,226),(9,2748,1,440),(3127,688,440,97),(3889,2285,440,259),(4119,5375,337,440),(1647,2034,356,440),(4135,41,440,4),(745,2165,151,440),(736,1179,275,440),(3273,4808,300,440),(342,3228,47,440),(185,2455,33,440),(2493,5159,213,440),(1908,693,440,160),(4798,4336,440,398),(1272,5387,104,440),(5866,4888,440,367),(3191,2672,440,368),(5904,4049,440,302),(1225,2328,232,440),(5933,5069,440,376),(5270,1186,440,99),(359,5858,27,440),(4203,5140,360,440),(3517,5744,269,440),(4142,1142,440,121),(4291,4132,440,424),(4657,132,440,12),(5624,4785,440,374),(5827,5595,440,422),(5680,5267,440,408),(1884,698,440,163),(256,343,256,343),(1091,5220,92,440),(2955,860,440,128),(3086,3698,367,440),(4576,416,440,40),(5143,155,440,13),(5131,4354,440,373),(5577,2004,440,158),(4009,2161,440,237),(28,3744,3,440),(575,4121,61,440),(4385,754,440,76),(5401,4309,440,351),(542,3882,61,440),(2066,610,440,130),(2176,1924,440,389),(5975,1682,440,124),(1891,5325,156,440),(3772,4047,410,440),(3134,629,440,88),(3925,5601,308,440),(2354,383,440,72),(5055,5184,429,440),(5266,1625,440,136),(635,4913,57,440),(1208,2718,196,440),(2081,5338,172,440),(5677,2494,440,193),(5089,4652,440,402),(1094,103,440,41),(3952,497,440,55),(3980,2202,440,243),(5506,816,440,65),(5671,1784,440,138),(5536,4011,440,319),(2383,5808,181,440),(4232,2340,440,243),(3807,3817,439,440),(3821,971,440,112),(4499,1633,440,160),(2554,704,440,121),(3875,144,440,16),(2373,3760,278,440),(627,4151,66,440),(3682,2201,440,263),(3170,1719,440,239),(1727,612,440,156),(4764,740,440,68),(1162,4294,119,440),(2145,2946,320,440),(1087,4943,97,440),(5175,4168,440,354),(2291,924,440,177),(5762,2992,440,228)] {
            assert_eq!(thumbnail_size(w, h, 440).unwrap_or((w, h)), (tw, th), "{w}x{h}");
        }
    }
}

/// `path` and every copy imaging.py can make of it (`derived_paths_for`: thumbnails and display copies, AVIF or WebP), to delete them together
pub fn with_derived(path: &Path) -> Vec<std::path::PathBuf> {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut out = vec![path.to_path_buf()];
    for suf in ["_thumb.avif", "_thumb.webp", "_display.avif", "_display.webp"] {
        out.push(path.with_file_name(format!("{stem}{suf}")));
    }
    out
}

static THUMB_CFG: std::sync::OnceLock<crate::config::Config> = std::sync::OnceLock::new();

/// Without Python: the thumbnails of map pictures and bundled pictures that the page asks for (Python's `static_thumbs.request`) are made here, once
/// each, on a background thread - the page shows the original this time
pub fn serve_thumbnail_requests(cfg: &crate::config::Config) {
    let _ = THUMB_CFG.set(cfg.clone());
    let _ = nd_render::THUMB_QUEUE.set(queue_thumbnail);
}

/// Rust-only startup warm/migration pass for thumbnails: walk uploads and bundled
/// static pictures, replacing stale thumbnails in the configured preview format.
pub fn warm_thumbnails(cfg: &crate::config::Config) {
    let cfg = cfg.clone();
    std::thread::spawn(move || {
        let preview: Option<String> = crate::writes::open(&cfg)
            .and_then(|db| db.query_row("SELECT preview_format FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get(0)).ok())
            .flatten();
        let suffix = if matches!(preview.as_deref(), Some("webp") | Some("original")) { "_thumb.webp" } else { "_thumb.avif" };
        let uploads = cfg.db_path.parent().map(|p| p.join("uploads"));
        let mut roots = vec![
            cfg.static_dir.join("maps"),
            cfg.static_dir.join("races"),
        ];
        if let Some(uploads) = uploads {
            roots.push(uploads);
        }
        let mut sources = vec![];
        for root in roots {
            let mut stack = vec![root];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(dir) else { continue };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        // nothing is shown from a conversion's originals
                        if path.file_name().is_some_and(|n| n == crate::originals::FOLDER) {
                            continue;
                        }
                        stack.push(path);
                    } else if let Some(ext) = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) {
                        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                        if ["jpg", "jpeg", "png", "webp", "avif", "gif"].contains(&ext.as_str())
                            && !stem.ends_with("_thumb") && !stem.ends_with("_display")
                        {
                            sources.push(path);
                        }
                    }
                }
            }
        }
        sources.sort();
        for src in sources {
            let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let thumb = src.with_file_name(format!("{stem}{suffix}"));
            let stale = std::fs::metadata(&src).ok()
                .zip(std::fs::metadata(&thumb).ok())
                .is_some_and(|(source, target)| source.modified().ok() > target.modified().ok());
            if stale || !thumb.is_file() {
                let _ = make_thumbnail(&src);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
}

fn queue_thumbnail(src: &Path) {
    static BUSY: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> = std::sync::OnceLock::new();
    let busy = BUSY.get_or_init(Default::default);
    if !busy.lock().map(|mut b| b.insert(src.to_path_buf())).unwrap_or(false) {
        return;
    }
    let src = src.to_path_buf();
    std::thread::spawn(move || {
        let _ = make_thumbnail(&src);
        if let Ok(mut b) = busy.lock() {
            b.remove(&src);
        }
    });
}

/// Makes the thumbnails that are lacking for these pictures (a restore from a backup that did without them), on a thread of its own.
pub fn thumbnail_missing(cfg: &crate::config::Config, pictures: Vec<PathBuf>) {
    let cfg = cfg.clone();
    std::thread::spawn(move || {
        for src in pictures {
            let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let picture = CONVERTIBLE.contains(&suffix_lower(&src).as_str()) && !stem.ends_with("_thumb") && !stem.ends_with("_display");
            if picture && !["_thumb.avif", "_thumb.webp"].iter().any(|s| src.with_file_name(format!("{stem}{s}")).is_file()) {
                let _ = make_thumbnail_with(&cfg, &src);
            }
        }
    });
}

/// `make_thumbnail(path)` in the Settings preview format (AVIF unless WebP is chosen)
fn make_thumbnail(src: &Path) -> Option<()> {
    make_thumbnail_with(THUMB_CFG.get()?, src)
}

fn make_thumbnail_with(cfg: &crate::config::Config, src: &Path) -> Option<()> {
    let db = crate::writes::open(cfg)?;
    let preview: Option<String> = db.query_row("SELECT preview_format FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get(0)).ok().flatten();
    let (pil, suffix, q) = match preview.as_deref() {
        Some("webp") | Some("original") => ("webp", "_thumb.webp", 74u8),
        _ => ("avif", "_thumb.avif", 60u8),
    };
    thumbnail_as(src, pil, suffix, q)
}

/// The image build's thumbnail (nd-assets): AVIF, as an install on the default Settings makes it
pub fn build_thumbnail(src: &Path) -> Option<()> {
    thumbnail_as(src, "avif", "_thumb.avif", 60)
}

/// the picture's pixels as the build / maps code wants them: RGB, or RGBA when it has transparency
pub fn build_frame(img: &DynamicImage) -> DynamicImage {
    frame(img, false)
}

/// write `bytes` of `img` in `format` at `dest` (the encoder the uploads use)
pub fn build_encode(img: &DynamicImage, format: &str, quality: u8, dest: &Path) -> Option<()> {
    encode(img, format, quality, dest)
}

fn thumbnail_as(src: &Path, pil: &str, suffix: &str, q: u8) -> Option<()> {
    let img = readable_or_frame(src)?;
    let framed = frame(&frame(&img, false), false);
    let small = match thumbnail_size(framed.width(), framed.height(), THUMBNAIL_MAX_DIM) {
        Some((w, h)) => framed.resize_exact(w, h, image::imageops::FilterType::Lanczos3),
        None => framed,
    };
    let stem = src.file_stem()?.to_string_lossy().to_string();
    let dest = src.with_file_name(format!("{stem}{suffix}"));
    encode(&small, pil, q, &dest)?;
    let other = src.with_file_name(format!("{stem}{}", if suffix == "_thumb.avif" { "_thumb.webp" } else { "_thumb.avif" }));
    let _ = std::fs::remove_file(other);
    Some(())
}

#[cfg(test)]
mod avif_speed {
    use super::*;

    /// not a test of behaviour: times the AVIF encoder at several speeds on a photo-like picture (`cargo test --release avif_speed -- --ignored --nocapture`)
    #[test]
    #[ignore]
    fn time_the_encoder_speeds() {
        let (w, h) = (3000u32, 2000u32);
        let mut seed = 99u64;
        let img = DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let n = (seed >> 60) as u8; // a little noise on smooth gradients and shapes, like a photograph
            let base = ((x as f32 / w as f32) * 180.0 + ((y as f32 / 90.0).sin() * 30.0)) as u8;
            image::Rgb([base.saturating_add(n), (y as f32 / h as f32 * 200.0) as u8 ^ n, ((x ^ y) & 0x7f) as u8 + n])
        }));
        for speed in [4u8, 6, 8, 10] {
            let mut out = vec![];
            let t = std::time::Instant::now();
            image::codecs::avif::AvifEncoder::new_with_speed_quality(&mut out, speed, 60).write_image(img.as_bytes(), w, h, img.color().into()).unwrap();
            println!("avif speed {speed:2}: {:6.0} ms  {:7} bytes", t.elapsed().as_secs_f64() * 1000.0, out.len());
        }
        let t = std::time::Instant::now();
        let enc = webp::Encoder::from_rgb(img.as_rgb8().unwrap().as_raw(), w, h).encode_simple(false, 74.0).unwrap();
        println!("webp q74     : {:6.0} ms  {:7} bytes", t.elapsed().as_secs_f64() * 1000.0, enc.len());
    }
}


// ── the lightbox's display-size copy (app/imaging.py make_display) ──

const DISPLAY_MAX_DIM: u32 = 2560;
const DISPLAY_MIN_SAVING: f64 = 0.3;

/// an animated PNG / WebP / AVIF (Pillow's `is_animated`): shown as it is, never as a still copy
fn is_animated(path: &Path) -> bool {
    let mut head = vec![0u8; 64 * 1024];
    let Some(n) = std::fs::File::open(path).ok().and_then(|mut f| f.read(&mut head).ok()) else { return false };
    let head = &head[..n];
    head.windows(4).any(|w| w == b"acTL") || (head.starts_with(b"RIFF") && head.windows(4).any(|w| w == b"ANIM")) || head.windows(8).any(|w| w == b"ftypavis")
}

/// The display copy of `path` (made now when missing, older than the original, or made smaller than today's size), or None when the setting is
/// "original", the picture is small enough as it is, animated, unreadable, or the copy would barely be smaller - the original is then served.
/// Whether an AVIF / WebP file is all there: the box sizes of an AVIF add up to the file's length, a WebP's RIFF size matches (a copy cut short by a
/// stop in the middle of writing it was served for good, and cached by the browser as "immutable")
fn complete(p: &Path) -> bool {
    let Ok(bytes) = std::fs::read(p) else { return false };
    match suffix_lower(p).as_str() {
        ".webp" => bytes.len() >= 12 && bytes.starts_with(b"RIFF") && u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize + 8 <= bytes.len(),
        ".avif" => {
            let (mut at, mut boxes) = (0usize, 0);
            while at + 8 <= bytes.len() {
                let size = u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
                let size = if size == 0 { bytes.len() - at } else { size };
                if size < 8 || at + size > bytes.len() {
                    return false;
                }
                at += size;
                boxes += 1;
            }
            boxes >= 2 && at == bytes.len()
        }
        _ => true,
    }
}

fn display_lock(path: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    static LOCKS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>> = std::sync::OnceLock::new();
    let mut m = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    m.entry(path.to_path_buf()).or_default().clone()
}

pub fn make_display(preview_format: &str, path: &Path) -> Option<PathBuf> {
    if preview_format == "original" {
        return None;
    }
    // one maker per picture: a second request for the same copy waits for the first and then finds it
    let lock = display_lock(path);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    make_display_locked(preview_format, path)
}

fn make_display_locked(preview_format: &str, path: &Path) -> Option<PathBuf> {
    let ext = suffix_lower(path);
    let stem = path.file_stem()?.to_string_lossy().to_string();
    if !CONVERTIBLE.contains(&ext.as_str()) || ext == ".gif" || stem.ends_with("_thumb") || stem.ends_with("_display") {
        return None;
    }
    let (pil, suffix, q) = if preview_format == "webp" { ("webp", "_display.webp", 90u8) } else { ("avif", "_display.avif", 80u8) };
    let dest = path.with_file_name(format!("{stem}{suffix}"));
    let (orig_meta, dest_meta) = (std::fs::metadata(path).ok()?, std::fs::metadata(&dest).ok());
    if let Some(dm) = &dest_meta {
        if dm.modified().ok()? >= orig_meta.modified().ok()? && complete(&dest) {
            if let Some((w, h)) = image::ImageReader::open(&dest).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.into_dimensions().ok()) {
                if w.max(h) >= DISPLAY_MAX_DIM {
                    return Some(dest);
                }
            } else if dm.len() > 0 {
                return Some(dest);
            }
            // a copy from an older, smaller version: made again below
        }
    }
    if is_animated(path) {
        let _ = std::fs::remove_file(&dest);
        return None;
    }
    let made = (|| -> Option<()> {
        let img = readable_or_frame(path)?;
        if img.width().max(img.height()) <= DISPLAY_MAX_DIM {
            return None;
        }
        let framed = frame(&img, false);
        let (w, h) = thumbnail_size(framed.width(), framed.height(), DISPLAY_MAX_DIM)?;
        let small = framed.resize_exact(w, h, image::imageops::FilterType::Lanczos3);
        encode(&small, pil, q, &dest)?;
        let saved = std::fs::metadata(&dest).ok()?.len() as f64;
        (saved <= orig_meta.len() as f64 * (1.0 - DISPLAY_MIN_SAVING)).then_some(())
    })();
    if made.is_none() {
        let _ = std::fs::remove_file(&dest);
        return None;
    }
    Some(dest)
}

/// What `convert_image_to` does with one file, as far as this port can say
pub enum Convert {
    /// Python returns None: not a convertible type, already that format, or a picture it cannot decode (the reference stays)
    Skipped,
    /// the new path (the original is still in place: the caller removes it once the references are written)
    Done(PathBuf),
    /// this port would not do it as Pillow does (animated, GIF, AVIF, 16-bit): the request is Python's
    Decline,
}

/// Whether `convert_to` can answer for this file, without touching it
pub fn convert_plan(path: &Path, target: &str) -> Convert {
    let ext = match target { "jpg" | "jpeg" => "jpg", "png" => "png", "webp" => "webp", "avif" => "avif", _ => return Convert::Skipped };
    if !CONVERTIBLE.contains(&suffix_lower(path).as_str()) {
        return Convert::Skipped;
    }
    let dest = path.with_extension(ext);
    if dest == path {
        return Convert::Skipped;
    }
    if readable(path).is_some() {
        return Convert::Done(dest);
    }
    // next to Python these are Python's; alone, a picture this port cannot read exactly is left as it is rather than flattened
    if crate::config::python_free() { Convert::Skipped } else { Convert::Decline }
}

/// `convert_image_to(path, target, quality)` for a file `convert_plan` accepted: writes the new file; the caller removes the original
pub fn convert_to(path: &Path, target: &str, quality: u8) -> Convert {
    let dest = match convert_plan(path, target) {
        Convert::Done(d) => d,
        other => return other,
    };
    let Some(img) = readable(path) else { return Convert::Skipped };
    let jpeg = target == "jpg" || target == "jpeg";
    let framed = frame(&img, jpeg);
    if encode(&framed, if jpeg { "jpg" } else { target }, quality, &dest).is_none() {
        let _ = std::fs::remove_file(&dest);
        return Convert::Skipped;
    }
    Convert::Done(dest)
}

/// A still picture in memory (an AVIF upload) decoded by ffmpeg into RGBA; only without Python
pub fn decode_bytes_ffmpeg(raw: &[u8]) -> Option<DynamicImage> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("ffmpeg").args(["-v", "error", "-i", "pipe:0", "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let data = raw.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let out = child.wait_with_output().ok()?;
    let _ = writer.join();
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    Some(DynamicImage::ImageRgba8(image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).ok()?.to_rgba8()))
}

#[cfg(test)]
mod faithful {
    use super::*;

    #[test]
    fn a_png_with_anything_but_pixels_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        DynamicImage::new_rgb8(64, 64).save(&path).unwrap();
        let plain = std::fs::read(&path).unwrap();
        assert!(pixels_say_it_all(&plain));
        for kind in [b"caBX", b"pHYs", b"tIME", b"prVt"] {
            let mut crc = flate2::Crc::new();
            crc.update(kind);
            crc.update(&[1; 9]);
            let chunk = [&9u32.to_be_bytes()[..], kind, &[1; 9], &crc.sum().to_be_bytes()[..]].concat();
            let with = [&plain[..33], &chunk, &plain[33..]].concat();
            assert!(!pixels_say_it_all(&with), "{}", String::from_utf8_lossy(kind));
        }
    }

    #[test]
    fn a_conversion_keeps_the_picture_upright() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        let mut jpeg = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90).encode_image(&image::RgbImage::new(80, 40)).unwrap();
        // EXIF with one tag: orientation 6 (turn a quarter clockwise to show)
        let exif = [&b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0"[..]].concat();
        let app1 = [&[0xff, 0xe1][..], &((exif.len() + 2) as u16).to_be_bytes(), &exif].concat();
        std::fs::write(&path, [&jpeg[..2], &app1, &jpeg[2..]].concat()).unwrap();
        let Convert::Done(dest) = convert_to(&path, "webp", 80) else { panic!("not converted") };
        assert_eq!(image::image_dimensions(dest).unwrap(), (40, 80));
    }
}

#[cfg(test)]
mod lossless {
    use super::*;

    fn png(path: &Path, img: &DynamicImage) {
        // uncompressed, as a generator that hurries writes it
        let mut out = vec![];
        let enc = image::codecs::png::PngEncoder::new_with_quality(&mut out, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::NoFilter);
        enc.write_image(img.as_bytes(), img.width(), img.height(), img.color().into()).unwrap();
        std::fs::write(path, out).unwrap();
    }

    /// The PNG with one more chunk before its end (decoders do not mind the checksum of a chunk they skip).
    fn with_chunk(png: &[u8], kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        let mut out = png[..png.len() - 12].to_vec();
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(data);
        out.extend(crc.sum().to_be_bytes());
        out.extend(&png[png.len() - 12..]);
        out
    }

    #[test]
    fn a_png_becomes_webp_with_the_very_same_pixels() {
        let dir = tempfile::tempdir().unwrap();
        // colour under full transparency must survive too
        let rgba = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(300, 200, |x, y| image::Rgba([(x % 7) as u8 * 30, (y % 5) as u8 * 40, 90, if x < 150 { 0 } else { 255 }])));
        let rgb = DynamicImage::ImageRgb8(image::RgbImage::from_fn(300, 200, |x, y| image::Rgb([(x % 9) as u8, (y % 11) as u8, 3])));
        let grey = DynamicImage::ImageLuma8(image::GrayImage::from_fn(300, 200, |x, _| image::Luma([(x % 13) as u8])));
        for (name, img) in [("rgba", rgba), ("rgb", rgb), ("grey", grey)] {
            let path = dir.path().join(format!("{name}.png"));
            png(&path, &img);
            let done = finish_upload(&path, "lossless", "webp").unwrap();
            assert_eq!(done.path, dir.path().join(format!("{name}.webp")), "{name}");
            assert_eq!(done.remove.as_deref(), Some(path.as_path()));
            assert_eq!(image::open(&done.path).unwrap().to_rgba8(), img.to_rgba8(), "{name}");
            assert!(dir.path().join(format!("{name}_thumb.webp")).is_file());
        }
    }

    #[test]
    fn what_carries_more_than_pixels_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let img = DynamicImage::ImageRgb8(image::RgbImage::from_fn(300, 200, |x, y| image::Rgb([(x % 9) as u8, (y % 11) as u8, 3])));
        let plain = dir.path().join("plain.png");
        png(&plain, &img);
        let bytes = std::fs::read(&plain).unwrap();
        let mut trailing = bytes.clone();
        trailing.extend(b"hidden");
        let mut cases = vec![("trailing.png".to_string(), trailing)];
        for kind in [b"tEXt", b"zTXt", b"iTXt", b"iCCP", b"eXIf", b"gAMA", b"cHRM", b"acTL"] {
            cases.push((format!("{}.png", String::from_utf8_lossy(kind)), with_chunk(&bytes, kind, b"parameters\\0a lighthouse")));
        }
        let deep = DynamicImage::ImageRgb16(img.to_rgb16());
        let deep_path = dir.path().join("deep.png");
        png(&deep_path, &deep);
        cases.push(("deep.png".into(), std::fs::read(&deep_path).unwrap()));
        for (name, content) in cases {
            let path = dir.path().join(&name);
            std::fs::write(&path, &content).unwrap();
            if let Some(done) = finish_upload(&path, "lossless", "webp") {
                assert_eq!((done.path.as_path(), done.remove), (path.as_path(), None), "{name}");
            }
            assert_eq!(std::fs::read(&path).unwrap(), content, "{name}");
        }
        for name in ["a.jpg", "b.gif"] {
            let path = dir.path().join(name);
            img.save(&path).unwrap();
            let before = std::fs::read(&path).unwrap();
            if let Some(done) = finish_upload(&path, "lossless", "webp") {
                assert_eq!(done.path, path, "{name}");
            }
            assert_eq!(std::fs::read(&path).unwrap(), before, "{name}");
        }
    }
}
