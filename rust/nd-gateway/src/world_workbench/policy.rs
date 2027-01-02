//! What an agent run may claim and may invent, as fixed rules: every source has a stated class, and a run has a stated intent.
//!
//! * **Source class** ([`Origin`]): the world's own records are facts of the world; a project's documents are reference; text the AI wrote earlier and
//!   web pages are not facts of the world. The class goes by the source's kind, never by what its words look like.
//! * **Intent** ([`Intent`]): a run that reports on the world is held to its sources whatever the creativity setting; a run that makes new material may
//!   invent as far as that setting allows, and what it invents is never cited as evidence. Grounding rules therefore do not suppress fiction.

use serde_json::{json, Value};

use super::tune;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// entries, notes, quests, facts, sessions, rules: what the world says
    World,
    /// documents and texts the GM added to a project
    Reference,
    /// files and reports the AI wrote
    Generated,
    Web,
}

impl Origin {
    pub(crate) fn name(self) -> &'static str {
        match self { Origin::World => "world", Origin::Reference => "reference", Origin::Generated => "generated", Origin::Web => "web" }
    }
}

/// The class of a source by its kind. A kind this list does not know is reference material, never a fact of the world.
pub(crate) fn origin(kind: &str) -> Origin {
    match kind {
        "entity" | "note" | "quest" | "fact" | "session" | "rule" | "rules" | "world" | "media" => Origin::World,
        "made_file" | "artifact" => Origin::Generated,
        "web" => Origin::Web,
        _ => Origin::Reference,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Intent {
    Facts,
    Creation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Policy {
    pub intent: Intent,
    pub creativity: &'static str,
}

impl Policy {
    /// `chosen` is the request's own intent (`facts` / `create`); without one the goal decides: asking for something to be made is creation.
    pub(crate) fn of(chosen: Option<&str>, creativity: Option<&str>, goal: &str) -> Policy {
        let intent = match chosen {
            Some("facts") => Intent::Facts,
            Some("create") => Intent::Creation,
            _ if super::agent::asks_for_drafts(goal) || super::create_ctx::is_creation_request(goal) => Intent::Creation,
            _ => Intent::Facts,
        };
        Policy { intent, creativity: tune::creativity_of(creativity) }
    }

    /// The rules block of the run's system text
    pub(crate) fn block(&self) -> String {
        const CLASSES: &str = "Sources have classes. The world's own records (entries, notes, quests, facts, sessions, rules) are facts of the world. A project's documents are reference material, not settled canon. Reports and files the AI wrote earlier, and web pages, are not facts of this world: say where they come from.";
        match self.intent {
            Intent::Facts => format!("\n\nGROUNDING: {CLASSES} This goal is about the world as it is: state as fact only what a source says, and cite its label. What no source says is not recorded: say so, do not fill it in."),
            Intent::Creation => format!("{}\n\nGROUNDING: {CLASSES} Keep the world's existing facts and cite them. What you invent is new material, not evidence: never cite a label for it.", tune::creativity_text(self.creativity, tune::Aside::Secrets)),
        }
    }

    /// The temperature for a creating run, from the one in force; a run about facts is left as it is
    pub(crate) fn temperature(&self, effective: f64) -> Option<f64> {
        match self.intent { Intent::Creation => tune::nudged_temperature(self.creativity, effective), Intent::Facts => None }
    }

    pub(crate) fn to_value(self) -> Value {
        json!({"intent": match self.intent { Intent::Facts => "facts", Intent::Creation => "create" }, "creativity": self.creativity})
    }

    pub(crate) fn from_value(v: &Value) -> Option<Policy> {
        let intent = match v.get("intent").and_then(Value::as_str)? { "facts" => Intent::Facts, "create" => Intent::Creation, _ => return None };
        Some(Policy { intent, creativity: tune::creativity_of(v.get("creativity").and_then(Value::as_str)) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_go_by_kind_and_unknown_kinds_are_never_world_facts() {
        for k in ["entity", "quest", "fact", "session", "rule", "note"] {
            assert_eq!(origin(k), Origin::World, "{k}");
        }
        assert_eq!((origin("web"), origin("made_file"), origin("artifact")), (Origin::Web, Origin::Generated, Origin::Generated));
        for k in ["document", "project_file", "text", "", "something_new"] {
            assert_eq!(origin(k), Origin::Reference, "{k}");
        }
    }

    #[test]
    fn a_goal_decides_the_intent_unless_the_request_says() {
        let p = |chosen, goal| Policy::of(chosen, Some("wild"), goal).intent;
        assert_eq!(p(None, "Which factions want the relic?"), Intent::Facts);
        assert_eq!(p(None, "Create a smuggler for the docks"), Intent::Creation);
        assert_eq!(p(None, "Придумай кузнеца"), Intent::Creation);
        assert_eq!(p(Some("facts"), "Create a smuggler"), Intent::Facts);
        assert_eq!(p(Some("create"), "Which factions want the relic?"), Intent::Creation);
        assert_eq!(p(Some("nonsense"), "Which factions want the relic?"), Intent::Facts);
    }

    #[test]
    fn creativity_never_loosens_facts_and_grounding_never_forbids_fiction() {
        let facts = Policy { intent: Intent::Facts, creativity: "wild" };
        assert!(facts.block().contains("only what a source says") && !facts.block().contains("go wild"));
        assert_eq!(facts.temperature(0.7), None);
        let wild = Policy { intent: Intent::Creation, creativity: "wild" };
        assert!(wild.block().contains("go wild") && !wild.block().contains("only what a source says"));
        assert!(wild.temperature(0.7).unwrap() > 0.7);
        let lore = Policy { intent: Intent::Creation, creativity: "lore" };
        assert!(lore.block().contains("Invent nothing") && lore.temperature(0.7).unwrap() < 0.7);
        assert_eq!(Policy::from_value(&wild.to_value()), Some(wild));
        assert_eq!(Policy::from_value(&json!({})), None);
    }
}
