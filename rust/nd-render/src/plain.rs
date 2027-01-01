//! Unusual text (docs/TEXT_STYLES.md): the stored text is never changed; these give the plain readings the app needs where a
//! flood of combining marks or a styled Unicode letter would get in the way. `static/js/nd-text-core.js` mirrors them for the page.
use std::borrow::Cow;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// A letter under this many diacritics makes its word a flood (Vietnamese and polytonic Greek stay at two or three at most,
/// and composed letters do not count: only marks that are written as marks).
pub const FLOOD_DIACRITICS: usize = 3;
/// ... or this many marks of any script.
pub const FLOOD_MARKS: usize = 5;

/// The effect tags of Markdown fields (`[glitch]…[/glitch]`); `redacted`, `font=…` and `color=…` are handled by their own renderers.
pub const FX_TAGS: [&str; 11] = ["glitch", "whisper", "flicker", "bleed", "runic", "redacted", "spill", "static", "holo", "fae", "eldritch"];

/// The combining marks text generators pile up: the "Combining Diacritical Marks" blocks, Cyrillic's and the symbol ones.
pub fn is_diacritic(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

/// Characters that show nothing and split a word for a program: zero width, soft hyphen, bidi controls, variation selectors.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0000}'..='\u{e007f}')
}

/// Small capitals (phonetic letters a generator uses as a style).
fn small_cap(c: char) -> Option<char> {
    const FROM: &str = "ᴀʙᴄᴅᴇꜰɢʜɪᴊᴋʟᴍɴᴏᴘǫʀꜱᴛᴜᴠᴡʏᴢ";
    const TO: &str = "abcdefghijklmnopqrstuvwyz";
    FROM.chars().position(|x| x == c).and_then(|i| TO.chars().nth(i))
}

/// A styled letter or digit (mathematical alphabets, letterlike symbols, fullwidth, circled, squared) as the ordinary one.
fn styled(c: char) -> Option<char> {
    let u = c as u32;
    // negative circled and negative squared capitals have no compatibility form
    for base in [0x1f150u32, 0x1f170] {
        if (base..base + 26).contains(&u) {
            return char::from_u32('A' as u32 + (u - base));
        }
    }
    let candidate = matches!(u, 0x2100..=0x214f | 0x2460..=0x24ff | 0x1d400..=0x1d7ff | 0x1f100..=0x1f149 | 0xff01..=0xff5e);
    if !candidate {
        return None;
    }
    let mut it = std::iter::once(c).nfkc();
    match (it.next(), it.next()) {
        (Some(one), None) if one != c && (one.is_alphanumeric() || (0xff01..=0xff5e).contains(&u)) => Some(one),
        _ => None,
    }
}

fn marks_of(cluster: &str) -> (usize, usize) {
    cluster.chars().fold((0, 0), |(d, m), c| (d + usize::from(is_diacritic(c)), m + usize::from(is_combining_mark(c))))
}

/// True when a letter of `s` is buried under marks.
pub fn is_flood(s: &str) -> bool {
    if s.is_ascii() {
        return false;
    }
    s.graphemes(true).any(|g| {
        let (d, m) = marks_of(g);
        d >= FLOOD_DIACRITICS || m >= FLOOD_MARKS
    })
}

/// One word without its flood: every diacritic and invisible character out, and any other mark beyond the second on a letter.
fn drain(word: &str, out: &mut String) {
    let mut stripped = String::new();
    for g in word.graphemes(true) {
        let decomposed: String = g.nfd().filter(|c| !is_diacritic(*c) && !is_invisible(*c)).collect();
        let heavy = marks_of(&decomposed).1 >= FLOOD_MARKS;
        stripped.extend(decomposed.chars().filter(|c| !(heavy && is_combining_mark(*c))));
    }
    out.extend(stripped.nfc());
}

fn words_and_gaps(s: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut rest = s;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let space = first.is_whitespace();
        let end = rest.find(|c: char| c.is_whitespace() != space).unwrap_or(rest.len());
        let (head, tail) = rest.split_at(end);
        rest = tail;
        Some((head, space))
    })
}

/// The plain reading: floods drained, styled letters ordinary. Ordinary accented text and other scripts come back as they were.
pub fn plain(s: &str) -> Cow<'_, str> {
    if s.is_ascii() {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    for (word, space) in words_and_gaps(s) {
        if space {
            out.push_str(word);
        } else if is_flood(word) {
            drain(word, &mut out);
        } else {
            out.push_str(word);
        }
    }
    let caps = out.chars().filter(|c| small_cap(*c).is_some()).count() >= 2;
    if out.chars().any(|c| styled(c).is_some() || (caps && small_cap(c).is_some())) {
        out = out.chars().map(|c| styled(c).or_else(|| if caps { small_cap(c) } else { None }).unwrap_or(c)).collect();
    }
    if out == s { Cow::Borrowed(s) } else { Cow::Owned(out) }
}

