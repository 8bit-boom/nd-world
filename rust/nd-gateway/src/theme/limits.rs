//! Every number of the theme feature, named once (docs/WORLD_THEMES_PLAN.md 2.4). Nothing else in the code writes these values.

pub const THEME_JSON_MAX_BYTES: usize = 4 * 1024 * 1024;
pub const THEME_ROW_MAX_BYTES: usize = 32 * 1024;
pub const THEME_BUNDLE_MAX_BYTES: usize = 24 * 1024 * 1024;
pub const THEME_BUNDLE_MAX_FILES: usize = 40;
/// What the files of a bundle may add up to once unpacked.
pub const THEME_BUNDLE_UNPACKED_MAX_BYTES: u64 = 48 * 1024 * 1024;
pub const THEME_SVG_MAX_BYTES: usize = 256 * 1024;
pub const THEME_SVG_MAX_NODES: usize = 2_000;
/// Filters in a drawing (TH-18 a): how many, how many steps each, and the largest blur and turbulence detail.
pub const THEME_SVG_MAX_FILTERS: usize = 4;
pub const THEME_SVG_MAX_PRIMITIVES: usize = 8;
pub const THEME_SVG_MAX_BLUR: f64 = 40.0;
pub const THEME_SVG_MAX_OCTAVES: f64 = 4.0;
/// How deep `<use>` may nest when it is expanded.
pub const THEME_SVG_USE_DEPTH: usize = 4;
pub const THEME_IMAGE_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const THEME_IMAGE_MAX_SIDE: u32 = 2560;
/// Pixels a picture may have before it is decoded (a small file can unpack to gigabytes).
pub const THEME_IMAGE_MAX_PIXELS: u64 = 40_000_000;
/// Notes the reading of one theme file keeps (a file full of unknown keys would otherwise make one each).
pub const THEME_NOTES_MAX: usize = 200;
pub const THEME_FONT_MAX_BYTES: usize = 1024 * 1024;
pub const THEME_FONT_UNPACKED_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const THEME_FONTS_MAX: usize = 4;
pub const THEME_ASSETS_MAX: usize = 24;
pub const THEME_WORLD_ASSETS_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const THEME_EMBLEM_LAYERS_MAX: usize = 4;
/// Pictures one layer may step through (`frames`), and the whole round in seconds.
pub const THEME_FRAMES_MAX: usize = 24;
pub const THEME_FRAMES_SECONDS: (f64, f64) = (4.0, 3600.0);
/// The shortest one picture of `frames` is shown, so that they never change more than twice a second.
pub const THEME_FRAME_MIN_SECONDS: f64 = 0.5;
pub const THEME_BG_LAYERS_MAX: usize = 4;
pub const THEME_HISTORY_KEEP: usize = 10;
pub const THEME_CSS_MAX_BYTES: usize = 128 * 1024;
pub const THEME_CACHE_ENTRIES: usize = 32;

pub const NAME_MAX_CHARS: usize = 120;
pub const ASSET_NAME_MAX_CHARS: usize = 40;

/// (default, min, max) seconds per animation.
pub const ANIM_ROTATE_SECONDS: (f64, f64, f64) = (60.0, 8.0, 600.0);
pub const ANIM_PULSE_SECONDS: (f64, f64, f64) = (6.0, 2.0, 60.0);
pub const ANIM_FLICKER_SECONDS: (f64, f64, f64) = (7.0, 4.0, 60.0);
pub const ANIM_FLOAT_SECONDS: (f64, f64, f64) = (8.0, 3.0, 600.0);
pub const ANIM_DRIFT_SECONDS: (f64, f64, f64) = (40.0, 3.0, 600.0);

