//! A theme's drawings (TH-18 a): what a model draws with, rewritten into what the allow-list takes. Simple `<style>` rules become attributes, `<use>` and
//! `<symbol>` are expanded in place, SVG and CSS animation is removed (the layer's `animate` does that), filters are held to limits. The result then goes
//! through the theme profile of `props::sanitize_svg_theme`, which checks every value again, so nothing here has to be trusted. A drawing that uses none
//! of this reaches the allow-list byte for byte as it was.

use std::collections::HashMap;
#[cfg(test)]
use std::collections::HashSet;

use super::limits::*;
use crate::props::{check_value, clean_style, filter_value_ok, is_presentation, FILTER_PRIMITIVES};

const XLINK: &str = "http://www.w3.org/1999/xlink";
const SMIL: [&str; 5] = ["animate", "animateTransform", "animateMotion", "animateColor", "set"];
/// Elements that define something others point at with `url(#id)`.
const DEFINITIONS: [&str; 6] = ["linearGradient", "radialGradient", "clipPath", "mask", "pattern", "filter"];
const MOTION: &str = "moving parts of a drawing are not used; to move a whole layer use `animate` on the layer";

#[derive(Clone)]
struct El {
    tag: String,
    attrs: Vec<(String, String)>,
    text: Option<String>,
    children: Vec<El>,
}

