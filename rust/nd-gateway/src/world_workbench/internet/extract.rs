//! A web page as plain text: scripts, styles and the frame around the article are dropped, paragraphs stay apart. Only text leaves this file: no HTML is
//! ever stored or shown.

/// Elements whose whole content is left out
const DROPPED: [&str; 12] = ["title", "script", "style", "noscript", "svg", "template", "iframe", "nav", "header", "footer", "aside", "form"];
const BLOCKS: [&str; 22] = ["p", "div", "br", "li", "ul", "ol", "tr", "table", "h1", "h2", "h3", "h4", "h5", "h6", "section", "article", "main", "blockquote", "pre", "dt", "dd", "hr"];

/// The text, the title and whether anything was there
pub(super) fn page(bytes: &[u8], content_type: &str) -> (String, String) {
    let raw = decode(bytes, content_type);
    let head = raw.trim_start();
    let is_html = content_type.contains("html") || head.get(..9).is_some_and(|h| h.eq_ignore_ascii_case("<!doctype")) || head.starts_with("<html");
    if !is_html {
        return (String::new(), tidy(&raw));
    }
    // the same length and the same places as `raw`: only ASCII letters change case
    let lower = raw.to_ascii_lowercase();
    let title = between(&lower, "title").map(|(a, b)| tidy(&unescape(&raw[a..b])).replace('\n', " ")).unwrap_or_default();
    let body = [between(&lower, "main"), between(&lower, "article")].into_iter().flatten().map(|(a, b)| strip(&raw[a..b], &lower[a..b])).find(|t| t.len() > 500);
    (title, body.unwrap_or_else(|| strip(&raw, &lower)))
}

/// The page's own character set (the header, else its meta), else UTF-8
fn decode(bytes: &[u8], content_type: &str) -> String {
    let named = |s: &str| s.split_once("charset=").map(|(_, v)| v.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).collect::<String>());
    let label = named(content_type).or_else(|| named(&String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_ascii_lowercase()));
    let encoding = label.and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes())).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0.into_owned()
}

/// Where the inside of the first `<tag …>` … `</tag>` is
fn between(lower: &str, tag: &str) -> Option<(usize, usize)> {
    let open = format!("<{tag}");
    let mut from = 0;
    loop {
        let at = from + lower[from..].find(&open)?;
        let after = lower.as_bytes().get(at + open.len()).copied();
        if matches!(after, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
            let start = at + lower[at..].find('>')? + 1;
            let end = lower[start..].rfind(&format!("</{tag}")).map_or(lower.len(), |e| start + e);
            return Some((start, end));
        }
        from = at + open.len();
    }
}

fn tag_name(rest: &str) -> (bool, &str) {
    let (closing, r) = match rest.strip_prefix("</") {
        Some(r) => (true, r),
        None => (false, rest.strip_prefix('<').unwrap_or(rest)),
    };
    let end = r.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(r.len());
    (closing, &r[..end])
}

fn strip(raw: &str, lower: &str) -> String {
    let mut out = String::with_capacity(raw.len() / 3);
    let mut i = 0;
    while i < raw.len() {
        if raw.as_bytes()[i] != b'<' {
            let next = raw[i..].find('<').map_or(raw.len(), |n| i + n);
            // line breaks in the source are only spaces
            out.extend(raw[i..next].chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }));
            i = next;
            continue;
        }
        let rest = &lower[i..];
        if rest.starts_with("<!--") {
            match rest.find("-->") {
                Some(e) => i += e + 3,
                None => break,
            }
            continue;
        }
        let (closing, name) = tag_name(rest);
        let Some(end) = rest.find('>') else { break };
        if !closing && DROPPED.contains(&name) && !rest[..end].ends_with('/') {
            // to the matching close, counting the same element inside itself
            let (open, close) = (format!("<{name}"), format!("</{name}"));
            let (mut depth, mut at) = (1usize, i + end + 1);
            while depth > 0 {
                let Some(c) = lower[at..].find(&close) else { at = lower.len(); break };
                // script and style hold text, not elements
                if name != "script" && name != "style" {
                    depth += lower[at..at + c].matches(&open).count();
                }
                depth -= 1;
                at += c + close.len();
            }
            i = at + lower[at..].find('>').map_or(0, |g| g + 1);
            out.push('\n');
            continue;
        }
        out.push(if BLOCKS.contains(&name) { '\n' } else if name == "td" || name == "th" || name == "img" { ' ' } else { '\u{0}' });
        i += end + 1;
    }
    out.retain(|c| c != '\u{0}');
    tidy(&unescape(&out))
}

pub(super) fn unescape(s: &str) -> String {
    html_escape::decode_html_entities(s).replace('\u{a0}', " ")
}

/// One space between words, one line per paragraph, no control or direction marks
pub(super) fn tidy(s: &str) -> String {
    let odd = |c: char| (c.is_control() && c != '\n' && c != '\t') || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let mut out = String::with_capacity(s.len());
    for line in s.split('\n') {
        let words: Vec<&str> = line.split(|c: char| c.is_whitespace()).filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.extend(words.join(" ").chars().filter(|c| !odd(*c)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_becomes_its_article() {
        let html = "<!DOCTYPE html><html><head><title>The Vault &amp; more</title><style>p{}</style></head><body><nav><nav>Menu</nav>Home About</nav><script>var x='</p><nav>';</script><h1>Heading</h1><!-- hidden --><p>First&nbsp;line.</p>\n<p>Second\nline.</p><footer>Copyright</footer></body></html>";
        let (title, text) = page(html.as_bytes(), "text/html; charset=utf-8");
        assert_eq!(title, "The Vault & more");
        assert_eq!(text, "Heading\nFirst line.\nSecond line.");
    }

    #[test]
    fn main_wins_when_it_has_the_text_and_old_charsets_are_read() {
        let long = "word ".repeat(200);
        let html = format!("<div>Sidebar junk</div><main><p>{long}</p></main><div>More junk</div>");
        let (_, text) = page(format!("<html>{html}</html>").as_bytes(), "text/html");
        assert!(!text.contains("junk") && text.contains("word word"), "{text}");
        let cp1251 = [0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2];
        assert_eq!(page(&cp1251, "text/plain; charset=windows-1251").1, "Привет");
        // letters whose lower case has another length must not move the places
        let (_, t) = page("<html><body><p>İstanbul</p><script>x</script><p>ok</p></body></html>".as_bytes(), "text/html");
        assert_eq!(t, "İstanbul\nok");
    }
}
