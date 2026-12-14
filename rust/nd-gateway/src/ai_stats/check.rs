//! Consistency checks on a drafted stat block (plan D9). These FLAG, they never block: the GM sees "Armor 6
//! is above this world's cap of 4" and decides. Nothing here is a judgement about the fiction.

use super::context::Ctx;
use super::format::{Built, Target};
use rusqlite::{params, Connection};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Flag {
    pub field: String,
    /// `warn` is worth a look before applying; `info` is context.
    pub level: &'static str,
    pub code: &'static str,
    pub message: String,
}

fn flag(field: &str, level: &'static str, code: &'static str, message: String) -> Flag {
    Flag { field: field.to_string(), level, code, message }
}

/// One numeric value of the world, per key, for the range check.
#[derive(Debug, Default, Clone)]
pub struct WorldStats {
    pub by_key: std::collections::HashMap<String, Vec<f64>>,
}

/// Up to 50 same-kind entities' numbers, from their field templates or their written sections. Dice count as
/// their mean, so "2d6+1" is comparable with a plain number.
pub fn world_stats(db: &Connection, wid: i64, kind: &str) -> WorldStats {
    let mut out = WorldStats::default();
    let mut st = match db.prepare("SELECT COALESCE(body,''), COALESCE(custom_fields_json,'{}'), COALESCE(template_id,0) FROM entities WHERE world_id=?1 AND kind=?2 LIMIT 50") {
        Ok(s) => s,
        Err(_) => return out,
    };
    let rows = st
        .query_map(params![wid, kind], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))
        .map(|it| it.flatten().collect::<Vec<_>>())
        .unwrap_or_default();
    for (body, cf, tpl) in rows {
        for (k, v) in crate::entity_fields::template_fields(db, tpl).iter().zip(serde_json::from_str::<Value>(&cf).ok().and_then(|j| j.as_object().cloned()).unwrap_or_default().values()) {
            if let Some(n) = number_of(&v.to_string()) {
                out.by_key.entry(k.id.clone()).or_default().push(n);
            }
        }
        for (key, value) in lines_of(&body) {
            if let Some(n) = number_of(&value) {
                out.by_key.entry(key).or_default().push(n);
            }
        }
    }
    out
}

/// `* **Key**: value` lines of a written section, whatever its heading.
fn lines_of(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("* **") {
            if let Some((k, v)) = rest.split_once("**:") {
                out.push((k.trim().to_lowercase(), v.trim().to_string()));
            }
        }
    }
    out
}

fn number_of(s: &str) -> Option<f64> {
    let t = s.trim().trim_end_matches(['.', '!', ' ']);
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<f64>() {
        return Some(n);
    }
    // dice: their mean is the comparable number ("2d6+1" → 8.0)
    if let Ok(terms) = crate::world_workbench::script::parse_dice(t) {
        let mean = crate::world_workbench::script::distribution(&terms).2;
        if mean > 0.0 {
            return Some(mean);
        }
    }
    None
}

/// A cap the rules state outright: "Stat Cap: 10", "Armor cap 4", "maximum health is 30".
#[derive(Debug, Clone, PartialEq)]
pub struct Cap {
    pub key: String,
    pub max: f64,
}