impl El {
    fn new(tag: &str) -> El {
        El { tag: tag.into(), attrs: vec![], text: None, children: vec![] }
    }
    fn get(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    fn set(&mut self, name: &str, value: &str) {
        match self.attrs.iter_mut().find(|(n, _)| n == name) {
            Some(a) => a.1 = value.to_string(),
            None => self.attrs.push((name.into(), value.into())),
        }
    }
    fn remove(&mut self, name: &str) -> Option<String> {
        let i = self.attrs.iter().position(|(n, _)| n == name)?;
        Some(self.attrs.remove(i).1)
    }
}

/// The cleaned drawing and what was changed in it.
pub fn clean(raw: &str) -> Result<(String, Vec<String>), String> {
    if !needs_rewriting(raw) {
        return Ok((crate::props::sanitize_svg_theme(raw)?, vec![]));
    }
    let (rewritten, said) = rewrite(raw)?;
    Ok((crate::props::sanitize_svg_theme(&rewritten)?, said))
}

/// False also for anything this module does not have to look at (a DOCTYPE, not XML): the allow-list refuses that itself.
fn needs_rewriting(raw: &str) -> bool {
    let low = raw.to_ascii_lowercase();
    if low.contains("<!doctype") || low.contains("<!entity") {
        return false;
    }
    let Ok(doc) = roxmltree::Document::parse(raw) else { return false };
    let needed = doc.descendants().filter(|n| n.is_element()).any(|n| {
        let tag = n.tag_name().name();
        matches!(tag, "style" | "use" | "symbol" | "filter") || SMIL.contains(&tag)
            || n.attributes().any(|a| a.name() == "filter" || (a.name() == "style" && clean_style(a.value()).is_err()))
    });
    needed
}

fn read(node: roxmltree::Node, count: &mut usize) -> Result<El, String> {
    *count += 1;
    if *count > THEME_SVG_MAX_NODES {
        return Err(format!("more than {THEME_SVG_MAX_NODES} elements"));
    }
    let mut el = El::new(node.tag_name().name());
    for a in node.attributes() {
        match a.namespace() {
            Some(ns) if ns != XLINK => continue, // editor metadata
            _ => {}
        }
        el.set(a.name(), a.value());
    }
    if el.tag == "style" {
        el.text = Some(node.children().filter_map(|c| c.text()).collect());
    } else if matches!(el.tag.as_str(), "text" | "tspan" | "title" | "desc") {
        el.text = node.first_child().filter(|c| c.is_text()).and_then(|c| c.text()).map(str::to_string);
    }
    for c in node.children().filter(|c| c.is_element()) {
        el.children.push(read(c, count)?);
    }
    Ok(el)
}

/// Bytes the rewritten drawing may grow to while it is built: twice the file limit, since a symbol is held beside its copies until the end. The exact
/// limit is applied to the finished text (`assets::clean_svg`).
const BUILD_MAX_BYTES: usize = 2 * THEME_SVG_MAX_BYTES;

/// Adds to the bytes built so far, failing as soon as there are too many.
fn grow(bytes: &mut usize, more: usize) -> Result<(), String> {
    *bytes = bytes.saturating_add(more);
    if *bytes > BUILD_MAX_BYTES {
        return Err(format!("The SVG grows past {} KiB once its styles and <use> are written out", THEME_SVG_MAX_BYTES / 1024));
    }
    Ok(())
}

/// About what an element takes when written, without its children.
fn written(el: &El) -> usize {
    2 * el.tag.len() + 5 + el.attrs.iter().map(|(k, v)| k.len() + v.len() + 4).sum::<usize>() + el.text.as_ref().map_or(0, String::len)
}

fn rewrite(raw: &str) -> Result<(String, Vec<String>), String> {
    let doc = roxmltree::Document::parse(raw).map_err(|_| "That SVG is not valid".to_string())?;
    let mut root = read(doc.root_element(), &mut 0)?;
    if root.tag != "svg" {
        return Err("That is not an SVG drawing".into());
    }
    let mut said = Said::default();
    let mut css = String::new();
    take_styles(&mut root, &mut css);
    let rules = parse_css(&css, &mut said)?;
    style(&mut root, &rules, &mut 0, &mut said)?;
    drop_animation(&mut root, &mut said);
    let mut ids = HashMap::new();
    index(&root, &mut ids);
    let mut count = (1usize, 0usize);
    let had_symbol = ids.values().any(|e| e.tag == "symbol");
    root.children = expand_children(&root.children, &ids, 0, &mut vec![], &mut count, false, &mut said)?;
    // a gradient or clip path defined inside a symbol stays, the symbol itself goes
    let mut kept = vec![];
    remove_symbols(&mut root, &mut kept);
    if had_symbol && !kept.is_empty() {
        let mut defs = El::new("defs");
        defs.children = kept;
        root.children.insert(0, defs);
    }
    limit_filters(&mut root, &mut 0, &mut said)?;
    let mut out = String::new();
    write(&root, true, &mut out);
    Ok((out, said.0))
}

/// What was changed, each thing said once.
#[derive(Default)]
struct Said(Vec<String>);

impl Said {
    fn add(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.0.contains(&text) && self.0.len() < 12 {
            self.0.push(text);
        }
    }
}

fn take_styles(el: &mut El, css: &mut String) {
    for c in &mut el.children {
        if c.tag == "style" {
            css.push_str(c.text.as_deref().unwrap_or(""));
            css.push('\n');
        } else {
            take_styles(c, css);
        }
    }
    el.children.retain(|c| c.tag != "style");
}

enum Selector {
    Tag(String),
    Class(String),
    Id(String),
}

impl Selector {
    fn parse(s: &str) -> Option<Selector> {
        let name = |n: &str, dot: bool| !n.is_empty() && !n.starts_with(|c: char| c.is_ascii_digit()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || (dot && b == b'.'));
        if let Some(c) = s.strip_prefix('.') {
            name(c, false).then(|| Selector::Class(c.into()))
        } else if let Some(i) = s.strip_prefix('#') {
            name(i, true).then(|| Selector::Id(i.into()))
        } else {
            name(s, false).then(|| Selector::Tag(s.into()))
        }
    }
    fn matches(&self, el: &El) -> bool {
        match self {
            Selector::Tag(t) => el.tag == *t,
            Selector::Class(c) => el.get("class").is_some_and(|v| v.split_whitespace().any(|x| x == c)),
            Selector::Id(i) => el.get("id") == Some(i),
        }
    }
    fn weight(&self) -> u8 {
        match self {
            Selector::Tag(_) => 1,
            Selector::Class(_) => 2,
            Selector::Id(_) => 3,
        }
    }
}

struct Rule {
    selector: Selector,
    declarations: std::rc::Rc<Vec<(String, String)>>,
}

/// The declarations of a rule or a `style` attribute that are kept, checked. A value that could fetch or compute refuses the drawing.
fn declarations(body: &str, said: &mut Said) -> Result<Vec<(String, String)>, String> {
    let mut out = vec![];
    for d in body.split(';') {
        if d.trim().is_empty() {
            continue;
        }
        let Some((name, value)) = d.split_once(':') else {
            said.add("a line of the drawing's style could not be read, it was left out");
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().trim_end_matches("!important").trim();
        check_value("style", value)?;
        if name.starts_with("animation") || name.starts_with("transition") {
            said.add(MOTION);
        } else if name == "filter" && !filter_value_ok(value) {
            said.add("a CSS filter function was left out; only a filter of the drawing can be used");
        } else if is_presentation(&name) {
            out.push((name, value.to_string()));
        } else {
            said.add(format!("the style property `{}` is not used", name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect::<String>()));
        }
    }
    Ok(out)
}

fn parse_css(css: &str, said: &mut Said) -> Result<Vec<Rule>, String> {
    let refused = |what: &str| Err(format!("The SVG's <style> {what}, which is not allowed"));
    let mut text = String::new();
    let mut rest = css;
    while let Some(i) = rest.find("/*") {
        text.push_str(&rest[..i]);
        text.push(' ');
        rest = rest[i + 2..].find("*/").map_or("", |j| &rest[i + 2 + j + 2..]);
    }
    text.push_str(rest);
    if text.contains('\\') {
        return refused("uses escapes");
    }
    let mut rules = vec![];
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        if rest.starts_with('@') {
            if !(rest.starts_with("@keyframes") || rest.starts_with("@-webkit-keyframes")) {
                return refused("has an at-rule");
            }
            let mut depth = 0usize;
            let end = rest.char_indices().find(|(_, c)| {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth = depth.saturating_sub(1);
                        return depth == 0;
                    }
                    _ => {}
                }
                false
            });
            said.add(MOTION);
            rest = end.map_or("", |(i, _)| &rest[i + 1..]).trim_start();
            continue;
        }
        let Some((selectors, after)) = rest.split_once('{') else { return refused("cannot be read") };
        let Some((body, after)) = after.split_once('}') else { return refused("cannot be read") };
        if body.contains('{') {
            return refused("nests rules");
        }
        // one entry per property: a long list of the same one is not walked again for every element
        let body = declarations(body, said)?;
        let body = std::rc::Rc::new(last_wins(body.iter()).into_iter().map(|(n, v)| (n.to_string(), v.to_string())).collect::<Vec<_>>());
        for s in selectors.split(',') {
            let Some(selector) = Selector::parse(s.trim()) else { return refused("has a selector other than a tag, .class or #id") };
            rules.push(Rule { selector, declarations: body.clone() });
        }
        if rules.len() > 500 {
            return refused("has too many rules");
        }
        rest = after.trim_start();
    }
    Ok(rules)
}

