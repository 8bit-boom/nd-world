//! The words a stats run sends (plan D8). `STATS_SYSTEM` is used as written: it is the whole instruction, and
//! the user message carries the material in the order a small model attends to it — the last blocks are the
//! ones it follows most closely.

use super::context::Ctx;
use super::context::Opts;
use serde_json::{json, Value};

pub const STATS_SYSTEM: &str = "You write game statistics for a tabletop role-playing game master, in THIS WORLD'S OWN FORMAT AND NUMBERS.\nUse the RULES and the EXAMPLES below as the source of every number. Copy their scale, names and style: if the examples give Health 10-30, stay in that range for a similar creature; if the rules give a formula, apply it and show it. For every value say where it came from: \"cite\" is the label of the passage ([R2], [X1], [G3], [M1], [E]).\nIf no passage supports a value, you may still give one, but set \"invented\": true and say in \"why\", in one sentence, what you based it on. Never leave a required field empty: estimate and label it. Write numbers as plain numbers and dice as 2d6+1. Use exactly the keys listed in TARGET. Keep GM secrets from the entity out of values a player could read; put them in \"assumptions\" if they matter. If a choice only the GM can make is missing (the tier, the role, the party size) and the OPTIONS do not give it, return \"ask\" with at most 4 questions (2-4 options each) instead of guessing, unless ASKING is off. Reply with the JSON object only.";

/// What to send when the model answered with something that is not the JSON object.
pub const REPAIR: &str = "Reply with only the JSON object for the schema. No prose, no code fence.";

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
    json!({
        "type": "object",
        "properties": {
            "label": {"type": "string"},
            "fields": fields,
            "lines": {"type":"array","items": line.clone()},
            "sections": {"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"markdown":{"type":"string"}},"required":["title","markdown"]}},
            "provenance": {"type":"array","items":{"type":"object","properties":{"field":{"type":"string"},"cite":{"type":"string"},"invented":{"type":"boolean"},"why":{"type":"string"}}}},
            "assumptions": {"type":"array","items":{"type":"string"}},
            "ask": ask.unwrap_or(&Value::Null).clone()
        },
        "required": ["label"]
    })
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
