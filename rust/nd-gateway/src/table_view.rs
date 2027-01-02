//! The table view of a kind's page (`/kind/{kind}?view=table`) and the GM's table settings for it (docs/TABLE_VIEWS.md).
//!
//! Settings are per world and per entry kind, kept in `worlds.table_views_json` (`{"<kind>": {...}}`), so every copy of the world row
//! (backups, restore as a new world) has them. With nothing saved the table is the automatic one: stat columns where the entries have
//! stats, else the description.
//!
//! Everything a player gets is worked out here from texts already filtered for them (`audience`): a column the GM keeps from players is
//! not in their page at all, and they cannot sort or group by it.

use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use crate::audience::{fields_for, Viewer};

type Row = Map<String, Value>;

pub const MAX_COLUMNS: usize = 40;
const MAX_SETTINGS_BYTES: usize = 16 * 1024;
const DEFAULT_PER_PAGE: i64 = 50;
const SIMPLE_KEYS: [&str; 8] = ["name", "subtype", "summary", "tags", "stats", "connections", "visibility", "updated"];
const GROUPS: [&str; 4] = ["subtype", "folder", "tag", "visibility"];
/// how many linked entries one cell lists before "+N"
const MAX_LINKS: usize = 12;

const COL_PRIORITY: &[&str] = &["rank", "rarity", "damage", "armor", "rounds", "strength", "body", "dexterity", "perception", "augment slots", "max health",
    "max pp", "feats", "cost", "difficulty to craft", "effect", "type of feat", "requirement", "requirements", "special conditions"];

// ── settings ─────────────────────────────────────────────────────────────────

fn key_ok(k: &str) -> bool {
    if SIMPLE_KEYS.contains(&k) {
        return true;
    }
    let tail = k.strip_prefix("stat:").or_else(|| k.strip_prefix("field:"));
    tail.is_some_and(|t| !t.trim().is_empty() && t.chars().count() <= 64 && !t.chars().any(char::is_control))
}

fn pick(v: Option<&Value>, allowed: &[&str]) -> String {
    v.and_then(Value::as_str).filter(|s| allowed.contains(s)).unwrap_or(allowed[0]).to_string()
}

/// A stored or sent choice as a usable one, field by field; anything unknown becomes the default. `columns: null` means "automatic".
pub fn clean(raw: &Value) -> Value {
    let columns = match raw.get("columns") {
        Some(Value::Array(list)) => {
            let mut seen = HashSet::new();
            let mut out: Vec<Value> = vec![];
            for c in list {
                let Some(key) = c.get("key").and_then(Value::as_str).filter(|k| key_ok(k)) else { continue };
                if out.len() >= MAX_COLUMNS || !seen.insert(key.to_string()) {
                    continue;
                }
                let label: String = c.get("label").and_then(Value::as_str).unwrap_or("").chars().filter(|c| !c.is_control()).take(60).collect();
                let width = c.get("width").and_then(Value::as_i64).filter(|w| *w > 0).map_or(0, |w| w.clamp(40, 800));
                // the name is always there for everybody; who sees an entry is the GM's alone
                let players = match key {
                    "name" => true,
                    "visibility" => false,
                    "updated" => c.get("players").and_then(Value::as_bool).unwrap_or(false),
                    _ => c.get("players").and_then(Value::as_bool).unwrap_or(true),
                };
                out.push(json!({"key": key, "label": label.trim(), "width": width, "players": players}));
            }
            if !seen.contains("name") {
                out.insert(0, json!({"key": "name", "label": "", "width": 0, "players": true}));
                out.truncate(MAX_COLUMNS);
            }
            Value::Array(out)
        }
        _ => Value::Null,
    };
    let sort = raw.get("sort");
    let sort_key = sort.and_then(|s| s.get("key")).and_then(Value::as_str).filter(|k| key_ok(k) && *k != "stats").unwrap_or("");
    let dir = pick(sort.and_then(|s| s.get("dir")), &["asc", "desc"]);
    let group = raw.get("group").and_then(Value::as_str).unwrap_or("");
    let group = if GROUPS.contains(&group) || ((group.starts_with("stat:") || group.starts_with("field:")) && key_ok(group)) { group } else { "" };
    let per_page = match raw.get("per_page").and_then(Value::as_i64) {
        Some(0) => 0,
        Some(n) => n.clamp(5, 500),
        None => DEFAULT_PER_PAGE,
    };
    json!({
        "columns": columns,
        "spacing": pick(raw.get("spacing"), &["normal", "compact", "roomy"]),
        "thumb_size": pick(raw.get("thumb_size"), &["medium", "small", "large", "none"]),
        "thumb_shape": pick(raw.get("thumb_shape"), &["rounded", "square", "circle"]),
        "wrap": pick(raw.get("wrap"), &["wrap", "clamp1", "clamp2", "clamp3", "nowrap"]),
        "stripes": raw.get("stripes").and_then(Value::as_bool).unwrap_or(false),
        "borders": pick(raw.get("borders"), &["default", "grid", "rows", "none"]),
        "sort": {"key": sort_key, "dir": dir},
        "group": group,
        "per_page": per_page,
    })
}

