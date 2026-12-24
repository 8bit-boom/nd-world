//! The text to give a chat AI so that it writes a theme file (TH-16). The word lists come from the constants the parser uses, so they cannot go stale; the same
//! text is in `docs/WORLD_THEMES.md` (a test compares them) and behind the button on the theme page.

use super::limits::{BUILTIN_DIVIDERS, BUILTIN_EMBLEMS, BUILTIN_FRAMES, PATTERNS};
use super::{ambience, areas, palette, schema, title};

/// The full example inside the prompt. It imports without a note (a test reads it).
pub const EXAMPLE: &str = r##"{
  "v": 2,
  "name": "Ash and Gold",
  "palette": {"seed": "#d9a441", "base": "dark", "feel": "warm"},
  "font_heading": "'Cormorant Garamond', Georgia, serif",
  "shape": "soft double soft",
  "hero": {
    "title": "engraved",
    "divider": "vine",
    "emblem": {
      "place": "around_title",
      "size": 380,
      "size_phone": 270,
      "layers": [{"builtin": "thorn_ring", "tint": "#d9a441", "animate": {"name": "rotate", "seconds": 120}}]
    }
  },
  "backgrounds": {"page": "stone"},
  "ambience": "embers",
  "ornaments": {"frame": "gilded", "divider": "diamond"},
  "moods": {"last_stand": {"label": "Last Stand", "accent": "#ff5a3c", "bg": "#170806", "ambience": "ash"}}
}"##;

/// The prompt: rules, every word list, one example.
pub fn chat_prompt() -> String {
    let join = |list: &[&str]| list.join(", ");
    let patterns: Vec<&str> = PATTERNS.iter().map(|p| p.0).collect();
    let kinds: Vec<&str> = ambience::KINDS.iter().map(|k| k.name).collect();
    format!(
        "You write a theme file for a tabletop world in nd-world. Answer with ONE JSON object in a code block marked nd-theme, and nothing else.\n\
         Rules: use only the keys and words below; colours are #rrggbb; numbers inside the ranges; no CSS, no code, no web addresses. Leave out anything you do not need.\n\
         \n\
         KEYS\n\
         v: 2. name: up to 120 characters.\n\
         palette: {{\"seed\": colour, \"base\": {bases}, \"feel\": {feels}}} makes every colour. Or give colours yourself: {colours}.\n\
         font, font_heading, font_display: a CSS font list naming one of: {fonts}.\n\
         shape: one set ({sets}), or up to three words, one of each: corners {corners}; lines {lines}; depth {depths}.\n\
         hero.title: {titles}. hero.divider: {dividers}.\n\
         hero.emblem: place (above, around_title, behind, left, right), size 48-640, size_phone 48-360, glow {{color, size 1-2, strength 0-1}}, layers (1-4). A layer: builtin, tint (colour), opacity 0-1, scale 0.1-1.5, animate {{name, seconds}} (name: {anims}).\n\
         builtin emblems: {emblems}.\n\
         backgrounds: {{\"hero\": pattern, \"page\": pattern}} with a pattern from: {patterns}.\n\
         ambience: {ambience}.\n\
         ornaments: frame ({frames}), divider (a divider name), heading and bullet (emblem names).\n\
         brand: {{\"logo\": emblem name, \"text\": \"world\" or up to 24 characters}}.\n\
         moods: up to 6 looks switched on during play, each only what differs: {{\"name_of_mood\": {{\"label\": \"...\", \"accent\": colour, \"bg\": colour, \"ambience\": word}}}}.\n\
         modes: \"auto\" gives people who chose the other of Light and Dark a matching side.\n\
         \n\
         EXAMPLE\n\
         ```nd-theme\n{EXAMPLE}\n```\n\
         \n\
         Now ask me about my world if you need to, then write the theme.",
        bases = join(&palette::BASES),
        feels = join(&palette::FEELS),
        colours = join(&schema::TOP_KEYS[..11]),
        fonts = super::fonts::manifest().families.iter().map(|f| f.family.as_str()).collect::<Vec<_>>().join(", "),
        sets = join(&areas::SETS),
        corners = join(&areas::CORNERS),
        lines = join(&areas::LINES),
        depths = join(&areas::DEPTHS),
        titles = join(&title::STYLES),
        dividers = join(&BUILTIN_DIVIDERS),
        anims = schema::ANIM_WORDS.replace(" or ", ", "),
        emblems = join(&BUILTIN_EMBLEMS),
        patterns = join(&patterns),
        ambience = join(&kinds),
        frames = join(&BUILTIN_FRAMES),
    )
}