pub const HERO_MIN_HEIGHT_MAX: u32 = 720;
pub const HERO_PHONE_HEIGHT_PERCENT: u32 = 60;
pub const EMBLEM_SIZE_RANGE: (u32, u32) = (48, 640);
pub const EMBLEM_SIZE_PHONE_RANGE: (u32, u32) = (48, 360);
pub const EMBLEM_SIZE_DEFAULT: u32 = 240;
pub const EMBLEM_SIZE_PHONE_DEFAULT: u32 = 170;
/// An emblem is also at most this share of the hero's width.
pub const EMBLEM_WIDTH_PERCENT: u32 = 82;
pub const GLOW_SIZE_RANGE: (f64, f64) = (1.0, 2.0);
pub const GLOW_SIZE_DEFAULT: f64 = 1.3;
/// The glow's gradient ends at 68 % of the farthest corner, which is 0.96 of half its box.
pub const GLOW_VISIBLE_SHARE: f64 = 0.96;
/// Title length classes of the hero (characters): up to S is `s`, up to M `m`, up to L `l`, more is `xl` and is not drawn inside a ring.
pub const HERO_TITLE_S_CHARS: usize = 14;
pub const HERO_TITLE_M_CHARS: usize = 28;
pub const HERO_TITLE_L_CHARS: usize = 60;
pub const GLOW_STRENGTH_DEFAULT: f64 = 0.5;
pub const LAYER_SCALE_RANGE: (f64, f64) = (0.1, 1.5);

/// The hero title (TH-19).
pub const TITLE_COLORS_MAX: usize = 3;
pub const TITLE_WEIGHT_RANGE: (f64, f64) = (300.0, 900.0);
pub const TITLE_SIZE_RANGE: (f64, f64) = (0.6, 1.6);
/// Inside a ring the title is at most this many times its usual size.
pub const TITLE_RING_SCALE_MAX: f64 = 1.25;
/// The dividers that ship with the app in `static/theme/dividers/<name>.svg`.
pub const BUILTIN_DIVIDERS: [&str; 5] = ["line", "diamond", "swords", "vine", "circuit"];

/// Layer placement and motion (TH-19): offsets in percent of the emblem, start angle and delay.
pub const LAYER_OFFSET_MAX: f64 = 50.0;
pub const LAYER_DELAY_MAX: f64 = 600.0;
/// Animations one layer can run together (each on its own property).
pub const LAYER_ANIMATIONS_MAX: usize = 2;
pub const ANIM_SWAY_SECONDS: (f64, f64, f64) = (10.0, 4.0, 600.0);
pub const ANIM_BREATHE_SECONDS: (f64, f64, f64) = (6.0, 3.0, 60.0);
pub const ANIM_TICK_SECONDS: (f64, f64, f64) = (60.0, 8.0, 600.0);
pub const ANIM_ORBIT_SECONDS: (f64, f64, f64) = (40.0, 8.0, 600.0);
pub const ANIM_FADE_SECONDS: (f64, f64, f64) = (8.0, 4.0, 600.0);
pub const SWAY_DEGREES: (f64, f64, f64) = (8.0, 1.0, 15.0);
pub const TICK_STEPS: (f64, f64, f64) = (12.0, 12.0, 60.0);
/// Fade: the two opacity factors (of the layer's own opacity).
pub const FADE_FROM_DEFAULT: f64 = 0.2;
pub const FADE_TO_DEFAULT: f64 = 1.0;
/// Points on the circle an orbit is drawn with.
pub const ORBIT_KEYFRAMES: u32 = 24;

/// Letter spacing of the hero title: em/rem and px limits.
pub const LETTER_SPACING_EM_RANGE: (f64, f64) = (-0.2, 1.0);
pub const LETTER_SPACING_PX_RANGE: (f64, f64) = (-3.2, 16.0);

/// Backgrounds (TH-06): the width of `fit: size`, the scale of a pattern, the colours of a gradient, and the dimming that is worth telling the GM about.
pub const BG_SIZE_RANGE: (u32, u32) = (16, 2560);
pub const BG_SIZE_DEFAULT: u32 = 400;
pub const PATTERN_SCALE_RANGE: (f64, f64) = (0.5, 3.0);
pub const GRADIENT_STOPS: (usize, usize) = (2, 6);
pub const BG_STRONG_OVERLAY: f64 = 0.75;
/// (name, tile width in px, the strongest the pattern's ink gets) for `static/theme/patterns/<name>.svg`; the noisy ones ([`PATTERNS_WEBP`]) are
/// pre-rendered `.webp` tiles at half the width, since drawing their noise live took several times longer on a phone-sized page.
pub const PATTERNS: [(&str, u32, f64); 14] = [
    ("parchment", 512, 0.22),
    ("stone", 512, 0.22),
    ("leather", 384, 0.22),
    ("linen", 240, 0.18),
    ("stars", 512, 0.45),
    ("nebula", 640, 0.28),
    ("hex", 168, 0.2),
    ("grid", 160, 0.18),
    ("circuit", 320, 0.22),
    ("scanlines", 96, 0.16),
    ("runes", 384, 0.2),
    ("waves", 240, 0.22),
    ("damask", 320, 0.22),
    ("rust", 512, 0.25),
];
pub const PATTERNS_WEBP: [&str; 5] = ["parchment", "stone", "leather", "nebula", "rust"];
/// The sizes a picture is reduced to before its light and dark ends are measured.
pub const MEASURE_SIDE: u32 = 256;