fn defaults() -> Value {
    clean(&json!({}))
}

fn all_views(world: &Row) -> Map<String, Value> {
    world.get("table_views_json").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

/// The saved settings of this kind, if the GM saved any.
pub fn saved(world: &Row, kind: &str) -> Option<Value> {
    all_views(world).get(kind).map(clean)
}

/// What a world export carries: every kind's saved settings, or nothing.
pub fn for_export(world: &Row) -> Option<Value> {
    let views: Map<String, Value> = all_views(world).iter().map(|(k, v)| (k.clone(), clean(v))).collect();
    (!views.is_empty()).then(|| Value::Object(views))
}

fn write(db: &Connection, wid: i64, views: &Map<String, Value>) -> Option<()> {
    let text = (!views.is_empty()).then(|| Value::Object(views.clone()).to_string());
    db.execute("UPDATE main.worlds SET table_views_json = ?1 WHERE id = ?2", rusqlite::params![text, wid]).ok()?;
    Some(())
}

/// One kind's settings into a world's stored set (`None`, or all defaults: removed).
fn put(views: &mut Map<String, Value>, kind: &str, settings: Option<&Value>) {
    match settings.map(clean).filter(|c| *c != defaults()) {
        Some(c) => {
            views.insert(kind.to_string(), c);
        }
        None => {
            views.remove(kind);
        }
    }
}

/// A world export's `table_views` put back (`POST /worlds/{id}/import`): the kinds in the file replace the world's, others stay.
pub fn import(db: &Connection, wid: i64, world: &Row, incoming: Option<&Value>) -> Option<()> {
    let Some(incoming) = incoming.and_then(Value::as_object).filter(|o| !o.is_empty()) else { return Some(()) };
    let mut views = all_views(world);
    for (kind, s) in incoming.iter().take(64) {
        if kind.len() <= 64 && kind.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            put(&mut views, kind, Some(s));
        }
    }
    write(db, wid, &views)
}

/// `POST /api/table-settings/{kind}/save` `{"settings": {...}}`; `{"settings": null}` is Reset. The GM only.
pub(crate) fn save(c: &mut crate::edits::Ctx, kind: &str) -> Option<Response<Body>> {
    use crate::ai_more::detail;
    if !c.p.is_gm {
        return Some(detail(StatusCode::FORBIDDEN, "Only the GM can change table settings"));
    }
    let Some(wid) = c.world_id() else { return Some(detail(StatusCode::NOT_FOUND, "No world is open")) };
    let world = c.p.world.clone()?;
    let (kinds, _, _) = nd_render::app::effective_kind_tables(Some(&world))?;
    if !kinds.as_array().is_some_and(|k| k.iter().any(|x| x.as_str() == Some(kind))) {
        return Some(detail(StatusCode::NOT_FOUND, "Unknown entry kind"));
    }
    if c.body.len() > MAX_SETTINGS_BYTES {
        return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "Table settings are too large"));
    }
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(c.body) else { return Some(detail(StatusCode::BAD_REQUEST, "Not a settings object")) };
    let Some(settings) = body.get("settings").filter(|s| s.is_object() || s.is_null()) else { return Some(detail(StatusCode::BAD_REQUEST, "No settings given")) };
    // the world as stored now, not as the page context read it before this transaction
    let row = c.db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok()?;
    let mut views = all_views(&row);
    put(&mut views, kind, Some(settings).filter(|s| s.is_object()));
    write(&c.db, wid, &views)?;
    crate::edits::json_response(&json!({"ok": true, "settings": views.get(kind).cloned().unwrap_or(Value::Null)}))
}

// ── the table ────────────────────────────────────────────────────────────────

pub struct Input<'a> {
    pub db: &'a Connection,
    pub world: &'a Row,
    pub kind: &'a str,
    /// the entries of the page, already filtered for the viewer (visibility and texts), in folder-then-name order
    pub entities: &'a [Row],
    pub viewer: Viewer,
    /// the settings to draw with (saved, or the GM's unsaved ones in a preview)
    pub settings: Option<Value>,
    pub folder: Option<&'a str>,
    pub q: &'a str,
    /// `?sort=&dir=` (a header was clicked)
    pub sort: Option<(String, String)>,
    pub page: i64,
    pub is_parent: bool,
    pub char_feat_folder: bool,
}

#[derive(Clone)]
struct Column {
    key: String,
    label: String,
    custom_label: bool,
    class: &'static str,
    width: i64,
}

#[derive(Default)]
struct Facts {
    stats: Vec<(String, String)>,
    fields: Map<String, Value>,
    /// this entry's template: its fields in order
    template: Option<i64>,
    links: Vec<(i64, String)>,
    /// 0 everyone, 1 some players, 2 GM only
    visibility: (u8, usize),
}

