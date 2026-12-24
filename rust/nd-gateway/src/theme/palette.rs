//! The palette maker (TH-24): a whole readable palette from one seed colour, built in OKLCH, with no AI and no chance. The same input gives the same output,
//! and every colour that is read as text reaches TH-11's contrast on `bg`, `bg2` and `bg3` by construction. Also three seed colours from a picture.

use super::contrast::{nearest_passing, parse_hex, to_hex, CONTRAST_TEXT_MIN};
use super::limits::{PALETTE_PICTURE_SEEDS, PALETTE_PICTURE_SIDE};
use super::schema::{Level, P};
use serde_json::{Map, Value};

pub const BASES: [&str; 2] = ["dark", "light"];
pub const FEELS: [&str; 5] = ["muted", "vivid", "warm", "cold", "mono"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feel {
    Muted,
    Vivid,
    Warm,
    Cold,
    Mono,
}

impl Feel {
    pub fn from_word(w: &str) -> Option<Feel> {
        [Feel::Muted, Feel::Vivid, Feel::Warm, Feel::Cold, Feel::Mono].into_iter().zip(FEELS).find(|(_, n)| *n == w).map(|(f, _)| f)
    }
}

// ---- OKLCH ----

fn to_linear(v: u8) -> f64 {
    let s = f64::from(v) / 255.0;
    if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(v: f64) -> u8 {
    let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// (lightness 0..1, chroma, hue in degrees) of an sRGB colour.
pub fn to_oklch(c: [u8; 3]) -> (f64, f64, f64) {
    let [r, g, b] = c.map(to_linear);
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    let lum = 0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s;
    let a = 1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s;
    let b = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s;
    (lum, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.0))
}

/// The sRGB colour of an OKLCH one; chroma is lowered until it exists on a screen.
pub fn from_oklch(l: f64, chroma: f64, hue: f64) -> [u8; 3] {
    let (sin, cos) = hue.to_radians().sin_cos();
    let rgb = |c: f64| -> [f64; 3] {
        let (a, b) = (c * cos, c * sin);
        let lc = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
        let mc = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
        let sc = (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
        [
            4.076_741_662_1 * lc - 3.307_711_591_3 * mc + 0.230_969_929_2 * sc,
            -1.268_438_004_6 * lc + 2.609_757_401_1 * mc - 0.341_319_396_5 * sc,
            -0.004_196_086_3 * lc - 0.703_418_614_7 * mc + 1.707_614_701_0 * sc,
        ]
    };
    let mut c = chroma.max(0.0);
    while c > 0.001 && rgb(c).iter().any(|v| !(-0.0005..=1.0005).contains(v)) {
        c *= 0.95;
    }
    rgb(c).map(|v| from_linear(v.clamp(0.0, 1.0)))
}

/// `from` turned `share` of the short way towards `to`.
fn turn(from: f64, to: f64, share: f64) -> f64 {
    let way = (to - from + 540.0).rem_euclid(360.0) - 180.0;
    (from + way * share).rem_euclid(360.0)
}

/// The whole palette of one seed, as the theme's flat colour keys.
pub fn make(seed: [u8; 3], light: bool, feel: Option<Feel>) -> Vec<(&'static str, String)> {
    let (seed_l, seed_c, seed_h) = to_oklch(seed);
    let grey = seed_c < 0.02;
    let pull = |h: f64, share: f64| match feel {
        Some(Feel::Warm) => turn(h, 60.0, share),
        Some(Feel::Cold) => turn(h, 250.0, share),
        _ => h,
    };
    // the surfaces: a trace of one hue
    let surface_hue = pull(seed_h, 1.0);
    let surface_chroma = match feel {
        Some(Feel::Muted) => 0.01,
        Some(Feel::Vivid) => 0.04,
        Some(Feel::Warm | Feel::Cold) => 0.03,
        _ => 0.022,
    } * if grey && !matches!(feel, Some(Feel::Warm | Feel::Cold)) { 0.0 } else { 1.0 };
    let surface = |l: f64| from_oklch(l, surface_chroma, surface_hue);
    let steps: [f64; 6] = if light { [0.945, 0.982, 0.912, 0.82, 0.26, 0.46] } else { [0.165, 0.205, 0.25, 0.36, 0.91, 0.72] };
    let [bg, bg2, bg3, border] = [0, 1, 2, 3].map(|i| surface(steps[i]));
    let all = [bg, bg2, bg3];
    let read = |c: [u8; 3]| nearest_passing(c, &all, CONTRAST_TEXT_MIN).unwrap_or(c);
    // the colours: the seed's own chroma, shaped by the feel
    let chroma = match feel {
        _ if grey => seed_c,
        Some(Feel::Muted) => (seed_c * 0.55).min(0.08),
        Some(Feel::Vivid) => (seed_c * 1.35).max(0.18),
        _ => seed_c.max(0.09),
    };
    let lightness = if light { seed_l.clamp(0.35, 0.56) } else { seed_l.clamp(0.66, 0.84) };
    let hue = pull(seed_h, 0.2);
    let colour = |l: f64, h: f64| read(from_oklch(l, chroma, h));
    let mono = feel == Some(Feel::Mono);
    let accent = colour(lightness, hue);
    let (l2, l3, ly) = if light { (0.46, 0.38, 0.55) } else { (0.74, 0.82, 0.88) };
    let neon2 = colour(l2, if mono { hue } else { pull(hue + 150.0, 0.3) });
    let neon3 = colour(l3, if mono { hue } else { pull(hue - 70.0, 0.3) });
    let yellow = colour(ly, if mono { hue } else { 90.0 });
    let glow = from_oklch(if light { 0.62 } else { 0.72 }, chroma, hue);
    [
        ("accent", accent),
        ("bg", bg),
        ("bg2", bg2),
        ("bg3", bg3),
        ("border", border),
        ("neon2", neon2),
        ("neon3", neon3),
        ("yellow", yellow),
        ("text", read(surface(steps[4]))),
        ("text_dim", read(surface(steps[5]))),
        ("hero_glow_color", glow),
    ]
    .into_iter()
    .map(|(k, c)| (k, to_hex(c)))
    .collect()
}

/// `"palette": "#c43a2e"` or `{"seed": "#c43a2e", "base": "dark", "feel": "warm"}` in a theme file. `None` when nothing can be made of it.
pub(super) fn read(p: &mut P, v: &Value) -> Option<Vec<(&'static str, String)>> {
    let empty = Map::new();
    let (seed, o) = match v {
        Value::Object(o) => (o.get("seed").cloned().unwrap_or(Value::Null), o),
        other => (other.clone(), &empty),
    };
    p.unknown_keys(o, "palette", &["seed", "base", "feel"]);
    let seed = parse_hex(&p.hex(&seed, "palette.seed")?)?;
    let present = |k: &str| o.get(k).filter(|v| !v.is_null() && v.as_str() != Some(""));
    let light = present("base").and_then(|v| p.word(v, "palette.base", &BASES)) == Some("light");
    let feel = present("feel").and_then(|v| p.word(v, "palette.feel", &FEELS)).and_then(Feel::from_word);
    p.note("palette", Level::Info, "the colours were made from the seed; a colour the file also names keeps its own value");
    Some(make(seed, light, feel))
}

// ---- seeds from a picture ----

/// Up to three colours that stand for a picture, the most colourful of the large groups first: k-means on a small copy, started from fixed points, so the
/// same picture gives the same colours. `None` when the bytes are not a picture this server reads.
pub fn seeds_from_picture(bytes: &[u8]) -> Option<Vec<String>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    seeds_of(reader.decode().ok()?)
}

/// The same from pixels the browser read (`rrggbb` six letters each, at most the small copy's size): for a picture the server cannot decode (AVIF, which the
/// app's own uploads are).
pub fn seeds_from_sample(hex: &str) -> Option<Vec<String>> {
    let count = hex.len() / 6;
    if count == 0 || hex.len() % 6 != 0 || count > (PALETTE_PICTURE_SIDE * PALETTE_PICTURE_SIDE) as usize || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Vec<u8> = (0..count * 3).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0)).collect();
    seeds_of(image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(count as u32, 1, bytes)?))
}

