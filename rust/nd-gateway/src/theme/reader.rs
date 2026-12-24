//! Reading the file or the pasted text (TH-18 b): one JSON object, possibly inside a code fence or with a sentence before and after, with `//` comments or
//! trailing commas. Nothing is guessed: a cut-off object and a text with two objects are refused. (The AI-stats reader closes cut-off objects, which is
//! wrong for a file a GM applies to a world, so this is its own strict reader.)

use serde_json::{Map, Value};

const NOT_ONE: &str = "A theme file must be one JSON object, like {\"name\": \"My theme\", \"accent\": \"#c8a24a\"}.";

/// The object and what had to be tidied, or the reason to refuse.
pub fn read(text: &str) -> Result<(Map<String, Value>, Vec<String>), String> {
    let first_error = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(o)) => return Ok((o, vec![])),
        Ok(_) => return Err(NOT_ONE.into()),
        Err(e) => e,
    };
    let (stripped, reasoned) = crate::ai::strip_leaked_reasoning(text);
    let text = if reasoned { stripped.as_str() } else { text };
    let spans = objects(text.as_bytes());
    let invalid = |e: &serde_json::Error| format!("That file is not valid JSON (line {}, column {}): {}", e.line(), e.column(), e);
    match spans.as_slice() {
        [] => Err(invalid(&first_error)),
        [(_, None)] => Err("The text is cut off: the JSON object never closes. Ask for the whole answer again, nothing was applied.".into()),
        [(start, Some(end))] => {
            let (start, end) = (*start, *end);
            // everything outside the object, and what is removed inside it, becomes spaces: line and column stay those of the text
            let mut buffer: Vec<u8> = text.bytes().enumerate().map(|(i, b)| if (start..end).contains(&i) || b == b'\n' { b } else { b' ' }).collect();
            let (comments, commas) = tidy(&mut buffer[start..end]);
            let value = serde_json::from_slice::<Value>(&buffer).map_err(|e| invalid(&e))?;
            let Value::Object(o) = value else { return Err(NOT_ONE.into()) };
            let mut said = vec![];
            if !text[..start].trim().is_empty() || !text[end..].trim().is_empty() || reasoned {
                said.push("the text around the JSON object was ignored".to_string());
            }
            if comments > 0 {
                said.push(format!("{comments} comment(s) were removed"));
            }
            if commas > 0 {
                said.push(format!("{commas} comma(s) before a closing bracket were removed"));
            }
            Ok((o, said))
        }
        _ => Err("That text holds more than one JSON object. Paste only the theme's.".into()),
    }
}

/// The end of a string that starts at `i` (after its closing quote), or the end of the text.
fn after_string(b: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    b.len()
}

/// The end of a comment that starts at `i`, if one does.
fn comment_end(b: &[u8], i: usize) -> Option<usize> {
    match b.get(i..i + 2)? {
        b"//" => Some(b[i..].iter().position(|c| *c == b'\n').map_or(b.len(), |p| i + p)),
        b"/*" => Some(b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |p| i + p + 4)),
        _ => None,
    }
}

/// For each position, where the next thing that is neither blank nor a comment starts. Worked out from the right in one pass, so that a text full of
/// comments costs no more than any other.
fn next_tokens(b: &[u8]) -> Vec<usize> {
    let n = b.len();
    let mut next = vec![n; n + 1];
    // the first line end at or after `i`, and the end of the first `*/` at or after `i + 2`
    let (mut newline, mut close) = (n, n);
    for i in (0..n).rev() {
        if b[i] == b'\n' {
            newline = i;
        }
        if b.get(i + 2..i + 4) == Some(b"*/") {
            close = i + 4;
        }
        next[i] = if b[i].is_ascii_whitespace() {
            next[i + 1]
        } else if b[i..].starts_with(b"//") {
            next[newline]
        } else if b[i..].starts_with(b"/*") {
            next[close]
        } else {
            i
        };
    }
    next
}

/// Top-level `{...}` spans that begin like a JSON object; `None` for the end of one that never closes.
fn objects(b: &[u8]) -> Vec<(usize, Option<usize>)> {
    let mut out = vec![];
    let next = next_tokens(b);
    let mut i = 0;
    while i < b.len() && out.len() < 2 {
        let begins = b[i] == b'{' && matches!(b.get(next[i + 1]), Some(b'"' | b'}') | None);
        if !begins {
            i += 1;
            continue;
        }
        let (start, mut depth) = (i, 0usize);
        let mut end = None;
        while i < b.len() {
            match b[i] {
                b'"' => {
                    i = after_string(b, i);
                    continue;
                }
                b'/' => {
                    if let Some(e) = comment_end(b, i) {
                        i = e;
                        continue;
                    }
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = Some(i + 1);
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        out.push((start, end));
    }
    out
}

/// Blanks comments and trailing commas; returns how many of each.
fn tidy(b: &mut [u8]) -> (usize, usize) {
    let (mut comments, mut commas) = (0, 0);
    let mut comma: Option<usize> = None;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                comma = None;
                i = after_string(b, i);
                continue;
            }
            b'/' => {
                if let Some(e) = comment_end(b, i) {
                    for c in &mut b[i..e] {
                        if *c != b'\n' {
                            *c = b' ';
                        }
                    }
                    comments += 1;
                    i = e;
                    continue;
                }
                comma = None;
            }
            b',' => comma = Some(i),
            b'}' | b']' => {
                if let Some(c) = comma.take() {
                    b[c] = b' ';
                    commas += 1;
                }
            }
            c if c.is_ascii_whitespace() => {}
            _ => comma = None,
        }
        i += 1;
    }
    (comments, commas)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_object_in_a_fence_or_prose_is_read() {
        let (o, said) = read("Here is your theme:\n```json\n{\n  // warm\n  \"name\": \"A // not a comment {\", /* x */\n  \"bg\": \"#101010\",\n}\n```\nUse {curly} braces.").unwrap();
        assert_eq!(o["name"], "A // not a comment {");
        assert_eq!(o["bg"], "#101010");
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(read("{\"a\": 1}").unwrap().1.is_empty());
    }

    #[test]
    fn a_text_full_of_comment_openings_is_read_in_one_pass() {
        // minutes when each `{` looked for the end of its comment again
        let size = 4 * 1024 * 1024;
        let started = std::time::Instant::now();
        for text in [format!("{}*/x", "{/*".repeat(size / 3)), format!("{}x", "{//\n".repeat(size / 4)), "<think></think>".repeat(size / 15), "{/*".repeat(size / 3)] {
            assert!(read(&text).is_err());
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
        assert_eq!(read("{ /* a */ // b\n /* c */ \"name\": \"x\"}").unwrap().0["name"], "x");
        assert!(read("{/*/ \"a\": 1}").is_err());
    }

    #[test]
    fn cut_off_two_objects_and_non_objects_are_refused() {
        for cut in ["```json\n{\"name\": \"x\", \"hero\": {\"min_height\": 3}", "{\"name\": \"x", "{\"a\": [1, 2", "{"] {
            assert!(read(cut).unwrap_err().contains("cut off"), "{cut}");
        }
        assert!(read("{\"a\":1}\n{\"b\":2}").unwrap_err().contains("more than one"));
        assert!(read("[1, 2]").unwrap_err().contains("JSON object"));
        assert!(read("no json here").unwrap_err().contains("not valid JSON"));
        let e = read("{\n\"a\": 1,\n\"b\": nope\n}").unwrap_err();
        assert!(e.contains("line 3"), "{e}");
    }
}