fn s<'a>(e: &'a Row, k: &str) -> &'a str {
    // (a DATETIME column arrives as {"__dt__": text}: layout::row_map)
    e.get(k).and_then(|v| v.as_str().or_else(|| v.get("__dt__").and_then(Value::as_str))).unwrap_or("")
}

fn id_of(e: &Row) -> i64 {
    e.get("id").and_then(Value::as_i64).unwrap_or(0)
}

fn esc(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;").replace('\'', "&#39;")
}

fn url_q(t: &str) -> String {
    percent_encoding::utf8_percent_encode(t, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn plain_key(t: &str) -> String {
    nd_render::plain::plain(t).to_lowercase()
}

/// The description a row shows: the summary, else the start of the "Entry" section (Jinja `truncate(200, True, '…')`)
fn description(e: &Row) -> String {
    let summary = s(e, "summary");
    if !summary.is_empty() {
        return summary.to_string();
    }
    let text = nd_render::text::entry_text(s(e, "body"));
    if text.chars().count() <= 205 {
        return text;
    }
    text.chars().take(199).chain(std::iter::once('…')).collect()
}

/// The stats written in the entry's text; a feat's rank comes from its folder.
fn stats_of(kind: &str, e: &Row, from_body: bool) -> Vec<(String, String)> {
    let mut d: Vec<(String, String)> = vec![];
    let mut set = |k: String, v: String| match d.iter_mut().find(|(a, _)| *a == k) {
        Some(x) => x.1 = v,
        None => d.push((k, v)),
    };
    if from_body {
        for r in nd_render::text::parse_stats(s(e, "body")) {
            if let (Some(k), Some(v)) = (r["key"].as_str(), r["val"].as_str()) {
                set(k.to_string(), v.to_string());
            }
        }
    }
    let folder = s(e, "folder");
    if kind == "feat" && !folder.is_empty() {
        static RANK: std::sync::OnceLock<fancy_regex::Regex> = std::sync::OnceLock::new();
        let re = RANK.get_or_init(|| fancy_regex::Regex::new(r"(?i)\b(rank\s+(\d+)|edge|origin)\b").unwrap());
        if let Ok(Some(m)) = re.captures(folder) {
            let seg = m[1].to_lowercase();
            let v = if seg.starts_with("rank") {
                seg.split_whitespace().last().unwrap_or("").to_string()
            } else {
                let mut c = seg.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            };
            set("Rank".into(), v);
        }
    }
    d
}

/// The up to eight stat columns of the automatic table: the known ones first, then the most common.
fn auto_stat_columns(facts: &HashMap<i64, Facts>, order: &[i64]) -> Vec<String> {
    let mut freq: Vec<(String, i64)> = vec![];
    for id in order {
        for (k, _) in &facts[id].stats {
            match freq.iter_mut().find(|(a, _)| a == k) {
                Some(x) => x.1 += 1,
                None => freq.push((k.clone(), 1)),
            }
        }
    }
    let prio = |k: &str| COL_PRIORITY.iter().position(|c| *c == k.to_lowercase()).unwrap_or(999) as i64;
    freq.sort_by_key(|(k, n)| (prio(k), -n));
    freq.into_iter().take(8).map(|(k, _)| k).collect()
}

struct Templates(HashMap<i64, Vec<crate::entity_fields::Field>>);

impl Templates {
    fn load(db: &Connection, ids: &[i64]) -> Templates {
        let mut out = HashMap::new();
        for id in ids {
            let json: Option<String> = db.query_row("SELECT fields_json FROM entity_templates WHERE id = ?1", [id], |r| r.get(0)).ok().flatten();
            out.insert(*id, crate::entity_fields::parse_fields(json.as_deref().unwrap_or("")));
        }
        Templates(out)
    }

    fn field(&self, template: Option<i64>, id: &str) -> Option<&crate::entity_fields::Field> {
        self.0.get(&template?)?.iter().find(|f| f.id == id)
    }
}

/// The value of a column for one entry as plain lines ("" = nothing). Used for the cell, the sort key and the group.
fn value_of(col: &str, e: &Row, f: &Facts, templates: &Templates) -> String {
    match col {
        "name" => s(e, "name").to_string(),
        "subtype" => s(e, "subtype").to_string(),
        "summary" => description(e),
        "tags" => s(e, "tags").split(',').map(str::trim).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", "),
        "connections" => f.links.iter().map(|(_, n)| n.clone()).collect::<Vec<_>>().join(", "),
        "visibility" => match f.visibility {
            (0, _) => "Everyone".into(),
            (1, n) => format!("{n} players"),
            _ => "GM only".into(),
        },
        "updated" => s(e, "updated_at").chars().take(10).collect(),
        _ => {
            if let Some(k) = col.strip_prefix("stat:") {
                f.stats.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).unwrap_or_default()
            } else if let Some(k) = col.strip_prefix("field:") {
                match (templates.field(f.template, k), f.fields.get(k)) {
                    (Some(field), Some(v)) => field.value_text(v),
                    _ => String::new(),
                }
            } else {
                String::new()
            }
        }
    }
}