pub fn caps_from_rules(md: &str) -> Vec<Cap> {
    let mut out: Vec<Cap> = Vec::new();
    for line in md.lines() {
        let low = line.to_lowercase().replace(['*', ':', '|'], " ");
        let words: Vec<&str> = low.split_whitespace().collect();
        let num = |i: usize| words.get(i).and_then(|w| w.trim_end_matches('.').parse::<f64>().ok());
        // "<name> cap 10", "stat cap: 10", "the armor cap is 4"
        for i in 1..words.len() {
            if words[i] == "cap" {
                let key = if words[i - 1] == "the" || words[i - 1] == "a" || words[i - 1] == "its" { if i >= 2 { words[i - 2] } else { "stat" } } else { words[i - 1] };
                let n = num(i + 1).or_else(|| num(i + 2));
                if let Some(n) = n {
                    out.push(Cap { key: key.to_string(), max: n });
                }
            }
            // "maximum health is 30"
            if words[i - 1] == "maximum" {
                if let Some(n) = num(i + 1).or_else(|| num(i + 2)) {
                    out.push(Cap { key: words[i].to_string(), max: n });
                }
            }
        }
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out.dedup();
    out
}

/// Check one built draft. `draft` is the model's own JSON (its lines, cites and invented marks).
pub fn check(built: &Built, draft: &Value, target: &Target, ctx: &Ctx, world: &WorldStats, caps: &[Cap]) -> Vec<Flag> {
    let mut out: Vec<Flag> = Vec::new();
    let known: Vec<String> = ctx.rules.iter().chain(ctx.examples.iter()).chain(ctx.data.iter()).chain(ctx.media.iter()).map(|p| p.id.clone()).collect();
    for line in draft.get("lines").and_then(Value::as_array).into_iter().flatten() {
        let key = line.get("key").and_then(Value::as_str).unwrap_or("").to_string();
        let value = line.get("value").and_then(Value::as_str).unwrap_or("").to_string();
        let cite = line.get("cite").and_then(Value::as_str).unwrap_or("");
        let invented = line.get("invented").and_then(Value::as_bool).unwrap_or(false);
        let why = line.get("why").and_then(Value::as_str).unwrap_or("");
        if value.trim().is_empty() {
            out.push(flag(&key, "warn", "empty_value", "no value was given".into()));
            continue;
        }
        if !cite.is_empty() && !known.iter().any(|k| k == cite) {
            out.push(flag(&key, "warn", "unknown_cite", format!("“{cite}” is not one of the passages it was given")));
        }
        if cite.is_empty() && !invented {
            out.push(flag(&key, "info", "missing_cite", "no passage is named for this value".into()));
        }
        if invented && why.trim().is_empty() {
            out.push(flag(&key, "warn", "invented_without_reason", "marked as invented without saying what it was based on".into()));
        }
        let looks_dice = value.matches('d').count() == 1 && value.chars().any(|c| c.is_ascii_digit());
        if looks_dice && crate::world_workbench::script::parse_dice(&value).is_err() {
            out.push(flag(&key, "warn", "bad_dice", format!("“{value}” is not a dice notation the app can roll")));
        }
        if let Some(n) = number_of(&value) {
            let k = key.to_lowercase();
            if let Some(c) = caps.iter().find(|c| c.key == k || (c.key == "stat" && is_nd_stat(&k))) {
                if n > c.max {
                    out.push(flag(&key, "warn", "over_rule_cap", format!("{n} is above the rules' cap of {}", c.max)));
                }
            }
            if let Some(vals) = world.by_key.get(&k) {
                if vals.len() >= 3 {
                    let lo = vals.iter().cloned().fold(f64::INFINITY, f64::min);
                    let hi = vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                    if n < lo * 0.5 || n > hi * 1.5 {
                        out.push(flag(&key, "info", "outside_world_range", format!("{n} is outside what {lo:.0}-{hi:.0} look like in this world ({})", vals_in_words(vals))));
                    }
                }
            }
        }
    }
    // the template's own types, since a section key is free but a field is not
    if let super::format::Mode::Fields { fields, .. } = &target.mode {
        for f in fields {
            let Some(v) = built.custom_fields.get(&f.id) else { continue };
            let text = v.as_str().unwrap_or("");
            if built.warnings.iter().any(|w| w.starts_with(&f.label)) {
                let code = if f.ftype == "select" { "not_an_option" } else if f.ftype == "number" { "not_a_number" } else { "unknown_field" };
                out.push(flag(&f.id, "warn", code, built.warnings.iter().find(|w| w.starts_with(&f.label)).cloned().unwrap_or_default()));
            } else if text.is_empty() && !text_required(draft, f) {
                out.push(flag(&f.id, "info", "empty_value", format!("{} was left empty", f.label)));
            }
        }
    }
    for w in &built.warnings {
        if out.iter().any(|f| f.message == *w) {
            continue;
        }
        out.push(flag("", "warn", "unknown_field", w.clone()));
    }
    out
}

fn text_required(draft: &Value, f: &crate::entity_fields::Field) -> bool {
    draft.get("fields").and_then(Value::as_object).map(|o| o.contains_key(&f.id)).unwrap_or(false)
}

fn vals_in_words(vals: &[f64]) -> String {
    let n = vals.len();
    format!("{n} examples of this kind")
}

/// The eight N&D attributes, which the rules' generic "Stat Cap" line covers.
fn is_nd_stat(key: &str) -> bool {
    matches!(key, "str" | "dex" | "bod" | "per" | "wil" | "int" | "cha" | "itu" | "strength" | "dexterity" | "body" | "perception" | "will" | "intellect" | "charisma" | "intuition")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_stats::format::{Mode, Target};
    use serde_json::{Map, json};

    fn target() -> Target {
        Target { mode: Mode::Section, heading: "Stats", section_names: &["Stats", "Stat block", "Statistics"] }
    }

    fn ctx_with(ids: &[&str]) -> Ctx {
        let mut c = Ctx::default();
        c.rules = ids.iter().map(|id| crate::ai_stats::context::Passage { id: id.to_string(), kind: "rule", title: "r".into(), text: "t".into(), url: String::new() }).collect();
        c
    }

    fn built(lines: &[(&str, &str)]) -> Built {
        Built { body: String::new(), custom_fields: Map::new(), template_id: None, section_md: lines.iter().map(|(k, v)| format!("* **{k}**: {v}")).collect::<Vec<_>>().join("\n"), warnings: vec![] }
    }

    #[test]
    fn a_cite_that_was_never_given_is_flagged() {
        let draft = json!({"lines": [{"key": "Health", "value": "18", "cite": "R9"}]});
        let f = check(&built(&[("Health", "18")]), &draft, &target(), &ctx_with(&["R1", "R2"]), &WorldStats::default(), &[]);
        assert!(f.iter().any(|x| x.code == "unknown_cite" && x.field == "Health"), "{f:?}");
    }

    #[test]
    fn an_invented_value_without_a_reason_is_flagged_and_a_plain_one_is_not() {
        let draft = json!({"lines": [{"key": "Speed", "value": "6 m", "invented": true}, {"key": "Health", "value": "18", "cite": "R1"}]});
        let f = check(&built(&[("Speed", "6 m"), ("Health", "18")]), &draft, &target(), &ctx_with(&["R1"]), &WorldStats::default(), &[]);
        assert!(f.iter().any(|x| x.code == "invented_without_reason" && x.field == "Speed"), "{f:?}");
        assert!(!f.iter().any(|x| x.field == "Health"), "{f:?}");
    }

    #[test]
    fn a_value_with_no_cite_and_no_invented_mark_says_so() {
        let draft = json!({"lines": [{"key": "Armor", "value": "3"}]});
        let f = check(&built(&[("Armor", "3")]), &draft, &target(), &ctx_with(&[]), &WorldStats::default(), &[]);
        assert!(f.iter().any(|x| x.code == "missing_cite"), "{f:?}");
    }

    #[test]
    fn dice_that_the_app_cannot_roll_are_flagged() {
        let draft = json!({"lines": [{"key": "Attack", "value": "2d6+3", "cite": "R1"}, {"key": "Bite", "value": "2d6x", "cite": "R1"}]});
        let f = check(&built(&[]), &draft, &target(), &ctx_with(&["R1"]), &WorldStats::default(), &[]);
        assert!(f.iter().any(|x| x.code == "bad_dice" && x.field == "Bite"), "{f:?}");
        assert!(!f.iter().any(|x| x.field == "Attack"), "{f:?}");
    }

    #[test]
    fn outside_this_worlds_range_needs_three_examples() {
        let mut w = WorldStats::default();
        w.by_key.insert("health".into(), vec![10.0, 12.0, 14.0]);
        let draft = json!({"lines": [{"key": "Health", "value": "90", "cite": "R1"}]});
        let f = check(&built(&[]), &draft, &target(), &ctx_with(&["R1"]), &w, &[]);
        assert!(f.iter().any(|x| x.code == "outside_world_range"), "{f:?}");
        let mut two = WorldStats::default();
        two.by_key.insert("health".into(), vec![10.0, 12.0]);
        let f2 = check(&built(&[]), &draft, &target(), &ctx_with(&["R1"]), &two, &[]);
        assert!(!f2.iter().any(|x| x.code == "outside_world_range"), "two examples are not a range: {f2:?}");
    }

    #[test]
    fn a_cap_written_in_the_rules_is_found_and_applied() {
        let caps = caps_from_rules("**Stat Cap:** 10\nThe armor cap is 4 for ordinary gear.\n");
        assert!(caps.iter().any(|c| c.key == "armor" && c.max == 4.0), "{caps:?}");
        let draft = json!({"lines": [{"key": "Dex", "value": "12", "cite": "R1"}, {"key": "Armor", "value": "6", "cite": "R1"}]});
        let f = check(&built(&[]), &draft, &target(), &ctx_with(&["R1"]), &WorldStats::default(), &caps);
        assert!(f.iter().any(|x| x.code == "over_rule_cap" && x.field == "Armor"), "{f:?}");
        assert!(f.iter().any(|x| x.code == "over_rule_cap" && x.field == "Dex"), "the N&D stats take the generic stat cap: {f:?}");
    }

    #[test]
    fn an_empty_value_is_flagged() {
        let draft = json!({"lines": [{"key": "Speed", "value": "  ", "cite": "R1"}]});
        let f = check(&built(&[]), &draft, &target(), &ctx_with(&["R1"]), &WorldStats::default(), &[]);
        assert!(f.iter().any(|x| x.code == "empty_value"), "{f:?}");
    }
}