/// Elder Futhark (and the Anglo-Frisian runes GMs mix in) read back as letters; `styles.js` writes them the other way.
fn rune(c: char) -> Option<&'static str> {
    Some(match c {
        'ᚠ' => "f", 'ᚢ' => "u", 'ᚦ' => "th", 'ᚨ' | 'ᚪ' | 'ᚫ' => "a", 'ᚱ' => "r", 'ᚲ' | 'ᚳ' => "k", 'ᚷ' => "g", 'ᚹ' => "w",
        'ᚺ' | 'ᚻ' => "h", 'ᚾ' => "n", 'ᛁ' => "i", 'ᛃ' | 'ᛄ' => "j", 'ᛇ' => "ei", 'ᛈ' => "p", 'ᛉ' => "z", 'ᛊ' | 'ᛋ' => "s",
        'ᛏ' => "t", 'ᛒ' => "b", 'ᛖ' => "e", 'ᛗ' => "m", 'ᛚ' => "l", 'ᛜ' | 'ᛝ' => "ng", 'ᛞ' => "d", 'ᛟ' => "o", 'ᛣ' => "k",
        'ᛪ' => "x", 'ᚴ' => "k", 'ᛦ' => "y", '᛫' | '᛬' => " ",
        _ => return None,
    })
}

/// The effect, colour and font tags out, their text kept.
pub fn strip_fx(s: &str) -> Cow<'_, str> {
    if !s.contains('[') {
        return Cow::Borrowed(s);
    }
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = R.get_or_init(|| {
        regex::Regex::new(&format!(r"(?i)\[/?(?:{}|font|color)(?:=[^\]\n]{{0,40}})?\]", FX_TAGS.join("|"))).expect("a fixed pattern")
    });
    re.replace_all(s, "")
}

/// A name as a browser tab, a file name or a log shows it.
pub fn title(s: &str) -> String {
    plain(&strip_fx(s)).into_owned()
}

