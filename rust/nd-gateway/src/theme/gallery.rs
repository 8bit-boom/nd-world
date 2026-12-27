//! The ready-made looks (TH-13): theme files under `assets/themes/`, shipped with the app and made only of our own drawings. They are ordinary theme files: a
//! look is previewed by taking it in as this person's draft, or downloaded and imported elsewhere. Only the names below are served, so a request can never
//! reach another file.

use crate::Config;
use serde_json::{json, Value};

/// (file name without `.json`, one sentence about the look).
pub const LOOKS: [(&str, &str); 10] = [
    ("ash-and-steel", "A rift over a city the jungle took: rooftop paths, current in the roots, frames of battered armour plate."),
    ("chronicles-of-the-worm", "An eyeless worm of empty sockets and many mouths, turning in the dark, with a mood for when it wakes."),
    ("neon-and-dragons", "Two neon dragons chasing through rain, scales behind them."),
    ("game-of-gods", "A turning wheel of pantheons, with a mood for each realm."),
    ("hunt-in-the-moonlight", "A moon that goes through its phases and ten colours, or holds one as a mood."),
    ("illuminated-parchment", "Ink and vellum with scroll frames, and candlelight for people who use Dark."),
    ("neon-rain", "Rain over a grid, terminal boxes and circuit frames."),
    ("gaslight", "Brass, a ticking gear and deco frames."),
    ("the-quiet-deep", "Fog, waves and slow breathing light."),
    ("clear-table", "High contrast, large headings, nothing moves."),
];

/// The bytes of one look; `None` for a name that is not in [`LOOKS`].
pub fn bytes(cfg: &Config, id: &str) -> Option<Vec<u8>> {
    LOOKS.iter().find(|(n, _)| *n == id)?;
    std::fs::read(cfg.themes_dir().join(format!("{id}.json"))).ok()
}

/// What the theme page and the editor show: `{id, name, about, thumb}` of every look that is installed.
pub fn list(cfg: &Config) -> Vec<Value> {
    LOOKS
        .iter()
        .filter_map(|(id, about)| {
            let theme: Value = serde_json::from_slice(&bytes(cfg, id)?).ok()?;
            Some(json!({"id": id, "name": theme.get("name").and_then(Value::as_str).unwrap_or(id), "about": about, "thumb": format!("/static/theme/gallery/{id}.webp")}))
        })
        .collect()
}
