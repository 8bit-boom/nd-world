//! Decoding the names of zip entries written without the UTF-8 flag (docs/IMPORT_PLAN.md 2.3).
//!
//! Windows "Send to → Compressed folder" on a Russian system writes names in CP866, WinRAR/7-Zip on the same system often in CP1251, and the zip
//! crate would show either as CP437 noise. The choice is made per archive, not per file: every name that is not valid UTF-8 is decoded with CP866,
//! CP1251 and CP437, each candidate is scored over the whole archive, and the best total wins (a tie goes to CP866). The GM can override the choice.

use encoding_rs::{IBM866, WINDOWS_1251};

pub const ENCODINGS: [&str; 4] = ["utf8", "cp866", "cp1251", "cp437"];

/// The labels the dialog shows.
pub fn label(enc: &str) -> &'static str {
    match enc {
        "cp866" => "CP866 (Russian DOS / Windows Explorer)",
        "cp1251" => "CP1251 (Russian Windows)",
        "cp437" => "CP437 (old DOS)",
        _ => "UTF-8",
    }
}

pub fn is_known(enc: &str) -> bool {
    ENCODINGS.contains(&enc)
}

const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó',
    'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼',
    '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ',
    'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

/// The zip crate's own reading of a name without the UTF-8 flag: CP437.
pub fn cp437(raw: &[u8]) -> String {
    raw.iter().map(|b| if *b < 0x80 { *b as char } else { CP437_HIGH[(*b - 0x80) as usize] }).collect()
}

/// A name decoded with the chosen encoding (`utf8` is lossy only for bytes that are not UTF-8).
pub fn decode(raw: &[u8], enc: &str) -> String {
    match enc {
        "cp866" => IBM866.decode_without_bom_handling(raw).0.into_owned(),
        "cp1251" => WINDOWS_1251.decode_without_bom_handling(raw).0.into_owned(),
        "cp437" => cp437(raw),
        _ => String::from_utf8_lossy(raw).into_owned(),
    }
}

fn is_cyrillic(c: char) -> bool {
    matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')
}

/// How natural a decoded name looks: +2 per basic Cyrillic letter, +1 per ASCII letter, digit, space or `._-()`, −3 per box-drawing or control
/// character, −2 per Latin-1 letter or Greek letter mixed into a name that has Cyrillic letters.
fn score(s: &str) -> i64 {
    let cyr = s.chars().any(is_cyrillic);
    s.chars()
        .map(|c| {
            if is_cyrillic(c) {
                2
            } else if c.is_ascii_alphanumeric() || " ._-()".contains(c) {
                1
            } else if ('\u{2500}'..='\u{257f}').contains(&c) || ('\u{80}'..='\u{9f}').contains(&c) || c.is_control() {
                -3
            } else if cyr && (('\u{c0}'..='\u{ff}').contains(&c) || ('\u{370}'..='\u{3ff}').contains(&c)) {
                -2
            } else {
                0
            }
        })
        .sum()
}

/// The encoding that fits the whole archive: `utf8` when every name is valid UTF-8, else the best of CP866, CP1251 and CP437 (ties: CP866).
pub fn choose_encoding(raw_names: &[&[u8]]) -> &'static str {
    let legacy: Vec<&[u8]> = raw_names.iter().copied().filter(|r| std::str::from_utf8(r).is_err()).collect();
    if legacy.is_empty() {
        return "utf8";
    }
    let mut best = ("cp866", i64::MIN);
    for enc in ["cp866", "cp1251", "cp437"] {
        let total: i64 = legacy.iter().map(|r| score(&decode(r, enc))).sum();
        if total > best.1 {
            best = (enc, total);
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc866(s: &str) -> Vec<u8> {
        IBM866.encode(s).0.into_owned()
    }

    fn enc1251(s: &str) -> Vec<u8> {
        WINDOWS_1251.encode(s).0.into_owned()
    }

    #[test]
    fn cp866_names_win() {
        let a = enc866("Привет.md");
        assert_eq!(a, vec![0x8F, 0xE0, 0xA8, 0xA2, 0xA5, 0xE2, b'.', b'm', b'd']);
        let b = enc866("Персонажи/Мира.md");
        let c = enc866("Локации/Гавань.md");
        let names: Vec<&[u8]> = vec![&a, &b, &c, b"readme.txt"];
        assert_eq!(choose_encoding(&names), "cp866");
        assert_eq!(decode(&a, "cp866"), "Привет.md");
        assert_eq!(decode(&b, "cp866"), "Персонажи/Мира.md");
    }

    #[test]
    fn cp1251_names_win() {
        let a = enc1251("Привет.md");
        assert_eq!(a[..6], [0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2]);
        let b = enc1251("Фракции/Стража порта.md");
        let c = enc1251("Заметки сессии 3.txt");
        let names: Vec<&[u8]> = vec![&a, &b, &c];
        assert_eq!(choose_encoding(&names), "cp1251");
        assert_eq!(decode(&a, "cp1251"), "Привет.md");
    }

    #[test]
    fn utf8_without_flag_is_utf8() {
        let a = "Привет.md".as_bytes();
        let b = "Мира/Заметка.md".as_bytes();
        assert_eq!(choose_encoding(&[a, b]), "utf8");
        assert_eq!(decode(a, "utf8"), "Привет.md");
    }

    #[test]
    fn ascii_only_stays_ascii() {
        assert_eq!(choose_encoding(&[b"a.md", b"dir/b.txt"]), "utf8");
        assert_eq!(choose_encoding(&[]), "utf8");
    }

    #[test]
    fn a_single_accented_name_is_decided_by_the_score_not_a_crash() {
        // "Café.md" in CP437 is 'é' = 0x82: the archive-wide score may prefer CP866 for one lone byte, which is why the GM can switch it
        let raw = [b'C', b'a', b'f', 0x82, b'.', b'm', b'd'];
        let e = choose_encoding(&[&raw]);
        assert!(ENCODINGS.contains(&e));
        assert_eq!(decode(&raw, "cp437"), "Café.md");
    }

    #[test]
    fn cp437_table_is_complete() {
        assert_eq!(cp437(&[0x80, 0xFF, 0xB0]), "Ç\u{a0}░");
        assert_eq!(cp437(b"abc"), "abc");
        assert_eq!(CP437_HIGH.len(), 128);
    }
}