/// What text is matched by: plain, no effect tags, lower case, Latin accents off, runes as letters, invisible characters off.
pub fn skeleton(s: &str) -> String {
    if s.is_ascii() {
        return strip_fx(s).to_ascii_lowercase();
    }
    let s = strip_fx(s);
    let p = plain(&s);
    let mut out = String::with_capacity(p.len());
    let mut latin = false;
    for c in p.nfd() {
        if is_combining_mark(c) {
            // an accent on a Latin letter does not matter to a search; the breve of й, a Hindi vowel and the like do
            if !(latin && is_diacritic(c)) {
                out.push(c);
            }
            continue;
        }
        if is_invisible(c) {
            continue;
        }
        latin = c.is_ascii_alphabetic() || matches!(c, '\u{c0}'..='\u{24f}');
        if let Some(r) = rune(c) {
            out.push_str(r);
        } else if let Some(l) = small_cap(c) {
            out.push(l);
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out.nfc().collect()
}

/// True when the plain reading differs from the text: a flood or styled letters.
pub fn is_styled(s: &str) -> bool {
    !s.is_ascii() && (matches!(plain(s), Cow::Owned(_)) || s.chars().any(|c| rune(c).is_some()))
}

/// At most `max` grapheme clusters: a letter is never parted from its marks, nor an emoji cut in two.
pub fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    s.grapheme_indices(true).nth(max).map_or(s, |(i, _)| &s[..i])
}

/// Grapheme clusters of `s`.
pub fn len(s: &str) -> usize {
    s.graphemes(true).count()
}

fn core(word: &str) -> &str {
    word.trim_matches(|c: char| c.is_ascii_punctuation() || matches!(c, '“' | '”' | '‘' | '’' | '«' | '»' | '…' | '—'))
}

/// A model was given the plain reading of `old` and wrote `new`: put the GM's styled text back, so the answer cannot quietly replace it.
/// The whole of `old` returns when nothing but the styling differs; otherwise each word the model repeated plainly gets its styled form
/// back (unless `old` also has that word written plainly, where the model's word is left as it is).
pub fn restyle(old: &str, new: &str) -> String {
    if old.is_ascii() || new == old {
        return new.to_string();
    }
    if plain(new).trim_end() == plain(old).trim_end() && plain(new) == *new {
        return old.to_string();
    }
    let mut styled_words: std::collections::HashMap<String, &str> = Default::default();
    let mut plain_words: std::collections::HashSet<&str> = Default::default();
    for (word, space) in words_and_gaps(old) {
        let w = core(word);
        if space || w.is_empty() {
            continue;
        }
        match plain(w) {
            Cow::Owned(p) => {
                styled_words.entry(p).or_insert(w);
            }
            Cow::Borrowed(_) => {
                plain_words.insert(w);
            }
        }
    }
    if styled_words.is_empty() {
        return new.to_string();
    }
    let mut out = String::with_capacity(new.len());
    for (word, space) in words_and_gaps(new) {
        let w = core(word);
        match styled_words.get(w).filter(|_| !space && !w.is_empty() && !plain_words.contains(w)) {
            Some(st) => out.push_str(&word.replacen(w, st, 1)),
            None => out.push_str(word),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zalgo(s: &str, n: usize) -> String {
        const MARKS: [char; 8] = ['\u{301}', '\u{316}', '\u{489}', '\u{30d}', '\u{353}', '\u{311}', '\u{35c}', '\u{20dd}'];
        let mut out = String::new();
        for (i, c) in s.chars().enumerate() {
            out.push(c);
            if c != ' ' {
                (0..n).for_each(|k| out.push(MARKS[(i + k) % MARKS.len()]));
            }
        }
        out
    }

    #[test]
    fn a_flood_reads_plainly_and_is_found() {
        let z = zalgo("Moerte", 9);
        assert!(is_flood(&z));
        assert_eq!(plain(&z), "Moerte");
        assert_eq!(skeleton(&z), "moerte");
        assert_eq!(plain(&zalgo("the Old God", 4)), "the Old God");
    }

    #[test]
    fn ordinary_writing_is_left_alone() {
        for s in ["Crème brûlée", "Việt Nam", "Ёж и йод", "हिन्दी क्षत्रिय", "مَرْحَبًا", "港口", "Ἀθῆναι", "👨‍👩‍👧 family", "x² ½ ﬁn"] {
            assert_eq!(plain(s), s, "{s}");
            assert!(!is_flood(s), "{s}");
        }
        assert_eq!(skeleton("Crème Brûlée"), "creme brulee");
        assert_eq!(skeleton("Йод"), "йод");
    }

    #[test]
    fn styled_letters_and_runes_fold() {
        for s in ["𝔐𝔬𝔢𝔯𝔱𝔢", "𝓜𝓸𝓮𝓻𝓽𝓮", "Ｍｏｅｒｔｅ", "ᴍᴏᴇʀᴛᴇ", "Ⓜⓞⓔⓡⓣⓔ", "🅼🅾🅴🆁🆃🅴", "𝕄𝕠𝕖𝕣𝕥𝕖", "ᛗᛟᛖᚱᛏᛖ", "[glitch]Mo[/glitch]erte", "Mo\u{200b}erte"] {
            assert_eq!(skeleton(s), "moerte", "{s}");
        }
        assert_eq!(plain("𝔐𝔬𝔢𝔯𝔱𝔢"), "Moerte");
        assert_eq!(plain("ᛗᛟᛖᚱᛏᛖ"), "ᛗᛟᛖᚱᛏᛖ", "runes are writing, not decoration");
        assert_eq!(title("[font=Elvish]Moerte[/font]"), "Moerte");
    }

    #[test]
    fn clipping_keeps_clusters_whole() {
        let z = zalgo("abcdef", 5);
        let c = clip(&z, 3);
        assert_eq!(len(c), 3);
        assert_eq!(plain(c), "abc");
        assert_eq!(clip("👨‍👩‍👧ab", 2), "👨‍👩‍👧a");
        assert_eq!(clip("ab", 5), "ab");
    }

    #[test]
    fn a_model_cannot_replace_a_styled_name() {
        let z = zalgo("Moerte", 6);
        assert_eq!(restyle(&z, "Moerte"), z);
        assert_eq!(restyle(&format!("{z}, god of death."), "Moerte, god of death and rot."), format!("{z}, god of death and rot."));
        assert_eq!(restyle(&z, "Mortis"), "Mortis", "a real rename goes through");
        assert_eq!(restyle("Moerte", "Moerte the Pale"), "Moerte the Pale");
        let both = format!("{z} is not Moerte");
        assert_eq!(restyle(&both, "Moerte is not here"), "Moerte is not here");
    }
}
