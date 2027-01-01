//! Text in any script: the folds the app needs where Python used `str.lower()` / `casefold()` / a slug regex.
//!
//! `ascii_fold` turns a name into lower-case ASCII for URL slugs: Cyrillic, Greek and accented Latin are transliterated, other scripts (CJK, Arabic ...)
//! have no ASCII form and become separators, so the caller's own fallback ("table", "board", ...) applies. The name itself is always stored as written.

/// Lower-case ASCII form of `s`: ASCII characters keep their (lowercased) selves, letters of other scripts are transliterated where there is a standard
/// way, everything else becomes a space (a separator for the slug code that follows).
pub fn ascii_fold(s: &str) -> String {
    // the plain reading first (nd-render plain.rs): a name under combining marks must not become a row of dashes
    let s = nd_render::plain::title(s);
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii() {
            out.push(ch.to_ascii_lowercase());
            continue;
        }
        if nd_render::plain::is_diacritic(ch) {
            continue;
        }
        for lc in ch.to_lowercase() {
            match translit(lc) {
                Some(t) => out.push_str(t),
                None => out.push(' '),
            }
        }
    }
    out
}

fn translit(c: char) -> Option<&'static str> {
    Some(match c {
        // Russian / Ukrainian / Belarusian / Bulgarian / Serbian Cyrillic
        'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d", 'е' => "e", 'ё' => "yo", 'ж' => "zh", 'з' => "z", 'и' => "i", 'й' => "y",
        'к' => "k", 'л' => "l", 'м' => "m", 'н' => "n", 'о' => "o", 'п' => "p", 'р' => "r", 'с' => "s", 'т' => "t", 'у' => "u", 'ф' => "f",
        'х' => "kh", 'ц' => "ts", 'ч' => "ch", 'ш' => "sh", 'щ' => "shch", 'ъ' => "", 'ы' => "y", 'ь' => "", 'э' => "e", 'ю' => "yu", 'я' => "ya",
        'є' => "ye", 'і' => "i", 'ї' => "yi", 'ґ' => "g", 'ў' => "u", 'ј' => "j", 'љ' => "lj", 'њ' => "nj", 'ћ' => "c", 'ђ' => "dj", 'џ' => "dz",
        // Greek
        'α' | 'ά' => "a", 'β' => "b", 'γ' => "g", 'δ' => "d", 'ε' | 'έ' => "e", 'ζ' => "z", 'η' | 'ή' => "i", 'θ' => "th", 'ι' | 'ί' | 'ϊ' => "i",
        'κ' => "k", 'λ' => "l", 'μ' => "m", 'ν' => "n", 'ξ' => "x", 'ο' | 'ό' => "o", 'π' => "p", 'ρ' => "r", 'σ' | 'ς' => "s", 'τ' => "t",
        'υ' | 'ύ' => "y", 'φ' => "f", 'χ' => "ch", 'ψ' => "ps", 'ω' | 'ώ' => "o",
        // Latin with marks
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a", 'æ' => "ae", 'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => "c", 'ď' | 'đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e", 'ğ' | 'ĝ' => "g", 'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => "i", 'ł' | 'ľ' | 'ĺ' => "l",
        'ñ' | 'ń' | 'ň' => "n", 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o", 'œ' => "oe", 'ŕ' | 'ř' => "r", 'ś' | 'š' | 'ş' | 'ŝ' => "s", 'ß' => "ss",
        'ť' | 'ţ' => "t", 'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => "u", 'ý' | 'ÿ' => "y", 'ź' | 'ż' | 'ž' => "z", 'þ' => "th", 'ð' => "d",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_become_ascii_or_separators() {
        assert_eq!(ascii_fold("Орло Контрабандист"), "orlo kontrabandist");
        assert_eq!(ascii_fold("Щука и Ёж"), "shchuka i yozh");
        assert_eq!(ascii_fold("Crème Brûlée Straße"), "creme brulee strasse");
        assert_eq!(ascii_fold("Σπάρτη"), "sparti");
        // no ASCII form: separators only, the caller falls back
        assert_eq!(ascii_fold("港口走私者").trim(), "");
        assert_eq!(ascii_fold("المهرب").trim(), "");
        assert_eq!(ascii_fold("Mixed 世界 Name"), "mixed    name");
    }
}

// ── SQLite: lower(), upper() and LIKE that know every script ─────────────────────────────────────────────────────────