/// The last value of each property, in the order first named.
fn last_wins<'a>(declarations: impl Iterator<Item = &'a (String, String)>) -> Vec<(&'a str, &'a str)> {
    let mut at: HashMap<&str, usize> = HashMap::new();
    let mut out: Vec<(&str, &str)> = vec![];
    for (n, v) in declarations {
        match at.get(n.as_str()) {
            Some(i) => out[*i].1 = v,
            None => {
                at.insert(n, out.len());
                out.push((n, v));
            }
        }
    }
    out
}

/// Writes the matching rules, then the element's own `style`, onto it as attributes (CSS wins over a presentation attribute, `style` over a rule).
fn style(el: &mut El, rules: &[Rule], bytes: &mut usize, said: &mut Said) -> Result<(), String> {
    let mut matched: Vec<&Rule> = rules.iter().filter(|r| r.selector.matches(el)).collect();
    matched.sort_by_key(|r| r.selector.weight());
    let own = match el.remove("style") {
        Some(s) => declarations(&s, said)?,
        None => vec![],
    };
    let set = last_wins(matched.iter().flat_map(|r| r.declarations.iter()).chain(own.iter()));
    // counted before anything is copied onto the element
    grow(bytes, written(el) + set.iter().map(|(n, v)| n.len() + v.len() + 4).sum::<usize>())?;
    for (n, v) in set {
        el.set(n, v);
    }
    // an outside reference refuses the drawing; only a harmless CSS function is left out
    if let Some(v) = el.get("filter") {
        check_value("filter", v)?;
    }
    if el.get("filter").is_some_and(|v| !filter_value_ok(v)) {
        el.remove("filter");
        said.add("a CSS filter function was left out; only a filter of the drawing can be used");
    }
    for c in &mut el.children {
        style(c, rules, bytes, said)?;
    }
    Ok(())
}