#[derive(PartialEq, PartialOrd)]
enum SortKey {
    Number(f64),
    Text(String),
}

/// None = nothing in this cell (such rows go last, whichever way the column is sorted)
fn sort_key(col: &str, e: &Row, f: &Facts, templates: &Templates) -> Option<SortKey> {
    match col {
        "visibility" => Some(SortKey::Number(f.visibility.0 as f64)),
        "updated" => Some(SortKey::Text(s(e, "updated_at").to_string())).filter(|k| *k != SortKey::Text(String::new())),
        _ => {
            let v = value_of(col, e, f, templates);
            if v.is_empty() {
                return None;
            }
            if col.starts_with("stat:") || col.starts_with("field:") {
                let lead: String = v.trim().chars().enumerate().take_while(|(i, c)| c.is_ascii_digit() || *c == '.' || (*i == 0 && *c == '-')).map(|(_, c)| c).collect();
                if let Ok(n) = lead.parse::<f64>() {
                    return Some(SortKey::Number(n));
                }
            }
            Some(SortKey::Text(plain_key(&v)))
        }
    }
}

fn compare(a: &Option<SortKey>, b: &Option<SortKey>, desc: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a, b) {
        (None, None) => Equal,
        (None, _) => Greater,
        (_, None) => Less,
        (Some(a), Some(b)) => {
            let o = match (a, b) {
                (SortKey::Number(x), SortKey::Number(y)) => x.total_cmp(y),
                (SortKey::Text(x), SortKey::Text(y)) => x.cmp(y),
                (SortKey::Number(_), _) => Less,
                _ => Greater,
            };
            if desc {
                o.reverse()
            } else {
                o
            }
        }
    }
}

/// The links of each entry (both ways, as the entry page shows), only to entries this viewer may see.
fn load_links(db: &Connection, world: &Row, viewer: Viewer, ids: &HashSet<i64>) -> Option<HashMap<i64, Vec<(i64, String)>>> {
    let wid = world.get("id")?.as_i64()?;
    let granted: HashSet<i64> = match viewer {
        Viewer::Player(uid) => db.prepare_cached("SELECT entity_id FROM entity_player_access WHERE user_id = ?1").ok()?
            .query_map([uid], |r| r.get(0)).ok()?.filter_map(Result::ok).collect(),
        _ => HashSet::new(),
    };
    let w = |k: &str| world.get(k).and_then(Value::as_str);
    let mut open_kinds: HashMap<String, bool> = HashMap::new();
    let mut names: HashMap<i64, String> = HashMap::new();
    let mut st = db.prepare_cached("SELECT id, name, kind, visible_to_players IS NOT 0 FROM entities WHERE world_id = ?1").ok()?;
    let rows = st.query_map([wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?))).ok()?;
    for row in rows {
        let (id, name, kind, visible) = row.ok()?;
        let open = viewer.is_gm() || {
            let section = *open_kinds.entry(kind.clone()).or_insert_with(|| {
                nd_perm::sections::section_level(false, Some("player"), w("section_access_json"), w("custom_kinds_json"), &format!("kind_{kind}")).is_some_and(|l| l != "none")
            });
            section && (visible || granted.contains(&id))
        };
        if open {
            names.insert(id, name);
        }
    }
    let mut out: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
    let mut st = db.prepare_cached("SELECT l.source_id, l.target_id FROM entity_links l JOIN entities e ON e.id = l.source_id WHERE e.world_id = ?1").ok()?;
    let pairs = st.query_map([wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).ok()?;
    for pair in pairs {
        let (a, b) = pair.ok()?;
        for (from, to) in [(a, b), (b, a)] {
            if from != to && ids.contains(&from) {
                if let Some(name) = names.get(&to) {
                    let list = out.entry(from).or_default();
                    if !list.iter().any(|(i, _)| *i == to) {
                        list.push((to, name.clone()));
                    }
                }
            }
        }
    }
    for list in out.values_mut() {
        list.sort_by_cached_key(|(id, n)| (plain_key(n), *id));
    }
    Some(out)
}

/// May a player be shown, sorted or grouped by this? The GM's column list decides; who sees an entry is never theirs.
fn players_may(settings: &Value, key: &str) -> bool {
    if key == "visibility" {
        return false;
    }
    let columns = || settings["columns"].as_array().into_iter().flatten();
    let listed = columns().find(|c| c["key"] == key).or_else(|| columns().find(|c| c["key"] == "stats" && key.starts_with("stat:")));
    match listed {
        Some(c) => c["players"] == true,
        // when an entry was last edited is shown to players only where the GM says so
        None => key != "updated",
    }
}