/// One character lower-cased (the first of its lower-case form; a character with none stays).
fn lc(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// SQL `LIKE` with Unicode case-insensitivity: `%` any run, `_` any one character, `esc` (when given) makes the next pattern character literal.
/// Text that is not plain ASCII is also compared in its match form (nd-render plain.rs `skeleton`), so "moerte" finds a name under marks.
pub fn like_match(pattern: &str, text: &str, esc: Option<char>) -> bool {
    like_raw(pattern, text, esc) || ((!text.is_ascii() || !pattern.is_ascii()) && like_raw(&nd_render::plain::skeleton(pattern), &nd_render::plain::skeleton(text), esc))
}

fn like_raw(pattern: &str, text: &str, esc: Option<char>) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum P { Any, One, Lit(char) }
    let mut pat: Vec<P> = Vec::new();
    let mut it = pattern.chars();
    while let Some(c) = it.next() {
        if Some(c) == esc {
            if let Some(n) = it.next() {
                pat.push(P::Lit(lc(n)));
            }
            continue;
        }
        pat.push(match c { '%' => P::Any, '_' => P::One, other => P::Lit(lc(other)) });
    }
    let txt: Vec<char> = text.chars().map(lc).collect();
    // iterative match with one backtrack point per `%`
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while t < txt.len() {
        match pat.get(p) {
            Some(P::Any) => { star = Some(p); mark = t; p += 1; }
            Some(P::One) => { p += 1; t += 1; }
            Some(P::Lit(c)) if *c == txt[t] => { p += 1; t += 1; }
            _ => match star {
                Some(sp) => { p = sp + 1; mark += 1; t = mark; }
                None => return false,
            },
        }
    }
    while pat.get(p) == Some(&P::Any) {
        p += 1;
    }
    p == pat.len()
}

fn text_of(v: rusqlite::types::ValueRef<'_>) -> Option<String> {
    use rusqlite::types::ValueRef::*;
    match v {
        Null => None,
        Integer(i) => Some(i.to_string()),
        Real(f) => Some(f.to_string()),
        Text(t) | Blob(t) => Some(String::from_utf8_lossy(t).into_owned()),
    }
}

/// Make this connection's `lower()`, `upper()` and `LIKE` work for Russian, Greek, accented Latin ... (SQLite's own only fold ASCII, so a search for "орло"
/// never found "Орло"). Application-defined functions of the same name take precedence over the built-in ones.
pub fn install_unicode_sql(db: &rusqlite::Connection) {
    use rusqlite::functions::FunctionFlags;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    let _ = db.create_scalar_function("lower", 1, flags, |ctx| Ok(text_of(ctx.get_raw(0)).map(|s| s.to_lowercase())));
    // a name in its plain reading, for ORDER BY: only a styled name sorts differently from how it is written
    let _ = db.create_scalar_function("nd_sort", 1, flags, |ctx| Ok(text_of(ctx.get_raw(0)).map(|s| nd_render::plain::plain(&s).into_owned())));
    // whether a text reads differently plainly (the search's extra pass looks only at those)
    let _ = db.create_scalar_function("nd_styled", 1, flags, |ctx| Ok(text_of(ctx.get_raw(0)).is_some_and(|s| nd_render::plain::is_styled(&s))));
    let _ = db.create_scalar_function("upper", 1, flags, |ctx| Ok(text_of(ctx.get_raw(0)).map(|s| s.to_uppercase())));
    let _ = db.create_scalar_function("like", 2, flags, |ctx| {
        Ok(match (text_of(ctx.get_raw(0)), text_of(ctx.get_raw(1))) {
            (Some(p), Some(t)) => Some(like_match(&p, &t, None)),
            _ => None,
        })
    });
    let _ = db.create_scalar_function("like", 3, flags, |ctx| {
        Ok(match (text_of(ctx.get_raw(0)), text_of(ctx.get_raw(1)), text_of(ctx.get_raw(2))) {
            (Some(p), Some(t), Some(e)) => Some(like_match(&p, &t, e.chars().next())),
            _ => None,
        })
    });
}

#[cfg(test)]
mod sql_tests {
    use super::*;

    #[test]
    fn like_folds_every_script() {
        assert!(like_match("%орло%", "Орло Контрабандист", None));
        assert!(like_match("ГОРОД", "город", None));
        assert!(like_match("%Σπάρτη%", "η σπάρτη", None));
        assert!(like_match("港口%", "港口走私者", None));
        assert!(like_match("a_c", "ABC", None));
        assert!(!like_match("a_c", "ac", None));
        assert!(like_match("100\\%", "100%", Some('\\')));
        assert!(!like_match("100\\%", "1000", Some('\\')));
        assert!(like_match("%", "", None));
        assert!(!like_match("x%", "", None));
    }

    #[test]
    fn sqlite_uses_them() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        install_unicode_sql(&db);
        let r: (String, bool, bool, Option<bool>) = db
            .query_row("SELECT lower('ОРЛО Ünï'), 'Орло' LIKE '%орл%', lower('Орло') LIKE lower('ОРЛ%'), NULL LIKE 'a'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap();
        assert_eq!(r.0, "орло ünï");
        assert!(r.1 && r.2);
        assert_eq!(r.3, None);
    }
}