fn drop_animation(el: &mut El, said: &mut Said) {
    let before = el.children.len();
    el.children.retain(|c| !SMIL.contains(&c.tag.as_str()));
    if el.children.len() < before {
        said.add(MOTION);
    }
    for c in &mut el.children {
        drop_animation(c, said);
    }
}

fn index<'a>(el: &'a El, ids: &mut HashMap<String, &'a El>) {
    if let Some(id) = el.get("id") {
        ids.entry(id.to_string()).or_insert(el);
    }
    for c in &el.children {
        index(c, ids);
    }
}

/// Copies `children`, replacing each `<use>` by what it points at. `copy`: inside such a copy, where ids and definitions are left out (the originals stay).
/// Every element written is counted, so a `<use>` of `<use>`s cannot grow without end.
fn expand_children(children: &[El], ids: &HashMap<String, &El>, depth: usize, stack: &mut Vec<String>, count: &mut (usize, usize), copy: bool, said: &mut Said) -> Result<Vec<El>, String> {
    let mut out = vec![];
    for c in children {
        if copy && DEFINITIONS.contains(&c.tag.as_str()) {
            continue;
        }
        out.push(expand(c, ids, depth, stack, count, copy, said)?);
    }
    Ok(out)
}

fn expand(el: &El, ids: &HashMap<String, &El>, depth: usize, stack: &mut Vec<String>, count: &mut (usize, usize), copy: bool, said: &mut Said) -> Result<El, String> {
    count.0 += 1;
    if count.0 > THEME_SVG_MAX_NODES {
        return Err(format!("more than {THEME_SVG_MAX_NODES} elements once <use> is expanded"));
    }
    grow(&mut count.1, written(el))?;
    if el.tag != "use" {
        let mut own = El { tag: el.tag.clone(), attrs: el.attrs.clone(), text: el.text.clone(), children: vec![] };
        if copy {
            own.remove("id");
        }
        // a symbol's own children are only drawn where it is used
        own.children = expand_children(&el.children, ids, depth, stack, count, copy, said)?;
        return Ok(own);
    }
    let Some(id) = el.get("href").and_then(|h| h.strip_prefix('#')) else { return Err("The SVG refers to something outside itself".into()) };
    let Some(target) = ids.get(id) else { return Err("The SVG has a <use> of something that is not in it".into()) };
    if stack.iter().any(|s| s == id) {
        return Err("The SVG has a <use> that uses itself".into());
    }
    if depth >= THEME_SVG_USE_DEPTH {
        return Err(format!("The SVG nests <use> more than {THEME_SVG_USE_DEPTH} deep"));
    }
    stack.push(id.to_string());
    let mut shape = if matches!(target.tag.as_str(), "symbol" | "svg") {
        let mut nested = El::new(if target.get("viewBox").is_some() { "svg" } else { "g" });
        nested.attrs = target.attrs.iter().filter(|(n, _)| !matches!(n.as_str(), "id" | "x" | "y" | "width" | "height" | "refX" | "refY")).cloned().collect();
        if nested.tag == "svg" {
            for k in ["width", "height"] {
                nested.set(k, el.get(k).or_else(|| target.get(k)).unwrap_or("100%"));
            }
        } else {
            nested.attrs.retain(|(n, _)| n != "preserveAspectRatio");
        }
        grow(&mut count.1, written(&nested))?;
        nested.children = expand_children(&target.children, ids, depth + 1, stack, count, true, said)?;
        count.0 += 1;
        nested
    } else {
        expand(target, ids, depth + 1, stack, count, true, said)?
    };
    stack.pop();
    shape.remove("id");
    let mut g = El::new("g");
    g.attrs = el.attrs.iter().filter(|(n, _)| !matches!(n.as_str(), "href" | "x" | "y" | "width" | "height" | "transform")).cloned().collect();
    let (x, y) = (el.get("x").unwrap_or("0"), el.get("y").unwrap_or("0"));
    let mut transform = el.get("transform").unwrap_or("").trim().to_string();
    if (x, y) != ("0", "0") {
        let number = |v: &str| v.trim().trim_end_matches("px").parse::<f64>().ok().filter(|n| n.is_finite());
        let (Some(x), Some(y)) = (number(x), number(y)) else { return Err("The SVG has a <use> whose position is not a number".into()) };
        transform = format!("{transform} translate({x},{y})").trim().to_string();
    }
    if !transform.is_empty() {
        g.set("transform", &transform);
    }
    g.children.push(shape);
    Ok(g)
}

