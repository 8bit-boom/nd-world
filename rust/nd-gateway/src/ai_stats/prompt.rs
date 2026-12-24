//! The words a stats run sends (plan D8). `STATS_SYSTEM` is used as written: it is the whole instruction, and
//! the user message carries the material in the order a small model attends to it — the last blocks are the
//! ones it follows most closely.

use super::context::Ctx;
use super::context::Opts;
use serde_json::{json, Value};

pub const STATS_SYSTEM: &str = "You write game statistics for a tabletop role-playing game master, in THIS WORLD'S OWN FORMAT AND NUMBERS.\nUse the RULES and the EXAMPLES below as the source of every number. Copy their scale, names and style: if the examples give Health 10-30, stay in that range for a similar creature; if the rules give a formula, apply it and show it. For every value say where it came from: \"cite\" is the label of the passage ([R2], [X1], [G3], [M1], [E]).\nIf no passage supports a value, you may still give one, but set \"invented\": true and say in \"why\", in one sentence, what you based it on. Never leave a required field empty: estimate and label it. Write numbers as plain numbers and dice as 2d6+1. Use exactly the keys listed in TARGET. Keep GM secrets from the entity out of values a player could read; put them in \"assumptions\" if they matter. If a choice only the GM can make is missing (the tier, the role, the party size) and the OPTIONS do not give it, return \"ask\" with at most 4 questions (2-4 options each) instead of guessing, unless ASKING is off. Reply with the JSON object only.";

/// The system text of the last try: the same instruction, but the answer is a plain list of `key: value` lines.
pub const STATS_SYSTEM_LINES: &str = "You write game statistics for a tabletop role-playing game master, in THIS WORLD'S OWN FORMAT AND NUMBERS.\nUse the RULES and the EXAMPLES below as the source of every number. Copy their scale, names and style. For every value say where it came from by ending the line with the label of the passage in square brackets, like [R2], [X1], [G3], [M1] or [E]. If no passage supports a value you may still give one, but end that line with [invented: one sentence on what you based it on]. Never leave a required field empty: estimate and label it. Write numbers as plain numbers and dice as 2d6+1. Use exactly the keys listed in TARGET. Do not ask questions: decide, and list what you assumed. Reply with the plain list described at the end, nothing else: no JSON, no code fence.";

/// The format block of the last try, with the template's own field ids when there are any.
pub fn lines_format(fields: &[(String, String)]) -> String {
    let mut out = String::from("\n\nANSWER FORMAT (plain text, not JSON, no code fence). One line per value, `key: value`, then the citation in square brackets:\nlabel: a short name for this build\n");
    if fields.is_empty() {
        out.push_str("Health: 24 [R1]\nArmor: 3 [X1]\nSpeed: 6 m [invented: based on similar creatures]\n");
    } else {
        for (id, label) in fields.iter().take(40) {
            out.push_str(&format!("{id}: <value> [R1]    (that is {label})\n"));
        }
        out.push_str("Then any further line you want to add as `Name: value [cite]`.\n");
    }
    out.push_str("Then, if there is more to say (tactics, abilities, loot), a `## Tactics` heading (or any other title) followed by Markdown text, and last a `## Assumptions` heading with one `- ` line per assumption.");
    out
}