/// The inside of one cell (the name cell is drawn by the template). Everything an entry wrote is escaped, or goes through `md_line`.
fn cell_html(col: &Column, e: &Row, f: &Facts, templates: &Templates, slug: &str) -> String {
    let value = value_of(&col.key, e, f, templates);
    if col.key == "connections" {
        let mut out: Vec<String> = f.links.iter().take(MAX_LINKS).map(|(id, n)| format!("<a href=\"/entity/{id}?w={}\">{}</a>", esc(slug), nd_render::text::md_line(n))).collect();
        if f.links.len() > MAX_LINKS {
            out.push(format!("+{}", f.links.len() - MAX_LINKS));
        }
        return if out.is_empty() { "—".into() } else { out.join(", ") };
    }
    if value.is_empty() {
        return "—".into();
    }
    match col.key.as_str() {
        "tags" => value.split(", ").map(|t| format!("<span class=\"tv-tag\">{}</span>", esc(t))).collect::<Vec<_>>().join(" "),
        "visibility" => {
            let icon = ["🌐", "👥", "🔒"][f.visibility.0.min(2) as usize];
            format!("{icon} <span>{}</span>", esc(&value))
        }
        "summary" => nd_render::text::md_line(&value),
        k if k.starts_with("field:") => value.lines().map(nd_render::text::md_line).collect::<Vec<_>>().join("<br>"),
        _ => esc(&value),
    }
}