fn seeds_of(picture: image::DynamicImage) -> Option<Vec<String>> {
    // a row of samples is measured as it is
    let small = if picture.height() == 1 { picture } else { picture.thumbnail(PALETTE_PICTURE_SIDE, PALETTE_PICTURE_SIDE) }.to_rgba8();
    let pixels: Vec<[f64; 3]> = small.pixels().filter(|p| p.0[3] >= 128).map(|p| [f64::from(p.0[0]), f64::from(p.0[1]), f64::from(p.0[2])]).collect();
    if pixels.is_empty() {
        return None;
    }
    let dist = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>();
    // farthest points from one another, beginning with the average
    let mean = |set: &[[f64; 3]]| {
        let mut m = [0.0; 3];
        for p in set {
            (0..3).for_each(|i| m[i] += p[i] / set.len() as f64);
        }
        m
    };
    let mut centres = vec![mean(&pixels)];
    while centres.len() < PALETTE_PICTURE_SEEDS {
        let far = pixels.iter().map(|p| (p, centres.iter().map(|c| dist(p, c)).fold(f64::MAX, f64::min))).max_by(|a, b| a.1.total_cmp(&b.1))?;
        if far.1 < 1.0 {
            break;
        }
        centres.push(*far.0);
    }
    let mut groups: Vec<Vec<[f64; 3]>> = vec![];
    for _ in 0..12 {
        groups = vec![vec![]; centres.len()];
        for p in &pixels {
            let nearest = (0..centres.len()).min_by(|a, b| dist(p, &centres[*a]).total_cmp(&dist(p, &centres[*b])))?;
            groups[nearest].push(*p);
        }
        for (c, g) in centres.iter_mut().zip(&groups) {
            if !g.is_empty() {
                *c = mean(g);
            }
        }
    }
    let mut out: Vec<(f64, String)> = centres
        .iter()
        .zip(&groups)
        .filter(|(_, g)| !g.is_empty())
        .map(|(c, g)| {
            let rgb = c.map(|v| v.round().clamp(0.0, 255.0) as u8);
            ((g.len() as f64 / pixels.len() as f64) * (0.02 + to_oklch(rgb).1), to_hex(rgb))
        })
        .collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut seeds: Vec<String> = out.into_iter().map(|(_, h)| h).collect();
    seeds.dedup();
    Some(seeds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::contrast::{self, ratio};
    use serde_json::json;

    /// 500 colours spread over the cube, the corners and greys among them.
    fn seeds() -> Vec<[u8; 3]> {
        let mut out = vec![[0, 0, 0], [255, 255, 255], [128, 128, 128], [255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [0, 255, 255], [255, 0, 255]];
        let mut x = 0x1234_5678_u32;
        while out.len() < 500 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            out.push([(x >> 24) as u8, (x >> 16) as u8, (x >> 8) as u8]);
        }
        out
    }

    #[test]
    fn every_seed_base_and_feel_gives_a_readable_stable_palette() {
        let feels = [None, Some(Feel::Muted), Some(Feel::Vivid), Some(Feel::Warm), Some(Feel::Cold), Some(Feel::Mono)];
        for seed in seeds() {
            for light in [false, true] {
                for feel in feels {
                    let p = make(seed, light, feel);
                    assert_eq!(p, make(seed, light, feel));
                    let get = |k: &str| parse_hex(&p.iter().find(|(n, _)| *n == k).unwrap().1).unwrap();
                    let bgs = [get("bg"), get("bg2"), get("bg3")];
                    assert!(bgs[0] != bgs[1] && bgs[1] != bgs[2] && bgs[0] != bgs[2], "{seed:?} {light} {feel:?}: {bgs:?}");
                    for k in ["text", "text_dim", "accent", "neon2", "neon3", "yellow"] {
                        for bg in bgs {
                            assert!(ratio(get(k), bg) >= CONTRAST_TEXT_MIN, "{seed:?} {light} {feel:?} {k}: {}", ratio(get(k), bg));
                        }
                    }
                    let theme: Map<String, Value> = p.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                    // a colour that reads on a light page is too dark for black letters on a button; the page writes those in white, and only that may be said
                    let said: Vec<String> = contrast::report(&theme, &p[0].1).into_iter().filter(|s| !(light && s.starts_with("Black text on"))).collect();
                    assert!(said.is_empty(), "{seed:?} {light} {feel:?}: {said:?}");
                    for k in ["accent", "neon2"] {
                        assert!(ratio(contrast::on(get(k)), get(k)) >= CONTRAST_TEXT_MIN, "{seed:?} {k}");
                    }
                    assert_eq!(contrast::luminance(bgs[0]) > contrast::LIGHT_BG_LUMINANCE, light);
                }
            }
        }
    }

    #[test]
    fn oklch_goes_there_and_back() {
        for c in seeds() {
            let (l, ch, h) = to_oklch(c);
            let back = from_oklch(l, ch, h);
            for i in 0..3 {
                assert!(i16::from(back[i]).abs_diff(i16::from(c[i])) <= 2, "{c:?} {back:?}");
            }
        }
    }

    #[test]
    fn a_picture_gives_its_colours_and_the_same_ones_again() {
        let mut img = image::RgbImage::from_pixel(90, 60, image::Rgb([20, 20, 30]));
        for (x, y, p) in img.enumerate_pixels_mut() {
            if x < 30 {
                *p = image::Rgb([196, 58, 46]);
            } else if y < 15 {
                *p = image::Rgb([230, 184, 74]);
            }
        }
        let mut bytes = std::io::Cursor::new(vec![]);
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let seeds = seeds_from_picture(bytes.get_ref()).unwrap();
        assert_eq!(seeds.len(), 3, "{seeds:?}");
        assert_eq!(seeds, seeds_from_picture(bytes.get_ref()).unwrap());
        let near = |h: &str, c: [u8; 3]| parse_hex(h).unwrap().iter().zip(c).all(|(a, b)| a.abs_diff(b) < 40);
        assert!(near(&seeds[0], [196, 58, 46]), "the large red first: {seeds:?}");
        assert!(seeds_from_picture(b"not a picture").is_none());
    }
}