fn remove_symbols(el: &mut El, kept: &mut Vec<El>) {
    fn definitions(el: &El, kept: &mut Vec<El>) {
        for c in &el.children {
            if DEFINITIONS.contains(&c.tag.as_str()) {
                kept.push(c.clone());
            } else {
                definitions(c, kept);
            }
        }
    }
    for c in &el.children {
        if c.tag == "symbol" {
            definitions(c, kept);
        }
    }
    el.children.retain(|c| c.tag != "symbol");
    for c in &mut el.children {
        remove_symbols(c, kept);
    }
}

/// `values` (numbers separated by spaces or commas) with every number at most `max`.
fn at_most(value: &str, max: f64) -> Option<String> {
    let mut over = false;
    let out: Vec<String> = value
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map(|p| match p.parse::<f64>() {
            Ok(n) if n >= 0.0 && n <= max => p.to_string(),
            Ok(n) if n < 0.0 => "0".to_string(),
            _ => {
                over = true;
                super::schema::fmt_num(max)
            }
        })
        .collect();
    over.then(|| out.join(" "))
}

fn limit_filters(el: &mut El, filters: &mut usize, said: &mut Said) -> Result<(), String> {
    if el.tag == "filter" {
        *filters += 1;
        if *filters > THEME_SVG_MAX_FILTERS {
            return Err(format!("The SVG has more than {THEME_SVG_MAX_FILTERS} filters"));
        }
        if el.children.iter().any(|c| !FILTER_PRIMITIVES.contains(&c.tag.as_str()) && c.tag != "title" && c.tag != "desc") {
            return Err("The SVG has a filter step that is not allowed".into());
        }
        if el.children.len() > THEME_SVG_MAX_PRIMITIVES {
            return Err(format!("The SVG has a filter with more than {THEME_SVG_MAX_PRIMITIVES} steps"));
        }
    }
    for (name, max, what) in [("stdDeviation", THEME_SVG_MAX_BLUR, "a blur"), ("numOctaves", THEME_SVG_MAX_OCTAVES, "the detail of a turbulence")] {
        if let Some(v) = el.get(name).and_then(|v| at_most(v, max)) {
            el.set(name, &v);
            said.add(format!("{what} was larger than {}, the limit was used", super::schema::fmt_num(max)));
        }
    }
    // the same element twice would slip past the count, so each step of a merge counts too
    if el.tag == "feMerge" && el.children.len() > THEME_SVG_MAX_PRIMITIVES {
        return Err(format!("The SVG has a filter with more than {THEME_SVG_MAX_PRIMITIVES} steps"));
    }
    for c in &mut el.children {
        limit_filters(c, filters, said)?;
    }
    Ok(())
}

