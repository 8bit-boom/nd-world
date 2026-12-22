//! WCAG 2 contrast arithmetic for theme colours (TH-01 uses it for the link colour; TH-11 widens it into a checker).

/// Contrast needed for normal-size text (WCAG AA).
pub const CONTRAST_TEXT_MIN: f64 = 4.5;
/// Contrast needed for large text and UI shapes.
pub const CONTRAST_LARGE_MIN: f64 = 3.0;

/// `#rgb` / `#rrggbb` to 0..255 channels.
pub fn parse_hex(h: &str) -> Option<[u8; 3]> {
    let h = h.strip_prefix('#')?;
    let one = |s: &str| u8::from_str_radix(s, 16).ok();
    match h.len() {
        3 => {
            let c: Vec<u8> = h.chars().map(|c| one(&format!("{c}{c}"))).collect::<Option<_>>()?;
            Some([c[0], c[1], c[2]])
        }
        6 => Some([one(&h[0..2])?, one(&h[2..4])?, one(&h[4..6])?]),
        _ => None,
    }
}

pub fn to_hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn lin(v: u8) -> f64 {
    let s = f64::from(v) / 255.0;
    if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

pub fn luminance(c: [u8; 3]) -> f64 {
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// WCAG 2 contrast ratio, 1.0 ..= 21.0.
pub fn ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

/// The least change of `fg` (towards white, or towards black when that is nearer to passing) that reaches `min` on every background.
/// `None` when `fg` already passes everywhere.
pub fn nearest_passing(fg: [u8; 3], backgrounds: &[[u8; 3]], min: f64) -> Option<[u8; 3]> {
    let passes = |c: [u8; 3]| backgrounds.iter().all(|b| ratio(c, *b) >= min);
    if passes(fg) {
        return None;
    }
    let mix = |target: u8, t: f64| -> [u8; 3] { [0, 1, 2].map(|i| (f64::from(fg[i]) + (f64::from(target) - f64::from(fg[i])) * t).round().clamp(0.0, 255.0) as u8) };
    // lighter when the backgrounds are dark, darker when they are light
    let avg = backgrounds.iter().map(|b| luminance(*b)).sum::<f64>() / backgrounds.len().max(1) as f64;
    let target = if avg < 0.4 { 255 } else { 0 };
    for step in 1..=100 {
        let c = mix(target, f64::from(step) / 100.0);
        if passes(c) {
            return Some(c);
        }
    }
    Some([target; 3])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_on_white_is_21() {
        assert!((ratio([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 1e-9);
        assert_eq!(parse_hex("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_hex("#0a0a0f"), Some([10, 10, 15]));
        assert_eq!(parse_hex("red"), None);
    }

    #[test]
    fn a_weak_accent_gets_a_passing_shade_and_a_strong_one_none() {
        let bg = [parse_hex("#0a0a0f").unwrap(), parse_hex("#0f0f1a").unwrap(), parse_hex("#14141f").unwrap()];
        let weak = parse_hex("#4a2060").unwrap();
        let fixed = nearest_passing(weak, &bg, CONTRAST_TEXT_MIN).expect("weak");
        assert!(bg.iter().all(|b| ratio(fixed, *b) >= CONTRAST_TEXT_MIN));
        assert!(nearest_passing(parse_hex("#00f0ff").unwrap(), &bg, CONTRAST_TEXT_MIN).is_none());
    }
}