/// Everything `entities/_stat_table.html` draws, and (for the GM) what the settings dialog offers. `None`: a database read failed.
pub fn build(input: Input) -> Option<Value> {
    let Input { db, world, kind, entities, viewer, settings, folder, q, sort, page, is_parent, char_feat_folder } = input;
    let gm = viewer.is_gm();
    let saved = settings.is_some();
    let settings = settings.unwrap_or_else(defaults);
    let automatic = settings["columns"].is_null();
    let wid = world.get("id")?.as_i64()?;
    let slug = world.get("slug").and_then(Value::as_str).unwrap_or("");

    // ── what is known of each entry ──
    let stat_kind = matches!(kind, "item" | "feat" | "creature" | "character");
    // stats are read from the text for the kinds that have them, and for any kind once the GM chose their own columns
    let from_body = (stat_kind && !char_feat_folder) || !automatic;
    let order: Vec<i64> = entities.iter().map(id_of).collect();
    let id_set: HashSet<i64> = order.iter().copied().collect();
    let mut template_ids: Vec<i64> = vec![];
    let mut facts: HashMap<i64, Facts> = HashMap::new();
    for e in entities {
        let template = e.get("template_id").and_then(Value::as_i64);
        if let Some(t) = template {
            if !template_ids.contains(&t) {
                template_ids.push(t);
            }
        }
        let fields = e.get("custom_fields_json").and_then(Value::as_str).and_then(|t| serde_json::from_str::<Value>(t).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        facts.insert(id_of(e), Facts { stats: stats_of(kind, e, from_body), fields: fields_for(&fields, viewer), template, ..Default::default() });
    }
    let templates = Templates::load(db, &template_ids);
    let listed: Vec<&str> = settings["columns"].as_array().into_iter().flatten().filter_map(|c| c["key"].as_str()).collect();
    let uses = |key: &str| listed.contains(&key) || settings["sort"]["key"] == key || sort.as_ref().is_some_and(|(k, _)| k == key);
    if uses("connections") {
        for (id, links) in load_links(db, world, viewer, &id_set)? {
            if let Some(f) = facts.get_mut(&id) {
                f.links = links;
            }
        }
    }
    if gm && (uses("visibility") || settings["group"] == "visibility") {
        let mut st = db.prepare_cached("SELECT entity_id, count(*) FROM entity_player_access GROUP BY entity_id").ok()?;
        let granted: HashMap<i64, usize> = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as usize))).ok()?.filter_map(Result::ok).collect();
        for e in entities {
            let open = e.get("visible_to_players").map_or(true, |v| v.as_i64() != Some(0) && v.as_bool() != Some(false));
            let n = granted.get(&id_of(e)).copied().unwrap_or(0);
            facts.get_mut(&id_of(e))?.visibility = if open { (0, 0) } else if n > 0 { (1, n) } else { (2, 0) };
        }
    }

    // ── columns ──
    let auto_stats = if stat_kind && !char_feat_folder { auto_stat_columns(&facts, &order) } else { vec![] };
    let column = |key: &str, label: &str, class: &'static str, width: i64| -> Column {
        Column { key: key.to_string(), label: label.to_string(), custom_label: false, class, width }
    };
    let stat_column = |k: &str| column(&format!("stat:{k}"), k, if k == "Special conditions" { "col-special" } else { "" }, 0);
    let field_label = |id: &str| -> String { templates.0.values().flatten().find(|f| f.id == id).map(|f| f.label.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| id.to_string()) };
    let default_label = |key: &str| -> String {
        match key {
            "name" => "Name".into(),
            "subtype" => "Subtype".into(),
            "summary" => "Description".into(),
            "tags" => "Tags".into(),
            "stats" => "Stats".into(),
            "connections" => "Connections".into(),
            "visibility" => "Visibility".into(),
            "updated" => "Updated".into(),
            k => k.strip_prefix("stat:").map(str::to_string).unwrap_or_else(|| field_label(k.strip_prefix("field:").unwrap_or(k))),
        }
    };
    // the table as it is with nothing chosen
    let mut auto_columns = vec![column("name", "Name", "col-name", 0)];
    if !auto_stats.is_empty() {
        auto_columns.extend(auto_stats.iter().map(|k| stat_column(k)));
    } else {
        if char_feat_folder {
            auto_columns.push(column("stat:Rank", "Rank", "col-rank", 70));
        } else if kind == "feat" {
            auto_columns.push(column("subtype", "Subtype", "col-type", 130));
        }
        auto_columns.push(column("summary", "Description", "", 0));
    }
    let mut columns: Vec<Column> = vec![];
    if automatic {
        columns = auto_columns.clone();
    } else {
        for c in settings["columns"].as_array().into_iter().flatten() {
            let key = c["key"].as_str()?;
            if !gm && c["players"] != true {
                continue;
            }
            let width = c["width"].as_i64().unwrap_or(0);
            if key == "stats" {
                // the automatic stat columns, in this place; one the GM placed by itself is not repeated
                for k in &auto_stats {
                    let full = format!("stat:{k}");
                    if !listed.contains(&full.as_str()) {
                        columns.push(Column { width, ..stat_column(k) });
                    }
                }
                continue;
            }
            let label = c["label"].as_str().unwrap_or("");
            let class = match key {
                "name" => "col-name",
                "stat:Special conditions" => "col-special",
                "subtype" | "updated" => "col-type",
                _ => "",
            };
            columns.push(Column { key: key.to_string(), label: if label.is_empty() { default_label(key) } else { label.to_string() }, custom_label: !label.is_empty(), class, width });
        }
    }
    if !gm {
        // a stat none of these entries shows would only give away its name
        columns.retain(|c| !c.key.starts_with("stat:") || c.class == "col-rank" || facts.values().any(|f| f.stats.iter().any(|(k, _)| c.key[5..] == *k)));
    }
    // the subtype stands under the name unless the GM gave it a column (the automatic description table has none there)
    let sub_under_name = if automatic { !auto_stats.is_empty() } else { !columns.iter().any(|c| c.key == "subtype") && (gm || players_may(&settings, "subtype")) };

    // ── order ──
    let shown = |key: &str| columns.iter().any(|c| c.key == key);
    let sort_choice: Option<(String, bool)> = sort
        .filter(|(k, _)| shown(k))
        .map(|(k, d)| (k, d == "desc"))
        .or_else(|| {
            let k = settings["sort"]["key"].as_str().unwrap_or("");
            (!k.is_empty() && (gm || players_may(&settings, k))).then(|| (k.to_string(), settings["sort"]["dir"] == "desc"))
        });
    let mut rows: Vec<&Row> = entities.iter().collect();
    if let Some((key, desc)) = &sort_choice {
        let mut keyed: Vec<(Option<SortKey>, String, &Row)> =
            rows.into_iter().map(|e| (sort_key(key, e, &facts[&id_of(e)], &templates), plain_key(s(e, "name")), e)).collect();
        keyed.sort_by(|a, b| compare(&a.0, &b.0, *desc).then_with(|| a.1.cmp(&b.1)).then_with(|| id_of(a.2).cmp(&id_of(b.2))));
        rows = keyed.into_iter().map(|(_, _, e)| e).collect();
    }

    // ── grouping ──
    let group = settings["group"].as_str().unwrap_or("");
    let group_key = match group {
        "tag" => "tags",
        g => g,
    };
    let group = if !group.is_empty() && (gm || group == "folder" || players_may(&settings, group_key)) { group } else { "" };
    let group_of = |e: &Row| -> String {
        match group {
            "folder" => s(e, "folder").to_string(),
            "tag" => s(e, "tags").split(',').map(str::trim).find(|t| !t.is_empty()).unwrap_or("").to_string(),
            g => value_of(g, e, &facts[&id_of(e)], &templates).lines().next().unwrap_or("").to_string(),
        }
    };
    let mut group_counts: HashMap<String, usize> = HashMap::new();
    if !group.is_empty() {
        for e in &rows {
            *group_counts.entry(group_of(e)).or_default() += 1;
        }
        // stable: the order chosen above stays inside each group; entries without a value come last
        rows.sort_by_cached_key(|e| {
            let g = group_of(e);
            (g.is_empty(), plain_key(&g), g)
        });
    }

    // ── pages (a parent folder's sections by subfolder are shown whole, as before) ──
    let by_subfolder = group.is_empty() && is_parent;
    let per_page = settings["per_page"].as_i64().unwrap_or(DEFAULT_PER_PAGE).max(0) as usize;
    let (mut total_pages, mut current) = (1usize, 1usize);
    if !by_subfolder && per_page > 0 {
        total_pages = rows.len().div_ceil(per_page).max(1);
        current = (page.max(1) as usize).min(total_pages);
        rows = rows.into_iter().skip((current - 1) * per_page).take(per_page).collect();
    }

    // ── what the template draws ──
    let clamp = settings["wrap"].as_str().is_some_and(|w| w.starts_with("clamp"));
    let row_value = |e: &Row| -> Value {
        let f = &facts[&id_of(e)];
        let cells: Vec<Value> = columns
            .iter()
            .map(|c| {
                let html = if c.key == "name" { String::new() } else { cell_html(c, e, f, &templates, slug) };
                json!({"key": c.key, "class": c.class, "width": c.width, "html": html, "box": c.width > 0 || clamp})
            })
            .collect();
        json!({
            "id": id_of(e), "kind": s(e, "kind"), "name": s(e, "name"), "image_url": s(e, "image_url"),
            "subtype": if sub_under_name { s(e, "subtype") } else { "" },
            "dim": automatic && !auto_stats.is_empty() && f.stats.is_empty(),
            "cells": cells,
        })
    };
    let mut sections: Vec<Value> = vec![];
    if by_subfolder {
        let f = folder.unwrap_or("");
        let prefix = format!("{f}/");
        let mut gmap: Vec<(String, Vec<&Row>)> = vec![];
        for e in &rows {
            let ef = s(e, "folder");
            let key = match ef.strip_prefix(&prefix) {
                Some(rest) => format!("{prefix}{}", rest.split('/').next().unwrap_or("")),
                None => f.to_string(),
            };
            match gmap.iter_mut().find(|(g, _)| *g == key) {
                Some(g) => g.1.push(e),
                None => gmap.push((key, vec![e])),
            }
        }
        gmap.sort_by(|a, b| ((a.0 == f), a.0.to_lowercase()).cmp(&((b.0 == f), b.0.to_lowercase())));
        for (path, list) in gmap {
            sections.push(json!({"label": path.split('/').last().unwrap_or(""), "icon": "📁", "count": list.len(), "path": path, "rows": list.iter().map(|e| row_value(e)).collect::<Vec<_>>()}));
        }
    } else if !group.is_empty() {
        let mut last: Option<String> = None;
        for e in &rows {
            let g = group_of(e);
            if last.as_deref() != Some(g.as_str()) {
                sections.push(json!({"label": if g.is_empty() { "None".to_string() } else { g.clone() }, "icon": "", "count": group_counts[&g], "path": Value::Null, "rows": []}));
                last = Some(g);
            }
            sections.last_mut()?["rows"].as_array_mut()?.push(row_value(e));
        }
    } else {
        sections.push(json!({"label": Value::Null, "rows": rows.iter().map(|e| row_value(e)).collect::<Vec<_>>()}));
    }

    // ── links ──
    let mut base = String::from("?");
    if let Some(f) = folder {
        base.push_str(&format!("folder={}&", url_q(f)));
    }
    if !q.is_empty() {
        base.push_str(&format!("q={}&", url_q(q)));
    }
    base.push_str("view=table");
    let header: Vec<Value> = columns
        .iter()
        .map(|c| {
            let active = sort_choice.as_ref().filter(|(k, _)| *k == c.key).map(|(_, desc)| if *desc { "desc" } else { "asc" });
            let next = if active == Some("asc") { "desc" } else { "asc" };
            json!({"key": c.key, "label": c.label, "custom": c.custom_label, "class": c.class, "width": c.width, "dir": active,
                "href": format!("{base}&sort={}&dir={next}", url_q(&c.key))})
        })
        .collect();
    let clicked = sort_choice.as_ref().filter(|(k, d)| !(settings["sort"]["key"] == k.as_str() && (settings["sort"]["dir"] == "desc") == *d));
    let mut page_base = base.clone();
    if let Some((k, d)) = clicked {
        page_base.push_str(&format!("&sort={}&dir={}", url_q(k), if *d { "desc" } else { "asc" }));
    }
    page_base.push_str("&page=");

    let mut classes = vec!["stat-table".to_string()];
    for (name, plain) in [("spacing", "normal"), ("thumb_size", "medium"), ("thumb_shape", "rounded"), ("wrap", "wrap"), ("borders", "default")] {
        let v = settings[name].as_str().unwrap_or(plain);
        if v != plain {
            classes.push(format!("tv-{}-{v}", name.replace('_', "-")));
        }
    }
    if settings["stripes"] == true {
        classes.push("tv-stripes".into());
    }

    let mut out = json!({
        "classes": classes.join(" "), "columns": header, "sections": sections, "thumbs": settings["thumb_size"] != "none",
        "page": current, "total_pages": total_pages, "page_base": page_base, "editor": Value::Null,
    });
    if gm {
        out["editor"] = editor(db, wid, kind, &settings, saved, &facts, &order, &auto_columns, &template_ids)?;
    }
    Some(out)
}