fn write(el: &El, root: bool, out: &mut String) {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\n', "&#10;").replace('\t', "&#9;").replace('\r', "&#13;");
    out.push('<');
    out.push_str(&el.tag);
    if root {
        out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
    }
    for (k, v) in &el.attrs {
        out.push_str(&format!(" {k}=\"{}\"", esc(v)));
    }
    out.push('>');
    if let Some(t) = &el.text {
        out.push_str(&t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
    }
    for c in &el.children {
        write(c, false, out);
    }
    out.push_str(&format!("</{}>", el.tag));
}

/// The ids a drawing defines (for tests).
#[cfg(test)]
fn ids_of(svg: &str) -> HashSet<String> {
    roxmltree::Document::parse(svg).unwrap().descendants().filter_map(|n| n.attribute("id").map(str::to_string)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(inner: &str) -> String {
        format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'>{inner}</svg>")
    }

    #[test]
    fn a_drawing_that_needs_nothing_is_what_the_strict_list_writes() {
        let plain = wrap("<g fill='#fff'><path d='M0 0L9 9' style='stroke:#000'/></g>");
        let (out, said) = clean(&plain).unwrap();
        assert_eq!(out, crate::props::sanitize_svg_text(&plain).unwrap());
        assert!(said.is_empty());
    }

    #[test]
    fn class_styles_become_attributes_and_the_style_element_goes() {
        let (out, said) = clean(&wrap(
            "<style>/* c */ circle { fill: red } .a, #b { fill: #00f; stroke-width: 2 !important; animation: spin 2s; mix-blend-mode: screen } @keyframes spin { to { transform: rotate(1turn) } }</style>\
             <circle class='x a' r='3' fill='green' style='stroke: #111'/><circle id='b' r='2'/><circle r='1'/>",
        ))
        .unwrap();
        assert!(!out.contains("<style") && !out.contains("keyframes"), "{out}");
        assert!(out.contains("<circle class=\"x a\" r=\"3\" fill=\"#00f\" stroke-width=\"2\" stroke=\"#111\" />"), "{out}");
        assert!(out.contains("<circle id=\"b\" r=\"2\" fill=\"#00f\""), "{out}");
        assert!(out.contains("<circle r=\"1\" fill=\"red\" />"), "{out}");
        assert!(said.iter().any(|s| s.contains("animate")) && said.iter().any(|s| s.contains("mix-blend-mode")), "{said:?}");
    }

    #[test]
    fn use_and_symbol_are_expanded_and_their_gradients_stay() {
        let (out, _) = clean(&wrap(
            "<symbol id='p' viewBox='0 0 10 10'><linearGradient id='g'><stop offset='0' stop-color='#fff'/></linearGradient><rect id='r' width='9' height='9' fill='url(#g)'/></symbol>\
             <use href='#p' x='5' y='6' width='20' height='20'/><path id='t' d='M0 0'/><use xmlns:xlink='http://www.w3.org/1999/xlink' xlink:href='#t' transform='rotate(90)'/>",
        ))
        .unwrap();
        assert!(!out.contains("<use") && !out.contains("<symbol"), "{out}");
        assert!(out.contains("translate(5,6)") && out.contains("width=\"20\"") && out.contains("rotate(90)"), "{out}");
        assert_eq!(out.matches("id=\"g\"").count(), 1, "{out}");
        assert_eq!(out.matches("fill=\"url(#g)\"").count(), 1, "{out}");
        assert_eq!(ids_of(&out), HashSet::from(["g".to_string(), "t".to_string()]));
    }

    #[test]
    fn filters_are_kept_within_limits() {
        let (out, said) = clean(&wrap(
            "<defs><filter id='f'><feGaussianBlur stdDeviation='900 2' result='b'/><feTurbulence numOctaves='99' baseFrequency='0.1'/><feMerge><feMergeNode in='b'/><feMergeNode in='SourceGraphic'/></feMerge></filter></defs><circle r='9' filter='url(#f)'/>",
        ))
        .unwrap();
        assert!(out.contains("stdDeviation=\"40 2\"") && out.contains("numOctaves=\"4\"") && out.contains("filter=\"url(#f)\""), "{out}");
        assert_eq!(said.len(), 2, "{said:?}");
        let many = "<filter id='f'/>".repeat(THEME_SVG_MAX_FILTERS + 1);
        assert!(clean(&wrap(&many)).unwrap_err().contains("filters"));
        let steps = format!("<filter id='f'>{}</filter>", "<feOffset/>".repeat(THEME_SVG_MAX_PRIMITIVES + 1));
        assert!(clean(&wrap(&steps)).unwrap_err().contains("steps"));
        let (out, said) = clean(&wrap("<circle r='9' style='filter: blur(999px); fill: #fff'/>")).unwrap();
        assert!(!out.contains("blur(") && out.contains("fill=\"#fff\"") && said.len() == 1, "{out} {said:?}");
    }

    #[test]
    fn styles_and_use_cannot_grow_a_drawing_past_the_limit_while_it_is_built() {
        let long = "1 ".repeat(20_000);
        // one long value copied onto many elements by a rule, and by <use>
        for d in [format!("<style>path {{ stroke-dasharray: {long} }}</style>{}", "<path d='M0 0'/>".repeat(1500)),
                  format!("<path id='a' stroke-dasharray='{long}' d='M0 0'/>{}", "<use href='#a'/>".repeat(900))] {
            assert!(clean(&wrap(&d)).unwrap_err().contains("grows past"));
        }
        // a property repeated in many rules costs one entry each
        let (out, _) = clean(&wrap(&format!("<style>{}</style>{}", format!("path {{ {} }}", "fill: red;".repeat(400)).repeat(50), "<path d='M0 0'/>".repeat(100)))).unwrap();
        assert_eq!(out.matches("fill=\"red\"").count(), 100);
    }

    #[test]
    fn hostile_drawings_are_refused() {
        let bomb = {
            let mut s = "<g id='l0'><path d='M0 0'/><path d='M0 0'/><path d='M0 0'/><path d='M0 0'/></g>".to_string();
            for i in 1..4 {
                let uses = format!("<use href='#l{}'/>", i - 1).repeat(32);
                s.push_str(&format!("<g id='l{i}'>{uses}</g>"));
            }
            s
        };
        for bad in [
            "<style>@import url(http://x/y.css);</style>".to_string(),
            "<style>@font-face { font-family: a; src: url(x) }</style>".to_string(),
            "<style>.a { fill: url(http://x/y) }</style>".to_string(),
            "<style>.a { fill: \\75rl(http://x/y) }</style>".to_string(),
            "<style>.a { fill: image-set('http://x' 1x) }</style>".to_string(),
            "<style>*{fill:red}</style>".to_string(),
            "<style>g .a { fill: red }</style>".to_string(),
            "<style>.a:hover { fill: red }</style>".to_string(),
            "<style>.a { fill: red</style>".to_string(),
            "<g id='a'><use href='#a'/></g>".to_string(),
            "<g id='a'><use href='#b'/></g><g id='b'><use href='#a'/></g>".to_string(),
            "<use href='#missing'/>".to_string(),
            "<use href='http://x/y.svg#a'/>".to_string(),
            "<use/>".to_string(),
            bomb,
            "<filter id='f'><feImage href='http://x/y.png'/></filter>".to_string(),
            "<filter id='f' href='http://x/y#f'/>".to_string(),
            "<filter id='f'><feFlood flood-color='url(http://x/y)'/></filter>".to_string(),
            "<filter id='f'><script/></filter>".to_string(),
            "<rect filter='url(http://x/y#f)' width='1' height='1'/>".to_string(),
            "<style/><script>alert(1)</script>".to_string(),
            "<style/><foreignObject/>".to_string(),
            "<style/><image href='x.png'/>".to_string(),
            "<style/><path d='M0 0' onload='alert(1)'/>".to_string(),
            "<style/><path d='M0 0' fill='var(--x)'/>".to_string(),
            "<style/><path d='M0 0' href='http://x'/>".to_string(),
        ] {
            assert!(clean(&wrap(&bad)).is_err(), "must be refused: {}", &bad.chars().take(200).collect::<String>());
        }
        assert!(clean("<!DOCTYPE svg [<!ENTITY a 'b'>]><svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1 1'/>").is_err());
        // every vector the strict list refuses in a value is refused by the theme profile too, also when the drawing is rewritten
        for value in ["url(http://x/y", "url('http://x/y", "image-set('http://x' 1x)", "image('a.png')", "src('a')", "element(#a)", "var(--x)", "url(//evil.test/a)", "url(data:image/png;base64,AA)", "URL(HTTP://x)"] {
            let v = value.replace('\'', "&apos;");
            for d in [format!("<path d='M0 0' fill=\"{v}\"/>"), format!("<style/><path d='M0 0' fill=\"{v}\"/>"), format!("<path d='M0 0' style=\"fill:{v}\"/>")] {
                assert!(clean(&wrap(&d)).is_err(), "{d}");
            }
        }
    }

    #[test]
    fn the_prop_profile_still_refuses_style_use_and_filter() {
        for d in ["<style>.a{fill:red}</style>", "<path id='a' d='M0 0'/><use href='#a'/>", "<filter id='f'/>", "<symbol id='s'/>", "<rect filter='url(#f)' width='1' height='1'/>"] {
            assert!(crate::props::sanitize_svg_text(&wrap(d)).is_err(), "{d}");
        }
    }
}