/// The draft's shape (D6). A field template gets its own ids as properties, so a small model cannot invent one.
pub fn schema(target: &super::format::Target, ask: Option<&Value>) -> Value {
    let fields = match &target.mode {
        super::format::Mode::Fields { fields, .. } => {
            let mut props = serde_json::Map::new();
            for f in fields {
                props.insert(f.id.clone(), if f.ftype == "list" { json!({"type":"array","items":{"type":"object"}}) } else { json!({"type":["string","number","null"]}) });
            }
            json!({"type":"object","properties":props})
        }
        _ => json!({"type":"object","additionalProperties":true}),
    };
    let line = json!({"type":"object","properties":{"key":{"type":"string"},"value":{"type":"string"},"cite":{"type":"string"},"invented":{"type":"boolean"},"why":{"type":"string"}},"required":["key","value"]});
    // the part that carries the numbers is required, so `{"label":"x"}` is not an answer
    let numbers = if matches!(target.mode, super::format::Mode::Fields { .. }) { "fields" } else { "lines" };
    let draft = json!({
        "type": "object",
        "properties": {
            "label": {"type": "string"},
            "fields": fields,
            "lines": {"type":"array","minItems": 1,"items": line.clone()},
            "sections": {"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"markdown":{"type":"string"}},"required":["title","markdown"]}},
            "provenance": {"type":"array","items":{"type":"object","properties":{"field":{"type":"string"},"cite":{"type":"string"},"invented":{"type":"boolean"},"why":{"type":"string"}}}},
            "assumptions": {"type":"array","items":{"type":"string"}}
        },
        "required": ["label", numbers]
    });
    match ask {
        // asking is an answer of its own: a run that may ask gets either the draft or the questions, so it need not invent numbers to ask
        Some(ask) => json!({"anyOf": [draft, {"type":"object","properties":{"label":{"type":"string"},"ask": ask.clone()},"required":["ask"]}]}),
        None => draft,
    }
}

/// One request's user message: TARGET first, then what it may copy from, then the entity itself, then the
/// GM's choices last. Build k > 1 is told what the earlier builds did, so it goes a different way.
pub fn user_message(ctx: &Ctx, opts: &Opts, _target: &super::format::Target, k: usize, n: usize, earlier: &[Value], allow_ask: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!("TARGET — write the statistics of “{}” ({}) in exactly this shape:\n{}\n", ctx.entity_name, kind_of(ctx), ctx.target_text));
    if !ctx.rules.is_empty() {
        out.push_str("\nRULES of this world (cite them as [R#]):\n");
        for p in &ctx.rules {
            out.push_str(&p.render());
            out.push_str("\n\n");
        }
    }
    if !ctx.examples.is_empty() {
        out.push_str("EXAMPLES of the same kind in this world (cite as [X#]):\n");
        for p in &ctx.examples {
            out.push_str(&p.render());
            out.push_str("\n\n");
        }
    }
    if !ctx.data.is_empty() {
        out.push_str("BUNDLED GAME DATA (cite as [G#]):\n");
        for p in &ctx.data {
            out.push_str(&p.render());
            out.push_str("\n\n");
        }
    }
    if !ctx.media.is_empty() {
        out.push_str("WHAT ITS PICTURES AND RECORDINGS SHOW (cite as [M#]):\n");
        for p in &ctx.media {
            out.push_str(&p.render());
            out.push_str("\n\n");
        }
    }
    if !ctx.media_note.is_empty() {
        out.push_str(&format!("({})\n\n", ctx.media_note));
    }
    out.push_str("ENTITY (cite it as [E]):\n");
    out.push_str(&ctx.entity_block);
    out.push_str("\n\nOPTIONS from the GM:\n");
    let o = |label: &str, v: String| -> Option<String> { if v.trim().is_empty() { None } else { Some(format!("{label}: {v}")) } };
    let mut lines: Vec<String> = Vec::new();
    lines.extend(o("Tier", opts.tier.clone()));
    lines.extend(o("Power", opts.power.clone()));
    lines.extend(o("Role in the encounter", opts.role.clone()));
    if opts.party_size > 0 {
        lines.push(format!("Party size: {}", opts.party_size));
    }
    lines.extend(o("Extra instruction", opts.instruction.clone()));
    if lines.is_empty() {
        lines.push("(nothing chosen — use what the world already says)".into());
    }
    out.push_str(&lines.join("\n"));
    if n > 1 {
        if k > 1 {
            let seen = earlier.iter().map(|d| format!("“{}”: {}", d.get("label").and_then(Value::as_str).unwrap_or("take"), d.get("summary").and_then(Value::as_str).unwrap_or(""))).collect::<Vec<_>>().join("; ");
            let hint = opts.hints.get(k - 1).map(|h| format!(" Make this one clearly {h}")).unwrap_or_default();
            out.push_str(&format!("\n\nThis is build {k} of {n}. Write a build that goes a clearly different way from the earlier ones ({seen}).{hint}"));
        } else {
            out.push_str(&format!("\n\nThis is build 1 of {n}."));
        }
    }
    if !allow_ask {
        out.push_str("\n\nASKING IS OFF for this run: decide everything yourself and say what you assumed in \"assumptions\".");
    }
    out
}

fn kind_of(ctx: &Ctx) -> String {
    ctx.entity_kind.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_stats::format::{Mode, Target};
    use crate::schema_check::assert_schema_compiles;

    fn target(mode: Mode) -> Target {
        Target { mode, heading: "Stats", section_names: &["Stats"] }
    }

    #[test]
    fn the_schema_compiles_and_requires_the_numbers() {
        let ask: Value = serde_json::from_str(crate::world_workbench::ask::ASK_SCHEMA).unwrap();
        assert_schema_compiles(&ask);
        let section = schema(&target(Mode::Section), None);
        assert_schema_compiles(&section);
        assert!(section["properties"].get("ask").is_none(), "{section}");
        assert_eq!(section["required"], json!(["label", "lines"]));
        assert_eq!(section["properties"]["lines"]["minItems"], 1);
        let fields: Vec<crate::entity_fields::Field> = crate::entity_fields::parse_fields(r#"[{"id":"hp","label":"Health","type":"number"},{"id":"kit","label":"Kit","type":"list"}]"#);
        let by_field = schema(&target(Mode::Fields { template_id: 1, fields }), None);
        assert_schema_compiles(&by_field);
        assert_eq!(by_field["required"], json!(["label", "fields"]));
        let asking = schema(&target(Mode::Section), Some(&ask));
        assert_schema_compiles(&asking);
        assert_eq!(asking["anyOf"][1]["required"], json!(["ask"]));
    }

    #[test]
    #[should_panic]
    fn a_null_subschema_is_caught() {
        assert_schema_compiles(&json!({"type":"object","properties":{"ask": null}}));
    }

}
