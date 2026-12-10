//! Passage ranking for the Workbench: whole-word tokens (stemmed like chat retrieval) and BM25 over the candidate pieces of one question.
//! Pure functions, no database.
use std::collections::HashMap;

/// The words of `text`, lower-cased, as `(unit, is_unspaced_script)`. Chinese / Japanese / Korean runs (no spaces between words) become
/// overlapping character pairs (one lone character stays as it is); everything else stays a whole word.
pub(super) fn units(text: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-') {
        let w = w.trim_matches(|c: char| c == '\'' || c == '-');
        if w.is_empty() {
            continue;
        }
        let chars: Vec<char> = w.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let cjk = super::is_unspaced(chars[i]);
            let mut j = i;
            while j < chars.len() && super::is_unspaced(chars[j]) == cjk {
                j += 1;
            }
            let run = &chars[i..j];
            if cjk {
                if run.len() == 1 {
                    out.push((run[0].to_string(), true));
                } else {
                    for pair in run.windows(2) {
                        out.push((pair.iter().collect(), true));
                    }
                }
            } else {
                out.push((run.iter().collect(), false));
            }
            i = j;
        }
    }
    out
}

/// The whole-word tokens of a text: lower-case, a trailing plural "s" removed (`retrieval::stem`). Unspaced-script text gives its
/// character pairs and its single characters, so a one-character question word still finds it.
pub(super) fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (u, cjk) in units(text) {
        if cjk {
            if u.chars().count() == 2 {
                for c in u.chars() {
                    out.push(c.to_string());
                }
            }
            out.push(u);
        } else {
            out.push(crate::retrieval::stem(&u));
        }
    }
    out
}

pub(super) struct Bm25 {
    k1: f64,
    b: f64,
    df: HashMap<String, usize>,
    n: usize,
    avg_len: f64,
}

impl Bm25 {
    /// Document frequencies over every candidate piece of this question.
    pub(super) fn new(pieces: &[&[String]]) -> Self {
        let mut df: HashMap<String, usize> = HashMap::new();
        let mut total = 0usize;
        for p in pieces {
            total += p.len();
            let mut seen: Vec<&String> = p.iter().collect();
            seen.sort();
            seen.dedup();
            for t in seen {
                *df.entry(t.clone()).or_insert(0) += 1;
            }
        }
        let n = pieces.len();
        Bm25 { k1: 1.2, b: 0.75, df, n, avg_len: if n == 0 { 1.0 } else { (total as f64 / n as f64).max(1.0) } }
    }

    pub(super) fn score(&self, piece: &[String], terms: &[String]) -> f64 {
        let len = piece.len() as f64;
        let mut s = 0.0;
        for t in terms {
            let tf = piece.iter().filter(|w| *w == t).count() as f64;
            if tf == 0.0 {
                continue;
            }
            let df = *self.df.get(t).unwrap_or(&0) as f64;
            let idf = (1.0 + (self.n as f64 - df + 0.5) / (df + 0.5)).ln();
            s += idf * tf * (self.k1 + 1.0) / (tf + self.k1 * (1.0 - self.b + self.b * len / self.avg_len));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Vec<String> {
        tokens(s)
    }

    #[test]
    fn a_term_is_a_whole_word_not_a_substring() {
        assert!(!t("The pirate crew operates at night").contains(&"rat".to_string()));
        assert!(t("Giant rat swarms").contains(&"rat".to_string()));
    }

    #[test]
    fn plural_and_singular_meet() {
        assert!(t("Two guards at the gate").contains(&crate::retrieval::stem("guards")));
        assert_eq!(crate::retrieval::stem("guards"), t("guard")[0]);
    }

    #[test]
    fn a_rare_term_outweighs_a_common_one() {
        let pieces: Vec<Vec<String>> = (0..10)
            .map(|i| {
                let mut p = t("the city has a gate and a wall");
                if i == 0 {
                    p.extend(t("zephyr"));
                }
                p
            })
            .collect();
        let refs: Vec<&[String]> = pieces.iter().map(|p| p.as_slice()).collect();
        let bm = Bm25::new(&refs);
        let rare = bm.score(&pieces[0], &["zephyr".to_string()]);
        let common = bm.score(&pieces[1], &["city".to_string()]);
        assert!(rare > common * 2.0, "{rare} vs {common}");
        let none = bm.score(&pieces[1], &["zephyr".to_string()]);
        assert_eq!(none, 0.0);
    }

    #[test]
    fn unspaced_scripts_keep_pairs_and_single_characters() {
        let toks = t("光る石");
        assert!(toks.contains(&"光る".to_string()) && toks.contains(&"る石".to_string()) && toks.contains(&"石".to_string()));
    }
}