/// Ambience (TH-20): the amount and speed, the two tile widths, and the strongest a tile is drawn in each place (half on a phone, in static/style.css).
pub const AMBIENCE_AMOUNT_DEFAULT: f64 = 0.4;
pub const AMBIENCE_SPEED_RANGE: (f64, f64) = (0.5, 2.0);
pub const AMBIENCE_TILES: (u32, u32) = (600, 480);
pub const AMBIENCE_PAGE_OPACITY: f64 = 0.35;
pub const AMBIENCE_HERO_OPACITY: f64 = 0.7;

/// The drawings that ship with the app in `static/theme/emblems/<name>.svg`.
pub const BUILTIN_EMBLEMS: [&str; 18] = [
    "ouroboros", "moon", "circle", "sigil", "eye", "star", "gear", "dragon", "crown", "skull", "tree", "sun", "eclipse", "compass", "rune_ring", "chain_ring",
    "thorn_ring", "orbit_ring",
];

/// Area tokens (TH-07): corner radius and border width in px, the alpha of a surface, and the heading's weight and letter spacing (em).
pub const AREA_RADIUS_RANGE: (f64, f64) = (0.0, 24.0);
pub const AREA_BORDER_RANGE: (f64, f64) = (0.0, 4.0);
pub const AREA_ALPHA_RANGE: (f64, f64) = (0.7, 1.0);
pub const HEADING_WEIGHT_RANGE: (f64, f64) = (300.0, 900.0);
pub const HEADING_SPACING_RANGE: (f64, f64) = (-0.05, 0.3);
/// At most this many words in the short form of `shape`.
pub const SHAPE_WORDS_MAX: usize = 3;
/// Corner radii of `corners` `soft` and `round`, and the size of a cut corner (boxes, controls).
pub const CORNER_SOFT_PX: f64 = 6.0;
pub const CORNER_ROUND_PX: f64 = 14.0;
pub const CUT_BOX_PX: u32 = 12;
pub const CUT_CONTROL_PX: u32 = 7;
/// The surface alpha of the `glass` shape.
pub const GLASS_ALPHA: f64 = 0.82;

/// Ornaments (TH-21): the slice (percent) and width (px) of a frame, and its widest on a phone.
pub const FRAME_SLICE: (f64, f64, f64) = (30.0, 10.0, 45.0);
pub const FRAME_WIDTH: (f64, f64, f64) = (16.0, 6.0, 32.0);
pub const FRAME_PHONE_MAX_PX: u32 = 14;
/// The frames that ship with the app in `static/theme/frames/<name>.svg`.
pub const BUILTIN_FRAMES: [&str; 8] = ["gilded", "iron", "thorn", "deco", "runic", "circuit", "tape", "scroll"];
pub const BRAND_TEXT_MAX_CHARS: usize = 24;

/// TH-24: the side of the small copy a picture's colours are taken from, how many are taken, and the largest picture file read.
pub const PALETTE_PICTURE_SIDE: u32 = 64;
pub const PALETTE_PICTURE_SEEDS: usize = 3;
pub const PALETTE_PICTURE_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// TH-22: how many moods a theme holds, and how long a mood's name and label may be.
pub const MOODS_MAX: usize = 6;
pub const MOOD_NAME_MAX_CHARS: usize = 32;
pub const MOOD_LABEL_MAX_CHARS: usize = 40;
