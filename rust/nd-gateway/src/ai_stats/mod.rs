//! AI-made game statistics for an entity (docs/AI_STATS_AND_QUESTIONS_PLAN.md, D5 and D6).
//! `mod.rs` holds the routes and the run table, `format.rs` decides where stats live on an entity and
//! writes them, `context.rs` assembles what the model reads, `check.rs` flags what looks wrong,
//! `prompt.rs` holds the texts, `run.rs` runs one entity, `bulk.rs` runs many.

pub mod check;
pub mod context;
pub mod format;