/// What the settings dialog offers: the saved choice and every column there is for this kind here.
#[allow(clippy::too_many_arguments)]
fn editor(db: &Connection, wid: i64, kind: &str, settings: &Value, saved: bool, facts: &HashMap<i64, Facts>, order: &[i64], auto_columns: &[Column], used: &[i64]) -> Option<Value> {
    let mut available: Vec<Value> = [("name", "Name"), ("subtype", "Subtype"), ("summary", "Description"), ("tags", "Tags"), ("stats", "Stats (automatic)"),
        ("connections", "Connections"), ("visibility", "Visibility"), ("updated", "Updated")]
        .iter()
        .map(|(k, l)| json!({"key": k, "label": l}))
        .collect();
    let mut freq: Vec<(String, usize)> = vec![];
    for id in order {
        for (k, _) in &facts[id].stats {
            match freq.iter_mut().find(|(a, _)| a == k) {
                Some(x) => x.1 += 1,
                None => freq.push((k.clone(), 1)),
            }
        }
    }
    freq.sort_by_key(|(_, n)| usize::MAX - n);
    available.extend(freq.iter().take(30).map(|(k, _)| json!({"key": format!("stat:{k}"), "label": k, "stat": true})));
    let mut ids = used.to_vec();
    let mut st = db.prepare_cached("SELECT id FROM entity_templates WHERE kind = ?1 AND (world_id IS NULL OR world_id = ?2) ORDER BY id").ok()?;
    for id in st.query_map(rusqlite::params![kind, wid], |r| r.get::<_, i64>(0)).ok()?.filter_map(Result::ok) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let templates = Templates::load(db, &ids);
    let mut seen = HashSet::new();
    for id in &ids {
        for f in templates.0.get(id).into_iter().flatten() {
            if seen.insert(f.id.clone()) && seen.len() <= 60 {
                let label = if f.label.is_empty() { &f.id } else { &f.label };
                available.push(json!({"key": format!("field:{}", f.id), "label": label, "field": true}));
            }
        }
    }
    // what is chosen but no entry has at the moment stays choosable
    for c in settings["columns"].as_array().into_iter().flatten() {
        if !available.iter().any(|a| a["key"] == c["key"]) {
            let key = c["key"].as_str().unwrap_or("");
            available.push(json!({"key": key, "label": key.split_once(':').map_or(key, |x| x.1)}));
        }
    }
    let auto: Vec<&str> = auto_columns.iter().map(|c| if c.key.starts_with("stat:") && c.class != "col-rank" { "stats" } else { c.key.as_str() }).fold(vec![], |mut v, k| {
        if !v.contains(&k) {
            v.push(k);
        }
        v
    });
    Some(json!({"kind": kind, "settings": settings, "saved": saved, "available": available, "auto": auto, "defaults": defaults()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaning_keeps_only_what_is_known() {
        let c = clean(&json!({
            "columns": [{"key": "tags", "label": "  Marks\u{7} ", "width": 9999}, {"key": "evil"}, {"key": "tags"}, {"key": "visibility", "players": true},
                {"key": "updated"}, {"key": "stat:Body", "players": false}, {"key": "stat:"}],
            "spacing": "huge", "thumb_size": "none", "stripes": true, "per_page": 100000, "sort": {"key": "stats", "dir": "up"}, "group": "body", "junk": 1,
        }));
        let cols = c["columns"].as_array().unwrap();
        assert_eq!(cols.iter().map(|x| x["key"].as_str().unwrap()).collect::<Vec<_>>(), ["name", "tags", "visibility", "updated", "stat:Body"]);
        assert_eq!(cols[1], json!({"key": "tags", "label": "Marks", "width": 800, "players": true}));
        assert_eq!((cols[2]["players"].as_bool(), cols[3]["players"].as_bool(), cols[4]["players"].as_bool()), (Some(false), Some(false), Some(false)));
        assert_eq!((c["spacing"].as_str(), c["thumb_size"].as_str(), c["per_page"].as_i64()), (Some("normal"), Some("none"), Some(500)));
        assert_eq!((c["sort"]["key"].as_str(), c["group"].as_str()), (Some(""), Some("")));
        assert!(c.get("junk").is_none());
        assert_eq!(clean(&c), c, "cleaning twice changes nothing");
        assert!(defaults()["columns"].is_null());
    }

    #[test]
    fn empty_cells_sort_last_both_ways_and_numbers_by_value() {
        use std::cmp::Ordering::*;
        let n = |x: f64| Some(SortKey::Number(x));
        assert_eq!(compare(&n(9.0), &n(10.0), false), Less);
        assert_eq!(compare(&n(9.0), &n(10.0), true), Greater);
        assert_eq!(compare(&None, &n(1.0), false), Greater);
        assert_eq!(compare(&None, &n(1.0), true), Greater);
    }
}
