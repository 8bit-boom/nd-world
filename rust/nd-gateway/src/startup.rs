//! Database startup for a gateway-only container (batch H, docs/RUST_SWITCH_OFF.md step 4): when the database file
//! doesn't exist (or has no tables), run the post-migration schema snapshot ("schema_sql" in app_data.json — dumped
//! from a fresh Python boot, never retyped) and the seed rows (database.py's _seed: world 1, the bundled HTML
//! schematics, the built-in sheet / entity templates, the starter tables, the GM account from GM_EMAIL / GM_PASSWORD).
//! Idempotent — a database Python already made is left alone (its create_all / _migrate / _seed are, too).

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::params;
use rusqlite::types::Value as Sql;
use serde_json::{json, Value};

use crate::config::Config;

/// The app's data tables (nd-render's app_data.json)
fn data() -> &'static Value {
    static D: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    D.get_or_init(|| nd_render::app::data().clone())
}

/// True when the database file is missing or has no user tables (a fresh container's volume)
fn needs_boot(cfg: &Config) -> bool {
    if !cfg.db_path.exists() {
        return true;
    }
    let Ok(db) = rusqlite::Connection::open(&cfg.db_path) else {
        return false;
    };
    let n: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(1);
    n == 0
}

/// The tables (in app_data.json order — dependencies first), then the indexes / FTS tables / triggers
fn run_schema(db: &rusqlite::Connection) -> Option<()> {
    let stmts = data().get("schema_sql")?.as_array()?;
    if stmts.is_empty() {
        eprintln!("nd-gateway: database boot: schema_sql is empty (app_data.json not loaded?)");
        return None;
    }
    for (i, st) in stmts.iter().enumerate() {
        let Some(text) = st.as_str() else { continue };
        if let Err(e) = db.execute_batch(text) {
            eprintln!(
                "nd-gateway: database boot: statement {i} failed: {e} (was: {})",
                text.lines().next().unwrap_or("")
            );
            return None;
        }
    }
    let _ = ensure_scene_rev(db);
    let _ = ensure_schematic_physics(db);
    ensure_schematic_floors(db).ok()?;
    ensure_schematic_interactions(db).ok()?;
    ensure_direct_interactions(db).ok()?;
    ensure_map_events(db).ok()?;
    ensure_entity_map_links(db).ok()?;
    ensure_entity_media_meta(db).ok()?;
    ensure_session_room(db).ok()?;
    crate::campaign_summary::ensure_tables(db);
    ensure_live_segments(db);
    crate::live_pipeline::ensure_tables(db);
    crate::mic::ensure_stt_settings(db);
    crate::entity_history::ensure_table(db);
    crate::upload_access::ensure_table(db).ok()?;
    ensure_world_workbench(db).ok()?;
    ensure_cartographer_links(db).ok()?;
    ensure_cartographer_object_bindings(db).ok()?;
    ensure_cartographer_publications(db).ok()?;
    ensure_cartographer_scene_instances(db).ok()?;
    ensure_cartographer_discoveries(db).ok()?;
    ensure_cartographer_regions(db).ok()?;
    ensure_cartographer_interactables(db).ok()?;
    ensure_cartographer_encounter_instances(db).ok()?;
    ensure_cartographer_playable(db).ok()?;
    ensure_cartographer_update_runs(db).ok()?;
    ensure_hot_indexes(db).ok()?;
    ensure_text_spill(db).ok()?;
    ensure_table_views(db).ok()?;
    Some(())
}

/// docs/TEXT_STYLES.md: whether a world lets stacked combining marks spill over the page (additive; off by default)
fn ensure_text_spill(db: &rusqlite::Connection) -> Result<bool, String> {
    let has: bool = db
        .query_row("SELECT COUNT(*) = 0 OR SUM(name = 'text_spill') > 0 FROM pragma_table_info('worlds')", [], |r| r.get::<_, i64>(0))
        .map(|n| n > 0)
        .map_err(|e| e.to_string())?;
    if !has {
        db.execute_batch("ALTER TABLE worlds ADD COLUMN text_spill INTEGER NOT NULL DEFAULT 0;").map_err(|e| e.to_string())?;
    }
    Ok(!has)
}

/// docs/TABLE_VIEWS.md: the GM's table settings, per world and entry kind (additive; NULL = the automatic tables)
fn ensure_table_views(db: &rusqlite::Connection) -> Result<bool, String> {
    let has: bool = db
        .query_row("SELECT COUNT(*) = 0 OR SUM(name = 'table_views_json') > 0 FROM pragma_table_info('worlds')", [], |r| r.get::<_, i64>(0))
        .map(|n| n > 0)
        .map_err(|e| e.to_string())?;
    if !has {
        db.execute_batch("ALTER TABLE worlds ADD COLUMN table_views_json TEXT;").map_err(|e| e.to_string())?;
    }
    Ok(!has)
}

/// Indexes for lookups that run on every picture request and would otherwise scan the whole table
pub(crate) fn ensure_hot_indexes(db: &rusqlite::Connection) -> Result<(), String> {
    db.execute_batch("CREATE INDEX IF NOT EXISTS ix_schematics_image_url ON schematics (image_url);")
        .map_err(|e| e.to_string())
}

pub(crate) fn ensure_cartographer_playable(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_playable'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_playable (
            project_id TEXT NOT NULL,
            floor_id TEXT NOT NULL,
            world_id INTEGER NOT NULL,
            schematic_id INTEGER NOT NULL UNIQUE,
            image_url TEXT NOT NULL,
            walls_json TEXT,
            lights_json TEXT,
            source_rev INTEGER,
            PRIMARY KEY (project_id, floor_id, world_id)
        );",
    )
    .map_err(|e| e.to_string())?;
    let columns = {
        let mut st = db
            .prepare("PRAGMA table_info(cartographer_playable)")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        rows
    };
    let mut changed = before == 0;
    for column in ["walls_json", "lights_json", "source_rev"] {
        if !columns.iter().any(|name| name == column) {
            let kind = if column == "source_rev" {
                "INTEGER"
            } else {
                "TEXT"
            };
            db.execute(
                &format!("ALTER TABLE cartographer_playable ADD COLUMN {column} {kind}"),
                [],
            )
            .map_err(|e| e.to_string())?;
            changed = true;
        }
    }
    Ok(changed)
}

pub(crate) fn ensure_cartographer_update_runs(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_update_runs'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_update_runs (
            id TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER NOT NULL,
            project_id TEXT NOT NULL,
            revision INTEGER NOT NULL,
            status TEXT NOT NULL,
            floors_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_cartographer_update_runs_project
            ON cartographer_update_runs(world_id, project_id, updated_at);",
    )
    .map_err(|e| e.to_string())?;
    Ok(before == 0)
}

pub(crate) fn ensure_cartographer_links(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_links'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_links (
            project_id TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            slug TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_cartographer_links_map ON cartographer_links(world_id, kind, slug);",
    ).map_err(|e| e.to_string())?;
    Ok(before == 0)
}

pub(crate) fn ensure_cartographer_object_bindings(
    db: &rusqlite::Connection,
) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_object_bindings'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_object_bindings (
            binding_id TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER NOT NULL,
            project_id TEXT NOT NULL,
            floor_id TEXT,
            object_id TEXT NOT NULL,
            target_type TEXT NOT NULL,
            target_id INTEGER NOT NULL,
            relation TEXT NOT NULL,
            visibility_policy TEXT NOT NULL DEFAULT 'inherit',
            revision INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE UNIQUE INDEX IF NOT EXISTS ux_cartographer_binding_object_target
            ON cartographer_object_bindings(world_id, project_id, floor_id, object_id, target_type, target_id, relation);
        CREATE INDEX IF NOT EXISTS ix_cartographer_binding_target
            ON cartographer_object_bindings(world_id, target_type, target_id);
        CREATE INDEX IF NOT EXISTS ix_cartographer_binding_object
            ON cartographer_object_bindings(world_id, project_id, floor_id, object_id);",
    ).map_err(|e| e.to_string())?;
    Ok(before == 0)
}

pub(crate) fn ensure_cartographer_publications(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_publications'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_publications (
            world_id INTEGER NOT NULL,
            project_id TEXT NOT NULL,
            revision INTEGER NOT NULL,
            manifest_hash TEXT NOT NULL,
            manifest_json TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY(world_id, project_id, revision)
        );
        CREATE INDEX IF NOT EXISTS ix_cartographer_publications_status
            ON cartographer_publications(world_id, project_id, status, updated_at);",
    )
    .map_err(|e| e.to_string())?;
    Ok(before == 0)
}

pub(crate) fn ensure_cartographer_scene_instances(
    db: &rusqlite::Connection,
) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_scene_instances'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_scene_instances (
            instance_id TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER NOT NULL,
            project_id TEXT NOT NULL,
            revision INTEGER NOT NULL,
            floor_id TEXT,
            schematic_id INTEGER,
            parent_project_id TEXT,
            parent_floor_id TEXT,
            anchor_object_id TEXT,
            state_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_cartographer_scene_instances_world
            ON cartographer_scene_instances(world_id, project_id, floor_id);",
    )
    .map_err(|e| e.to_string())?;
    for (column, definition) in [
        ("parent_project_id", "TEXT"),
        ("parent_floor_id", "TEXT"),
        ("anchor_object_id", "TEXT"),
    ] {
        let found = db
            .prepare("PRAGMA table_info(cartographer_scene_instances)")
            .ok()
            .and_then(|mut st| {
                st.query_map([], |r| r.get::<_, String>(1))
                    .ok()
                    .map(|rows| rows.flatten().any(|name| name == column))
            })
            .unwrap_or(false);
        if !found {
            db.execute_batch(&format!(
                "ALTER TABLE cartographer_scene_instances ADD COLUMN {column} {definition}"
            ))
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(before == 0)
}

pub(crate) fn ensure_cartographer_discoveries(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_discoveries'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_discoveries (
            world_id INTEGER NOT NULL,
            instance_id TEXT NOT NULL,
            audience_key TEXT NOT NULL,
            object_id TEXT NOT NULL,
            discovered_at INTEGER NOT NULL,
            PRIMARY KEY(world_id, instance_id, audience_key, object_id)
        );
        CREATE INDEX IF NOT EXISTS ix_cartographer_discoveries_audience
            ON cartographer_discoveries(world_id, instance_id, audience_key);",
    )
    .map_err(|e| e.to_string())?;
    Ok(before == 0)
}

/// The tables of the world-theme feature (docs/WORLD_THEMES_PLAN.md). Safe to call at any time.
pub fn ensure_theme_tables(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'world_theme_report'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS world_theme_report (
            world_id INTEGER PRIMARY KEY NOT NULL,
            user_id INTEGER,
            created_at INTEGER NOT NULL,
            applied INTEGER NOT NULL DEFAULT 0,
            summary TEXT NOT NULL DEFAULT '',
            notes_json TEXT NOT NULL DEFAULT '[]'
        );
        CREATE TABLE IF NOT EXISTS world_theme_assets (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            name TEXT NOT NULL DEFAULT '',
            kind TEXT NOT NULL,
            ext TEXT NOT NULL,
            bytes INTEGER NOT NULL DEFAULT 0,
            width INTEGER,
            height INTEGER,
            font_family TEXT,
            has_cyrillic INTEGER,
            created_at INTEGER NOT NULL,
            UNIQUE (world_id, sha256)
        );
        CREATE INDEX IF NOT EXISTS ix_world_theme_assets_world ON world_theme_assets(world_id);
        CREATE TABLE IF NOT EXISTS world_theme_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            created_at INTEGER NOT NULL,
            user_id INTEGER,
            label TEXT NOT NULL DEFAULT '',
            theme_json TEXT,
            accent TEXT
        );
        CREATE INDEX IF NOT EXISTS ix_world_theme_history_world ON world_theme_history(world_id, id);
        CREATE TABLE IF NOT EXISTS world_theme_drafts (
            world_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            theme_json TEXT NOT NULL,
            accent TEXT,
            base_hash TEXT NOT NULL DEFAULT '',
            updated_at INTEGER NOT NULL,
            summary TEXT NOT NULL DEFAULT '',
            notes_json TEXT NOT NULL DEFAULT '[]',
            PRIMARY KEY (world_id, user_id)
        );",
    )
    .map_err(|e| e.to_string())?;
    // TH-25: the files the editor's draft has used, so that undo can bring one back
    let has_shelf: bool = db
        .query_row("SELECT SUM(name = 'shelf_json') > 0 FROM pragma_table_info('world_theme_drafts')", [], |r| r.get::<_, i64>(0))
        .map(|n| n > 0)
        .map_err(|e| e.to_string())?;
    if !has_shelf {
        db.execute_batch("ALTER TABLE world_theme_drafts ADD COLUMN shelf_json TEXT;").map_err(|e| e.to_string())?;
    }
    // TH-22: the mood that is on
    let has_mood: bool = db
        .query_row("SELECT COUNT(*) = 0 OR SUM(name = 'theme_mood') > 0 FROM pragma_table_info('worlds')", [], |r| r.get::<_, i64>(0))
        .map(|n| n > 0)
        .map_err(|e| e.to_string())?;
    if !has_mood {
        db.execute_batch("ALTER TABLE worlds ADD COLUMN theme_mood TEXT;").map_err(|e| e.to_string())?;
    }
    // TH-17 e: the column a database made before it lacks; the oldest saved look without a theme of each world becomes the pinned one
    let pinned: i64 = db
        .query_row("SELECT COUNT(*) FROM pragma_table_info('world_theme_history') WHERE name = 'pinned'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if pinned == 0 {
        db.execute_batch(
            "ALTER TABLE world_theme_history ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
             UPDATE world_theme_history SET pinned = 1 WHERE id IN (SELECT MIN(id) FROM world_theme_history WHERE COALESCE(theme_json, '') = '' GROUP BY world_id);",
        )
        .map_err(|e| e.to_string())?;
    }
    // TH-06: the light and dark ends of an asset
    let measured: i64 = db
        .query_row("SELECT COUNT(*) FROM pragma_table_info('world_theme_assets') WHERE name = 'lum_lo'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if measured == 0 {
        db.execute_batch(
            "ALTER TABLE world_theme_assets ADD COLUMN lum_lo REAL;
             ALTER TABLE world_theme_assets ADD COLUMN lum_hi REAL;
             ALTER TABLE world_theme_assets ADD COLUMN opaque INTEGER;",
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(before == 0)
}

pub(crate) fn ensure_cartographer_regions(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_regions'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_regions (
            region_id TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER NOT NULL,
            project_id TEXT NOT NULL,
            floor_id TEXT,
            behavior TEXT NOT NULL,
            config_json TEXT NOT NULL DEFAULT '{}',
            revision INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_cartographer_regions_world
            ON cartographer_regions(world_id, project_id, floor_id);",
    )
    .map_err(|e| e.to_string())?;
    Ok(before == 0)
}

pub(crate) fn ensure_cartographer_interactables(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_interactables'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_interactables (
            prop_id TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER NOT NULL,
            project_id TEXT NOT NULL,
            floor_id TEXT,
            kind TEXT NOT NULL,
            target_entity_id INTEGER,
            state_json TEXT NOT NULL DEFAULT '{}',
            revision INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_cartographer_interactables_world
            ON cartographer_interactables(world_id, project_id, floor_id);",
    )
    .map_err(|e| e.to_string())?;
    Ok(before == 0)
}

pub(crate) fn ensure_cartographer_encounter_instances(
    db: &rusqlite::Connection,
) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'cartographer_encounter_instances'",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cartographer_encounter_instances (
            encounter_id TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER NOT NULL,
            project_id TEXT NOT NULL,
            floor_id TEXT,
            source_template_id TEXT,
            combat_session_id INTEGER,
            state_json TEXT NOT NULL DEFAULT '{}',
            revision INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_cartographer_encounter_instances_world
            ON cartographer_encounter_instances(world_id, project_id, floor_id);",
    )
    .map_err(|e| e.to_string())?;
    Ok(before == 0)
}

pub(crate) fn ensure_scene_rev(db: &rusqlite::Connection) -> Result<bool, String> {
    let exists: bool = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schematics'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )
        .unwrap_or(false);
    if !exists {
        return Ok(false);
    }
    let mut st = db
        .prepare("PRAGMA table_info(schematics)")
        .map_err(|e| e.to_string())?;
    let found = st
        .query_map([], |r| r.get::<_, String>(1))
        .ok()
        .map(|rows| rows.flatten().any(|c| c == "scene_rev"))
        .unwrap_or(false);
    if found {
        return Ok(false);
    }
    db.execute_batch("ALTER TABLE schematics ADD COLUMN scene_rev INTEGER NOT NULL DEFAULT 0")
        .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Location <-> map links (`entity_maps`).
pub(crate) fn ensure_entity_map_links(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='entity_map_links'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS entity_map_links (
            world_id INTEGER NOT NULL,
            entity_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            ref TEXT NOT NULL,
            floor_id TEXT NOT NULL DEFAULT '',
            label TEXT NOT NULL DEFAULT '',
            visible INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (entity_id, kind, ref, floor_id)
        );
        CREATE INDEX IF NOT EXISTS ix_entity_map_links_ref ON entity_map_links(world_id, kind, ref);",
    ).map_err(|e| e.to_string())?;
    Ok(before == 0)
}

/// The Media tab's own filing: a folder and tags for each picture / clip kept on an entity (`entity_media_meta`), and the Session Room's items.
pub(crate) fn ensure_entity_media_meta(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name = 'entity_media_meta'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS nd_prefs (key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '');
        CREATE TABLE IF NOT EXISTS entity_media_meta (
            entity_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            ref TEXT NOT NULL,
            folder TEXT NOT NULL DEFAULT '',
            tags TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (entity_id, kind, ref)
        );",
    ).map_err(|e| e.to_string())?;
    Ok(before == 0)
}

/// World Workbench source/evidence records for AI projects.
pub(crate) fn ensure_world_workbench(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='ai_project_sources'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_project_sources (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            ref TEXT NOT NULL DEFAULT '',
            title TEXT NOT NULL DEFAULT '',
            excerpt TEXT NOT NULL DEFAULT '',
            snapshot_json TEXT NOT NULL DEFAULT '{}',
            included INTEGER NOT NULL DEFAULT 1,
            pinned INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'live',
            sort INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_project_sources_project ON ai_project_sources(project_id, included, pinned, sort);
        CREATE TABLE IF NOT EXISTS ai_style_guides (
            world_id INTEGER PRIMARY KEY,
            data_json TEXT NOT NULL DEFAULT '',
            pending_json TEXT NOT NULL DEFAULT '',
            writing_on INTEGER NOT NULL DEFAULT 0,
            image_on INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS ai_image_guides (
            id TEXT PRIMARY KEY,
            data_json TEXT NOT NULL,
            base_hash TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS ai_project_changes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            operation_id TEXT NOT NULL DEFAULT '',
            kind TEXT NOT NULL,
            action TEXT NOT NULL DEFAULT 'create',
            ref TEXT NOT NULL DEFAULT '',
            title TEXT NOT NULL DEFAULT '',
            payload_json TEXT NOT NULL DEFAULT '{}',
            before_json TEXT NOT NULL DEFAULT '{}',
            result_ref TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'draft',
            error TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE UNIQUE INDEX IF NOT EXISTS ux_ai_project_changes_operation ON ai_project_changes(project_id, operation_id) WHERE operation_id <> '';
        CREATE INDEX IF NOT EXISTS ix_ai_project_changes_project ON ai_project_changes(project_id, status, id);
        CREATE TABLE IF NOT EXISTS ai_entity_drafts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            created_by INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'open',
            step TEXT NOT NULL DEFAULT 'idea',
            idea TEXT NOT NULL DEFAULT '',
            fields_json TEXT NOT NULL DEFAULT '{}',
            ask_json TEXT NOT NULL DEFAULT '{}',
            ideas_json TEXT NOT NULL DEFAULT '{}',
            offers_json TEXT NOT NULL DEFAULT '{}',
            undo_json TEXT NOT NULL DEFAULT '{}',
            run_json TEXT NOT NULL DEFAULT '{}',
            change_id INTEGER NOT NULL DEFAULT 0,
            entity_id INTEGER NOT NULL DEFAULT 0,
            creates INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0,
            target_id INTEGER NOT NULL DEFAULT 0,
            edit_json TEXT NOT NULL DEFAULT '{}',
            primary_json TEXT NOT NULL DEFAULT '',
            look TEXT NOT NULL DEFAULT ''
        );
        CREATE INDEX IF NOT EXISTS ix_ai_entity_drafts_project ON ai_entity_drafts(project_id, status, updated_at);
        CREATE TABLE IF NOT EXISTS ai_project_jobs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            playbook TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'queued',
            plan_json TEXT NOT NULL DEFAULT '[]',
            result_json TEXT NOT NULL DEFAULT '{}',
            error TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_project_jobs_project ON ai_project_jobs(project_id, status, id);
        CREATE TABLE IF NOT EXISTS ai_project_media (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            prompt TEXT NOT NULL DEFAULT '',
            negative_prompt TEXT NOT NULL DEFAULT '',
            source_ref TEXT NOT NULL DEFAULT '',
            file_url TEXT NOT NULL DEFAULT '',
            visible_to_players INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'draft',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_project_media_project ON ai_project_media(project_id, kind, id);
        CREATE TABLE IF NOT EXISTS ai_project_source_chunks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            source_id INTEGER NOT NULL,
            chunk_index INTEGER NOT NULL DEFAULT 0,
            heading TEXT NOT NULL DEFAULT '',
            text TEXT NOT NULL DEFAULT '',
            start_char INTEGER NOT NULL DEFAULT 0,
            end_char INTEGER NOT NULL DEFAULT 0,
            hash TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_project_source_chunks_source ON ai_project_source_chunks(source_id, chunk_index);
        CREATE TABLE IF NOT EXISTS ai_project_artifacts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            body TEXT NOT NULL DEFAULT '',
            citations_json TEXT NOT NULL DEFAULT '[]',
            status TEXT NOT NULL DEFAULT 'draft',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_project_artifacts_project ON ai_project_artifacts(project_id, kind, id);
        CREATE TABLE IF NOT EXISTS ai_project_schedules (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 0,
            mode TEXT NOT NULL DEFAULT 'refresh',
            interval_hours INTEGER NOT NULL DEFAULT 24,
            next_run_at INTEGER NOT NULL DEFAULT 0,
            last_run_at INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0,
            UNIQUE(world_id,project_id)
        );
        CREATE INDEX IF NOT EXISTS ix_ai_project_schedules_due ON ai_project_schedules(enabled,next_run_at);
        CREATE TABLE IF NOT EXISTS ai_project_chats (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            project_id INTEGER NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            messages_json TEXT NOT NULL DEFAULT '[]',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_project_chats_project ON ai_project_chats(project_id, updated_at);
        CREATE TABLE IF NOT EXISTS ai_media_reads (
            world_id INTEGER NOT NULL,
            url TEXT NOT NULL,
            kind TEXT NOT NULL,
            size INTEGER NOT NULL DEFAULT 0,
            mtime INTEGER NOT NULL DEFAULT 0,
            text TEXT NOT NULL DEFAULT '',
            model TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (world_id, url, kind)
        );",
    ).map_err(|e| e.to_string())?;
    crate::world_workbench::ensure_turn_table(db);
    crate::world_workbench::ensure_web_tables(db);
    crate::world_workbench::findings::ensure_tables(db);
    crate::world_workbench::live::ensure_table(db);
    for (table, column, definition) in [
        (
            "ai_project_sources",
            "full_text",
            "TEXT NOT NULL DEFAULT ''",
        ),
        ("ai_project_sources", "hash", "TEXT NOT NULL DEFAULT ''"),
        ("ai_project_changes", "checks_json", "TEXT NOT NULL DEFAULT ''"),
        (
            "ai_project_sources",
            "retrieved_at",
            "INTEGER NOT NULL DEFAULT 0",
        ),
        // scheduled audits: the model reads only when the GM ticked it; who turned the schedule on is checked at every run
        ("ai_project_schedules", "use_model", "INTEGER NOT NULL DEFAULT 0"),
        ("ai_project_schedules", "enabled_by", "INTEGER NOT NULL DEFAULT 0"),
        ("ai_project_schedules", "live_start", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let exists: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name=?2",
                params![table, column],
                |r| r.get(0),
            )
            .unwrap_or(1);
        if exists == 0 {
            db.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            ))
            .map_err(|e| e.to_string())?;
        }
    }
    let instructions_exists: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('ai_projects') WHERE name='instructions_json'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(1);
    if instructions_exists == 0 {
        db.execute_batch(
            "ALTER TABLE ai_projects ADD COLUMN instructions_json TEXT NOT NULL DEFAULT '{}'",
        )
        .map_err(|e| e.to_string())?;
    }
    // the project's own Workbench settings (sampling, script follow-up), kept on the server
    let wb_exists: i64 = db
        .query_row("SELECT COUNT(*) FROM pragma_table_info('ai_projects') WHERE name='wb_settings_json'", [], |r| r.get(0))
        .unwrap_or(1);
    if wb_exists == 0 {
        db.execute_batch("ALTER TABLE ai_projects ADD COLUMN wb_settings_json TEXT NOT NULL DEFAULT '{}'").map_err(|e| e.to_string())?;
    }
    // the entities tagged as primary sources of a chat
    let tagged: i64 = db.query_row("SELECT COUNT(*) FROM pragma_table_info('ai_project_chats') WHERE name='primary_json'", [], |r| r.get(0)).unwrap_or(1);
    if tagged == 0 {
        db.execute_batch("ALTER TABLE ai_project_chats ADD COLUMN primary_json TEXT NOT NULL DEFAULT '[]'").map_err(|e| e.to_string())?;
    }
    // the Entities tab edits existing entities too: drafts made before that say "a new one"
    // (and, since pass 2, the entries tagged on a draft and its own "Look at pictures")
    for (column, definition) in [("target_id", "INTEGER NOT NULL DEFAULT 0"), ("edit_json", "TEXT NOT NULL DEFAULT '{}'"), ("primary_json", "TEXT NOT NULL DEFAULT ''"), ("look", "TEXT NOT NULL DEFAULT ''")] {
        let exists: i64 = db.query_row("SELECT COUNT(*) FROM pragma_table_info('ai_entity_drafts') WHERE name=?1", [column], |r| r.get(0)).unwrap_or(1);
        if exists == 0 {
            db.execute_batch(&format!("ALTER TABLE ai_entity_drafts ADD COLUMN {column} {definition}")).map_err(|e| e.to_string())?;
        }
    }
    Ok(before == 0)
}

/// The Campaign Room: what the GM has pinned for the whole campaign (room 0; older per-session rooms are merged in).
pub(crate) fn ensure_session_room(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name = 'session_room_items'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_room_items (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            game_session_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            ref TEXT NOT NULL DEFAULT '',
            section TEXT NOT NULL DEFAULT '',
            label TEXT NOT NULL DEFAULT '',
            note TEXT NOT NULL DEFAULT '',
            sort INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_session_room_items_session ON session_room_items(game_session_id, section, sort);",
    ).map_err(|e| e.to_string())?;
    // Several campaigns per world: `session_room_items.game_session_id` is now a campaign id (campaigns.id). When the campaigns table is made, the
    // older per-session rooms are first merged into one (a thing pinned in several sessions once; notes always stay), and every world's pins become
    // its "Main campaign".
    let had_campaigns: i64 = db
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name = 'campaigns'", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS campaigns (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            name TEXT NOT NULL DEFAULT 'Main campaign',
            layout TEXT NOT NULL DEFAULT 'board',
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_campaigns_world ON campaigns(world_id);",
    ).map_err(|e| e.to_string())?;
    // `campaigns.session_id`: the game session this campaign runs tonight (NULL = the world's newest session). `session_room_items.log_session_id`: set on
    // the play-log note of that session. Both additive and nullable; an older binary ignores them.
    for (table, column) in [("campaigns", "session_id"), ("session_room_items", "log_session_id")] {
        let has: i64 = db
            .query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = '{column}'"), [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if has == 0 {
            db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER")).map_err(|e| e.to_string())?;
        }
    }
    if had_campaigns == 0 {
        db.execute_batch(
            "DELETE FROM session_room_items WHERE game_session_id > 0 AND kind <> 'note' AND (
                EXISTS (SELECT 1 FROM session_room_items c WHERE c.game_session_id = 0 AND c.world_id = session_room_items.world_id AND c.kind = session_room_items.kind AND c.ref = session_room_items.ref)
                OR id > (SELECT MIN(o.id) FROM session_room_items o WHERE o.game_session_id > 0 AND o.world_id = session_room_items.world_id AND o.kind = session_room_items.kind AND o.ref = session_room_items.ref));
             UPDATE session_room_items SET game_session_id = 0, sort = sort + 100000 + id WHERE game_session_id > 0;
             INSERT INTO campaigns (world_id, name, layout, created_at) SELECT DISTINCT world_id, 'Main campaign', 'board', 0 FROM session_room_items;
             UPDATE session_room_items SET game_session_id = (SELECT MIN(c.id) FROM campaigns c WHERE c.world_id = session_room_items.world_id);",
        ).map_err(|e| e.to_string())?;
    }
    Ok(before == 0)
}

/// Map events (`map_events`): the GM's scripts, the flags they set on a map, and the open conversations.
pub(crate) fn ensure_map_events(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('map_events','map_event_flags','map_event_sessions','map_event_touch','map_event_log')",
        [], |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS map_events (
            schematic_id INTEGER NOT NULL,
            element_id TEXT NOT NULL,
            world_id INTEGER NOT NULL,
            trigger TEXT NOT NULL DEFAULT 'action',
            script TEXT NOT NULL DEFAULT '',
            program_json TEXT NOT NULL DEFAULT '{}',
            revision INTEGER NOT NULL DEFAULT 1,
            updated_at INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (schematic_id, element_id)
        );
        CREATE TABLE IF NOT EXISTS map_event_flags (
            schematic_id INTEGER NOT NULL,
            world_id INTEGER NOT NULL,
            flag TEXT NOT NULL,
            value INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (schematic_id, flag)
        );
        CREATE TABLE IF NOT EXISTS map_event_sessions (
            id TEXT PRIMARY KEY NOT NULL,
            world_id INTEGER NOT NULL,
            schematic_id INTEGER NOT NULL,
            element_id TEXT NOT NULL,
            user_id INTEGER NOT NULL,
            character_id INTEGER,
            revision INTEGER NOT NULL DEFAULT 1,
            page INTEGER NOT NULL DEFAULT 0,
            pc INTEGER NOT NULL DEFAULT 0,
            seq INTEGER NOT NULL DEFAULT 1,
            last_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_map_event_sessions_scene ON map_event_sessions(schematic_id, element_id);
        CREATE TABLE IF NOT EXISTS map_event_touch (
            schematic_id INTEGER NOT NULL,
            element_id TEXT NOT NULL,
            character_id INTEGER NOT NULL,
            inside INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (schematic_id, element_id, character_id)
        );
        CREATE TABLE IF NOT EXISTS map_event_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            schematic_id INTEGER NOT NULL,
            element_id TEXT NOT NULL,
            user_id INTEGER,
            character_id INTEGER,
            text TEXT NOT NULL,
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_map_event_log_scene ON map_event_log(schematic_id, id);",
    ).map_err(|e| e.to_string())?;
    Ok(before < 5)
}

pub(crate) fn ensure_schematic_physics(db: &rusqlite::Connection) -> Result<bool, String> {
    let exists: bool = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schematics'",
            [],
            |r| r.get::<_, i64>(0).map(|n| n > 0),
        )
        .unwrap_or(false);
    if !exists {
        return Ok(false);
    }
    let mut st = db
        .prepare("PRAGMA table_info(schematics)")
        .map_err(|e| e.to_string())?;
    let found = st
        .query_map([], |r| r.get::<_, String>(1))
        .ok()
        .map(|rows| rows.flatten().any(|column| column == "physics_json"))
        .unwrap_or(false);
    if found {
        return Ok(false);
    }
    db.execute_batch("ALTER TABLE schematics ADD COLUMN physics_json TEXT")
        .map_err(|e| e.to_string())?;
    Ok(true)
}

pub(crate) fn ensure_schematic_interactions(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schematic_interactions'",
        [],
        |r| r.get(0),
    ).map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS schematic_interactions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            schematic_id INTEGER NOT NULL,
            actor_user_id INTEGER NOT NULL,
            operation_id TEXT NOT NULL,
            action TEXT NOT NULL,
            target_kind TEXT NOT NULL,
            target_id TEXT NOT NULL,
            scene_rev INTEGER NOT NULL DEFAULT 0,
            combat_rev INTEGER NOT NULL DEFAULT 0,
            http_status INTEGER NOT NULL DEFAULT 200,
            success INTEGER NOT NULL DEFAULT 1,
            status TEXT NOT NULL DEFAULT 'ok',
            request_json TEXT NOT NULL DEFAULT '{}',
            result_json TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL DEFAULT ''
        );
        CREATE UNIQUE INDEX IF NOT EXISTS ix_schematic_interactions_operation
            ON schematic_interactions(schematic_id, operation_id);
        CREATE INDEX IF NOT EXISTS ix_schematic_interactions_world_scene
            ON schematic_interactions(world_id, schematic_id, id);",
    )
    .map_err(|e| e.to_string())?;

    // An interrupted or older build may have created a partial copy of the audit table.
    // Add only additive columns; never rebuild or discard audit history.
    let mut st = db
        .prepare("PRAGMA table_info(schematic_interactions)")
        .map_err(|e| e.to_string())?;
    let columns: Vec<String> = st
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    drop(st);
    for (column, definition) in [
        ("world_id", "INTEGER NOT NULL DEFAULT 0"),
        ("schematic_id", "INTEGER NOT NULL DEFAULT 0"),
        ("actor_user_id", "INTEGER NOT NULL DEFAULT 0"),
        ("operation_id", "TEXT NOT NULL DEFAULT ''"),
        ("action", "TEXT NOT NULL DEFAULT ''"),
        ("target_kind", "TEXT NOT NULL DEFAULT ''"),
        ("target_id", "TEXT NOT NULL DEFAULT ''"),
        ("scene_rev", "INTEGER NOT NULL DEFAULT 0"),
        ("combat_rev", "INTEGER NOT NULL DEFAULT 0"),
        ("http_status", "INTEGER NOT NULL DEFAULT 200"),
        ("success", "INTEGER NOT NULL DEFAULT 1"),
        ("status", "TEXT NOT NULL DEFAULT 'ok'"),
        ("request_json", "TEXT NOT NULL DEFAULT '{}'"),
        ("result_json", "TEXT NOT NULL DEFAULT '{}'"),
        ("created_at", "TEXT NOT NULL DEFAULT ''"),
    ] {
        if !columns.contains(&column.to_string()) {
            db.execute_batch(&format!(
                "ALTER TABLE schematic_interactions ADD COLUMN {column} {definition}"
            ))
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(before == 0)
}

/// Private player/player and player/GM interaction state.
///
/// The interaction and audience tables hold private bodies and recipients.
/// The audit table deliberately has no body/result columns: it is metadata
/// for GM audit, never P2P text, trade details or secret-dice answers.
pub(crate) fn ensure_direct_interactions(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN (
            'direct_interactions','direct_interaction_audience',
            'direct_interaction_audit','direct_interaction_presence',
            'direct_interaction_queue')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS direct_interactions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            group_id INTEGER,
            kind TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            revision INTEGER NOT NULL DEFAULT 1,
            operation_id TEXT NOT NULL,
            from_user_id INTEGER NOT NULL,
            target_user_id INTEGER,
            party_id INTEGER,
            body_json TEXT NOT NULL DEFAULT '{}',
            payload_hash TEXT NOT NULL DEFAULT '',
            gm_queue INTEGER NOT NULL DEFAULT 0,
            claimed_by_user_id INTEGER,
            created_at TEXT NOT NULL DEFAULT '',
            updated_at TEXT NOT NULL DEFAULT ''
        );
        CREATE UNIQUE INDEX IF NOT EXISTS ux_direct_interactions_world_operation
            ON direct_interactions(world_id, operation_id);
        CREATE INDEX IF NOT EXISTS ix_direct_interactions_world_status
            ON direct_interactions(world_id, status, updated_at);
        CREATE INDEX IF NOT EXISTS ix_direct_interactions_world_group
            ON direct_interactions(world_id, group_id, id);

        CREATE TABLE IF NOT EXISTS direct_interaction_audience (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            interaction_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            role TEXT NOT NULL,
            can_read_body INTEGER NOT NULL DEFAULT 0,
            read_at TEXT,
            created_at TEXT NOT NULL DEFAULT ''
        );
        CREATE UNIQUE INDEX IF NOT EXISTS ux_direct_interaction_audience
            ON direct_interaction_audience(interaction_id, user_id, role);
        CREATE INDEX IF NOT EXISTS ix_direct_interaction_audience_user
            ON direct_interaction_audience(world_id, user_id, interaction_id);

        CREATE TABLE IF NOT EXISTS direct_interaction_audit (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            interaction_id INTEGER NOT NULL,
            actor_user_id INTEGER NOT NULL,
            target_user_id INTEGER,
            kind TEXT NOT NULL,
            action TEXT NOT NULL,
            operation_id TEXT NOT NULL,
            payload_hash TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL,
            http_status INTEGER NOT NULL,
            result_status TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL DEFAULT ''
        );
        CREATE UNIQUE INDEX IF NOT EXISTS ux_direct_interaction_audit_operation
            ON direct_interaction_audit(world_id, operation_id);
        CREATE INDEX IF NOT EXISTS ix_direct_interaction_audit_world
            ON direct_interaction_audit(world_id, id);

        CREATE TABLE IF NOT EXISTS direct_interaction_presence (
            world_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            group_id INTEGER,
            status TEXT NOT NULL DEFAULT 'offline',
            pc_id INTEGER,
            party_id INTEGER,
            revision INTEGER NOT NULL DEFAULT 1,
            last_seen_at TEXT NOT NULL DEFAULT '',
            updated_at TEXT NOT NULL DEFAULT '',
            PRIMARY KEY(world_id, user_id)
        );
        CREATE INDEX IF NOT EXISTS ix_direct_interaction_presence_world_group
            ON direct_interaction_presence(world_id, group_id, status, last_seen_at);

        CREATE TABLE IF NOT EXISTS direct_interaction_queue (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            group_id INTEGER,
            interaction_id INTEGER NOT NULL,
            queued_by_user_id INTEGER NOT NULL,
            gm_user_id INTEGER,
            status TEXT NOT NULL DEFAULT 'queued',
            revision INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT '',
            claimed_at TEXT,
            resolved_at TEXT,
            updated_at TEXT NOT NULL DEFAULT ''
        );
        CREATE UNIQUE INDEX IF NOT EXISTS ux_direct_interaction_queue_interaction
            ON direct_interaction_queue(interaction_id);
        CREATE INDEX IF NOT EXISTS ix_direct_interaction_queue_world_status
            ON direct_interaction_queue(world_id, status, id);",
    )
    .map_err(|e| e.to_string())?;

    // Partial older builds may have one of these tables.  Add columns only;
    // never rebuild or discard private interaction history.
    let tables = [
        (
            "direct_interactions",
            [
                ("world_id", "INTEGER NOT NULL DEFAULT 0"),
                ("group_id", "INTEGER"),
                ("kind", "TEXT NOT NULL DEFAULT ''"),
                ("status", "TEXT NOT NULL DEFAULT 'pending'"),
                ("revision", "INTEGER NOT NULL DEFAULT 1"),
                ("operation_id", "TEXT NOT NULL DEFAULT ''"),
                ("from_user_id", "INTEGER NOT NULL DEFAULT 0"),
                ("target_user_id", "INTEGER"),
                ("party_id", "INTEGER"),
                ("body_json", "TEXT NOT NULL DEFAULT '{}'"),
                ("payload_hash", "TEXT NOT NULL DEFAULT ''"),
                ("gm_queue", "INTEGER NOT NULL DEFAULT 0"),
                ("claimed_by_user_id", "INTEGER"),
                ("created_at", "TEXT NOT NULL DEFAULT ''"),
                ("updated_at", "TEXT NOT NULL DEFAULT ''"),
            ]
            .as_slice(),
        ),
        (
            "direct_interaction_audience",
            [
                ("world_id", "INTEGER NOT NULL DEFAULT 0"),
                ("interaction_id", "INTEGER NOT NULL DEFAULT 0"),
                ("user_id", "INTEGER NOT NULL DEFAULT 0"),
                ("role", "TEXT NOT NULL DEFAULT 'audience'"),
                ("can_read_body", "INTEGER NOT NULL DEFAULT 0"),
                ("read_at", "TEXT"),
                ("created_at", "TEXT NOT NULL DEFAULT ''"),
            ]
            .as_slice(),
        ),
        (
            "direct_interaction_audit",
            [
                ("world_id", "INTEGER NOT NULL DEFAULT 0"),
                ("interaction_id", "INTEGER NOT NULL DEFAULT 0"),
                ("actor_user_id", "INTEGER NOT NULL DEFAULT 0"),
                ("target_user_id", "INTEGER"),
                ("kind", "TEXT NOT NULL DEFAULT ''"),
                ("action", "TEXT NOT NULL DEFAULT ''"),
                ("operation_id", "TEXT NOT NULL DEFAULT ''"),
                ("payload_hash", "TEXT NOT NULL DEFAULT ''"),
                ("status", "TEXT NOT NULL DEFAULT ''"),
                ("http_status", "INTEGER NOT NULL DEFAULT 200"),
                ("result_status", "TEXT NOT NULL DEFAULT ''"),
                ("created_at", "TEXT NOT NULL DEFAULT ''"),
            ]
            .as_slice(),
        ),
        (
            "direct_interaction_presence",
            [
                ("world_id", "INTEGER NOT NULL DEFAULT 0"),
                ("user_id", "INTEGER NOT NULL DEFAULT 0"),
                ("group_id", "INTEGER"),
                ("status", "TEXT NOT NULL DEFAULT 'offline'"),
                ("pc_id", "INTEGER"),
                ("party_id", "INTEGER"),
                ("revision", "INTEGER NOT NULL DEFAULT 1"),
                ("last_seen_at", "TEXT NOT NULL DEFAULT ''"),
                ("updated_at", "TEXT NOT NULL DEFAULT ''"),
            ]
            .as_slice(),
        ),
        (
            "direct_interaction_queue",
            [
                ("world_id", "INTEGER NOT NULL DEFAULT 0"),
                ("group_id", "INTEGER"),
                ("interaction_id", "INTEGER NOT NULL DEFAULT 0"),
                ("queued_by_user_id", "INTEGER NOT NULL DEFAULT 0"),
                ("gm_user_id", "INTEGER"),
                ("status", "TEXT NOT NULL DEFAULT 'queued'"),
                ("revision", "INTEGER NOT NULL DEFAULT 1"),
                ("created_at", "TEXT NOT NULL DEFAULT ''"),
                ("claimed_at", "TEXT"),
                ("resolved_at", "TEXT"),
                ("updated_at", "TEXT NOT NULL DEFAULT ''"),
            ]
            .as_slice(),
        ),
    ];
    for (table, columns) in tables {
        let mut st = db
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|e| e.to_string())?;
        let found: Vec<String> = st
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        drop(st);
        for (column, definition) in columns {
            if !found.contains(&column.to_string()) {
                db.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {column} {definition}"
                ))
                .map_err(|e| e.to_string())?;
            }
        }
    }
    let after: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN (
            'direct_interactions','direct_interaction_audience',
            'direct_interaction_audit','direct_interaction_presence',
            'direct_interaction_queue')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    Ok(before != after)
}

pub(crate) fn ensure_schematic_floors(db: &rusqlite::Connection) -> Result<bool, String> {
    let before: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'schematic_floors'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS schematic_floors (
            schematic_id INTEGER PRIMARY KEY,
            world_id INTEGER NOT NULL,
            group_id TEXT NOT NULL,
            floor_order INTEGER NOT NULL,
            label TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ix_schematic_floors_group
            ON schematic_floors(world_id, group_id, floor_order);",
    )
    .map_err(|e| e.to_string())?;
    Ok(before == 0)
}

/// `_seed` (app/database.py): the starter rows. Every insert is guarded by a check, exactly as Python's is, so a
/// database Python (or a previous boot) already seeded is left alone.
fn seed(db: &rusqlite::Connection, _cfg: &Config) -> Result<(), String> {
    let d = data();
    // world 1
    if !row_exists(db, "worlds", "slug", "neon-dragons") {
        crate::orm::insert(db, "worlds", &[
            ("id", Sql::Integer(1)),
            ("name", Sql::Text("Neon & Dragons".into())),
            ("slug", Sql::Text("neon-dragons".into())),
            ("description", Sql::Text("Cyberpunk-fantasy dystopia where megacorps and eldritch corruption collide.".into())),
            ("accent", Sql::Text("#00f0ff".into())),
        ]).ok_or_else(|| "worlds insert".to_string())?;
    }
    // the bundled HTML schematics
    for (name, slug, desc, html_file) in [
        (
            "City of Hue",
            "city-of-hue",
            "The sprawling neon-soaked City of Hue.",
            "city-of-hue-complete.html",
        ),
        (
            "Hughes Station",
            "hughes-station",
            "Hughes Station schematic.",
            "hughes-station-schematic.html",
        ),
    ] {
        if row_exists(db, "schematics", "slug", slug) {
            continue;
        }
        crate::orm::insert(
            db,
            "schematics",
            &[
                ("world_id", Sql::Integer(1)),
                ("name", Sql::Text(name.into())),
                ("slug", Sql::Text(slug.into())),
                ("description", Sql::Text(desc.into())),
                ("is_html", Sql::Integer(1)),
                ("html_file", Sql::Text(html_file.into())),
            ],
        )
        .ok_or_else(|| format!("schematics insert {slug}"))?;
    }
    // the built-in sheet templates (their field blobs come straight from the dumped seed data)
    let sheets: [(&str, &str, &str, &str, &str); 3] = [
        ("Neon & Dragons — Default", "nd-default",
         "Standard N&D character sheet: 8 stats, HP/Shock/PP/MP, edges, cyberware, conditions, feats.", "nd",
         "seed_nd_default_fields"),
        ("Asterion", "asterion",
         "City of Nine Thousand Shrines — Gods & Mythborn dice-pool system (Spark Shield/Flesh/Ichor, Glory, Domain Reclamation).",
         "custom", "seed_asterion_fields"),
        ("Hunt in the Moonlight", "hunt-in-the-moonlight",
         "Hunter Ledger — moon-corruption hunter game: Health/Stamina/Hunger/Arcane resource tracks, Moon Phase & Color, Hunter's Oath prompts, and gear/rites/mod tables.",
         "custom", "seed_hitm_fields"),
    ];
    for (name, slug, desc, mode, blob) in sheets {
        if row_exists(db, "sheet_templates", "slug", slug) {
            continue;
        }
        let fields = d
            .get(blob)
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("{blob} missing"))?
            .to_string();
        crate::orm::insert(
            db,
            "sheet_templates",
            &[
                ("world_id", Sql::Null),
                ("name", Sql::Text(name.into())),
                ("slug", Sql::Text(slug.into())),
                ("description", Sql::Text(desc.into())),
                ("is_builtin", Sql::Integer(1)),
                ("sheet_mode", Sql::Text(mode.into())),
                ("fields_json", Sql::Text(fields)),
            ],
        )
        .ok_or_else(|| format!("sheet_templates insert {slug}"))?;
    }
    // the built-in entity field templates
    for (name, slug, kind, desc, blob) in [
        ("NPC Details", "npc-details", "character", "Title, age, gender, and alive/dead/missing status for an NPC.", "seed_npc_details_fields"),
        ("Stat Block", "stat-block", "", "Quick combat stats — attack/defense pools, health, armor, speed, abilities. Usable on characters, creatures, or anything else that fights.", "seed_stat_block_fields"),
    ] {
        if row_exists(db, "entity_templates", "slug", slug) {
            continue;
        }
        let fields = d.get(blob).and_then(|v| v.as_str()).ok_or_else(|| format!("{blob} missing"))?.to_string();
        crate::orm::insert(db, "entity_templates", &[
            ("world_id", Sql::Null),
            ("name", Sql::Text(name.into())),
            ("slug", Sql::Text(slug.into())),
            ("kind", if kind.is_empty() { Sql::Null } else { Sql::Text(kind.into()) }),
            ("description", Sql::Text(desc.into())),
            ("is_builtin", Sql::Integer(1)),
            ("fields_json", Sql::Text(fields)),
        ]).ok_or_else(|| format!("entity_templates insert {slug}"))?;
    }
    // the starter tables
    for (name, slug, cat, desc, entries) in [
        (
            "Loot Rarity",
            "loot-rarity",
            "loot",
            "Quick rarity roll for a found item.",
            json!([{"label": "Common", "weight": 50}, {"label": "Uncommon", "weight": 30}, {"label": "Rare", "weight": 15}, {"label": "Legendary", "weight": 5}]),
        ),
        (
            "Random Encounter",
            "random-encounter",
            "encounters",
            "A d20 roll for what the crew runs into.",
            json!([{"label": "Signs of danger ahead (tracks, wreckage, warnings)", "weight": 20}, {"label": "Hostile encounter", "weight": 20}, {"label": "Friendly or neutral encounter", "weight": 15}, {"label": "Rare/notable event", "weight": 5}]),
        ),
    ] {
        if row_exists(db, "random_tables", "slug", slug) {
            continue;
        }
        crate::orm::insert(
            db,
            "random_tables",
            &[
                ("world_id", Sql::Null),
                ("name", Sql::Text(name.into())),
                ("slug", Sql::Text(slug.into())),
                ("category", Sql::Text(cat.into())),
                ("description", Sql::Text(desc.into())),
                ("is_builtin", Sql::Integer(1)),
                ("entries_json", Sql::Text(nd_render::py_dumps(&entries))),
            ],
        )
        .ok_or_else(|| format!("random_tables insert {slug}"))?;
    }
    // the GM account from GM_EMAIL / GM_PASSWORD, when no GM exists yet (an existing non-GM row with that email is
    // left alone, as Python's seeder logs)
    let gm_email = std::env::var("GM_EMAIL")
        .ok()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let gm_password = std::env::var("GM_PASSWORD").ok().filter(|s| !s.is_empty());
    if let (Some(email), Some(password)) = (gm_email, gm_password) {
        let any_gm: bool = db
            .query_row("SELECT 1 FROM users WHERE is_gm = 1 LIMIT 1", [], |r| {
                r.get::<_, i64>(0)
            })
            .map(|_| true)
            .unwrap_or(false);
        if !any_gm {
            let exists: bool = db
                .query_row("SELECT 1 FROM users WHERE email = ?1", [&email], |r| {
                    r.get::<_, i64>(0)
                })
                .map(|_| true)
                .unwrap_or(false);
            if !exists {
                let display = std::env::var("GM_NAME").unwrap_or_else(|_| "GM".into());
                crate::orm::insert(
                    db,
                    "users",
                    &[
                        ("email", Sql::Text(email)),
                        (
                            "password_hash",
                            Sql::Text(crate::account::hash_password_pub(&password)),
                        ),
                        ("display_name", Sql::Text(display)),
                        ("is_gm", Sql::Integer(1)),
                    ],
                )
                .ok_or_else(|| "users insert".to_string())?;
            }
        }
    }
    Ok(())
}

fn row_exists(db: &rusqlite::Connection, table: &str, col: &str, val: &str) -> bool {
    db.query_row(
        &format!("SELECT 1 FROM {table} WHERE {col} = ?1 LIMIT 1"),
        [val],
        |r| r.get::<_, i64>(0),
    )
    .map(|_| true)
    .unwrap_or(false)
}

/// The boot: outside a transaction on purpose (SQLite's transactional DDL makes each statement safe, and a mixed
/// schema+data transaction over 250 statements is where the failure modes live). Runs once per process.
/// The top-level comma-separated pieces of a CREATE TABLE body (commas inside VARCHAR(256) and the like stay put)
fn split_top(body: &str) -> Vec<String> {
    let (mut out, mut depth, mut cur) = (vec![], 0i32, String::new());
    for ch in body.chars() {
        match ch {
            '(' => {
                depth += 1;
                cur.push(ch)
            }
            ')' => {
                depth -= 1;
                cur.push(ch)
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|s| s.trim().to_string()).collect()
}

/// `DEFAULT <literal>` for a model column that has a plain default (Python's `_render_default`): none for a callable (`__utcnow__`)
fn default_clause(table: &str, col: &str) -> String {
    match data()
        .get("column_defaults")
        .and_then(|d| d.get(table))
        .and_then(|t| t.get(col))
        .and_then(|c| c.get("default"))
    {
        Some(Value::Bool(b)) => format!(" DEFAULT {}", *b as i64),
        Some(Value::Number(n)) => format!(" DEFAULT {n}"),
        Some(Value::String(s)) if s != "__utcnow__" => {
            format!(" DEFAULT '{}'", s.replace('\'', "''"))
        }
        _ => String::new(),
    }
}

/// What `create_all` + `_migrate` + `_heal_table_from_model` do to a database that is already there, for the additive part: a table the
/// schema snapshot has and the file lacks is created, a column it lacks is added (nullable, with the model's plain default, as
/// `_columns_from_model` renders it), and the indexes / triggers it lacks are created. Rebuilds of tables whose NOT NULL flags drifted and
/// the one-time data fixes of `_migrate` are not repeated here: they ran when the Python release that preceded the switch last booted.
/// Returns what it changed (for the log).
pub(crate) fn heal_schema(db: &rusqlite::Connection) -> Result<Vec<String>, String> {
    let stmts = data()
        .get("schema_sql")
        .and_then(|v| v.as_array())
        .ok_or("schema_sql missing")?;
    let have = |kind: &str, name: &str| -> bool {
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = ?1 AND name = ?2",
            [kind, name],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
            > 0
    };
    let mut done = vec![];
    for st in stmts.iter().filter_map(|s| s.as_str()) {
        let head: Vec<&str> = st.split_whitespace().take(5).collect();
        let upper: Vec<String> = head.iter().map(|w| w.to_ascii_uppercase()).collect();
        let name_at = |i: usize| {
            head.get(i)
                .map(|n| {
                    n.trim_matches(|c| c == '"' || c == '`' || c == '(')
                        .to_string()
                })
                .unwrap_or_default()
        };
        if upper.starts_with(&["CREATE".into(), "TABLE".into()]) {
            let table = name_at(2);
            if !have("table", &table) {
                db.execute_batch(st)
                    .map_err(|e| format!("create table {table}: {e}"))?;
                done.push(format!("created table {table}"));
                continue;
            }
            let (Some(open), Some(close)) = (st.find('('), st.rfind(')')) else {
                continue;
            };
            let existing: Vec<String> = {
                let mut q = db
                    .prepare_cached(&format!("PRAGMA table_info({table})"))
                    .map_err(|e| e.to_string())?;
                let rows = q
                    .query_map([], |r| r.get::<_, String>(1))
                    .map_err(|e| e.to_string())?;
                rows.filter_map(|r| r.ok()).collect()
            };
            for item in split_top(&st[open + 1..close]) {
                let first = item
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if matches!(
                    first.as_str(),
                    "PRIMARY" | "FOREIGN" | "UNIQUE" | "CHECK" | "CONSTRAINT" | ""
                ) {
                    continue;
                }
                let col = item
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_matches(|c| c == '"' || c == '`')
                    .to_string();
                if existing.iter().any(|c| *c == col)
                    || item.to_ascii_uppercase().contains("PRIMARY KEY")
                {
                    continue;
                }
                let ty = item[item.find(char::is_whitespace).unwrap_or(item.len())..].trim();
                let ty = ty.replace(" NOT NULL", "").replace("NOT NULL", "");
                db.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {col} {}{}",
                    ty.trim(),
                    default_clause(&table, &col)
                ))
                .map_err(|e| format!("add column {table}.{col}: {e}"))?;
                done.push(format!("added column {table}.{col}"));
            }
        } else if upper.first().map(String::as_str) == Some("CREATE")
            && (upper.get(1).map(String::as_str) == Some("INDEX")
                || (upper.get(1).map(String::as_str) == Some("UNIQUE")
                    && upper.get(2).map(String::as_str) == Some("INDEX")))
        {
            let name = name_at(if upper[1] == "INDEX" { 2 } else { 3 });
            if !have("index", &name) {
                db.execute_batch(st)
                    .map_err(|e| format!("create index {name}: {e}"))?;
                done.push(format!("created index {name}"));
            }
        } else if upper.starts_with(&["CREATE".into(), "TRIGGER".into()]) {
            let name = name_at(2);
            if !have("trigger", &name) {
                db.execute_batch(st)
                    .map_err(|e| format!("create trigger {name}: {e}"))?;
                done.push(format!("created trigger {name}"));
            }
        }
    }
    // after the statements, so a database made from the snapshot (which has no `scene_rev` in `schematics`) gets the column in this pass and a second pass has nothing to do
    match ensure_scene_rev(db) {
        Ok(true) => done.push("added column schematics.scene_rev".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_schematic_physics(db) {
        Ok(true) => done.push("added column schematics.physics_json".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_schematic_floors(db) {
        Ok(true) => done.push("created table schematic_floors".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_schematic_interactions(db) {
        Ok(true) => done.push("created table schematic_interactions".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_direct_interactions(db) {
        Ok(true) => done.push("created private direct interaction tables".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_entity_map_links(db) {
        Ok(true) => done.push("created table entity_map_links".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_entity_media_meta(db) {
        Ok(true) => done.push("created table entity_media_meta".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_session_room(db) {
        Ok(true) => done.push("created table session_room_items".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_map_events(db) {
        Ok(true) => done.push("created map event tables".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_links(db) {
        Ok(true) => done.push("created table cartographer_links".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_object_bindings(db) {
        Ok(true) => done.push("created table cartographer_object_bindings".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_publications(db) {
        Ok(true) => done.push("created table cartographer_publications".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_scene_instances(db) {
        Ok(true) => done.push("created table cartographer_scene_instances".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_discoveries(db) {
        Ok(true) => done.push("created table cartographer_discoveries".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    crate::upload_access::ensure_table(db).map_err(|e| e.to_string())?;
    if ensure_text_spill(db)? {
        done.push("added worlds.text_spill".into());
    }
    if ensure_table_views(db)? {
        done.push("added worlds.table_views_json".into());
    }
    match ensure_theme_tables(db) {
        Ok(true) => done.push("created table world_theme_report".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_regions(db) {
        Ok(true) => done.push("created table cartographer_regions".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_interactables(db) {
        Ok(true) => done.push("created table cartographer_interactables".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_encounter_instances(db) {
        Ok(true) => done.push("created table cartographer_encounter_instances".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_playable(db) {
        Ok(true) => done.push("created table cartographer_playable".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    match ensure_cartographer_update_runs(db) {
        Ok(true) => done.push("created table cartographer_update_runs".into()),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    Ok(done)
}

/// `_seed_bundled_maps` (app/main.py): copy any bundled map (assets/maps/*.json) into the data folder's maps directory when it isn't there yet -
/// never overwrites, so it is safe on every start. The bundle's folder is ND_BUNDLED_MAPS_DIR (default /app/assets/maps).
pub fn seed_bundled_maps(cfg: &Config) {
    let src = std::env::var("ND_BUNDLED_MAPS_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/app/assets/maps".into());
    let Ok(rd) = std::fs::read_dir(&src) else {
        return;
    };
    let Some(dest_dir) = cfg.db_path.parent().map(|p| p.join("maps")) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dest_dir);
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().map_or(false, |x| x == "json") && path.is_file() {
            if let Some(name) = path.file_name() {
                let dest = dest_dir.join(name);
                if !dest.exists() {
                    let _ = std::fs::copy(&path, &dest);
                }
            }
        }
    }
}

pub fn init_db(cfg: &Config) {
    boot(cfg, true);
}

/// [`init_db`] without the thumbnail work, which writes into the static folders: for a run on a temporary copy (the benchmark)
pub(crate) fn init_db_without_thumbnails(cfg: &Config) {
    boot(cfg, false);
}

fn boot(cfg: &Config, thumbnails: bool) {
    seed_bundled_maps(cfg);
    if !crate::config::python_free() {
        // next to the Python app its own boot makes (and heals) the schema; two processes running DDL against one new file at the same time
        // end in "database is locked" for one of them
        return;
    }
    crate::restore::apply_staged(cfg);
    if thumbnails {
        crate::imaging::serve_thumbnail_requests(cfg);
        crate::imaging::warm_thumbnails(cfg);
    }
    if !needs_boot(cfg) {
        // the additive schema heal is for a container with no Python in it (ND_PYTHON_FREE=1): next to a Python app both would run DDL against
        // the same file at boot, and Python's own create_all / _migrate already does this work
        if !matches!(
            std::env::var("ND_PYTHON_FREE")
                .unwrap_or_default()
                .trim()
                .to_lowercase()
                .as_str(),
            "1" | "true" | "yes" | "on"
        ) {
            return;
        }
        let build = std::env::var("ND_BUILD").unwrap_or_default().trim().to_string();
        let pre_upgrade_snapshot_taken = pre_upgrade_snapshot(cfg, &build);
        if let Some(db) = crate::writes::open(cfg) {
            match db
                .execute_batch("BEGIN")
                .map_err(|e| e.to_string())
                .and_then(|_| heal_schema(&db))
                .and_then(|done| ensure_hot_indexes(&db).map(|_| done))
            {
                Ok(done) => {
                    let _ = db.execute_batch("COMMIT");
                    if pre_upgrade_snapshot_taken {
                        if let Some(dir) = cfg.db_path.parent() {
                            let _ = std::fs::write(dir.join(".nd-last-build"), &build);
                        }
                    }
                    if !done.is_empty() {
                        eprintln!("nd-gateway: database heal: {}", done.join(", "));
                    }
                }
                Err(e) => {
                    let _ = db.execute_batch("ROLLBACK");
                    eprintln!("nd-gateway: database heal failed ({e}); left as it was");
                }
            }
        }
        return;
    }
    // the file may not exist yet (writes::open won't create it — neither does Python's engine on connect, its
    // create_all does): an empty file is the same starting point Python's first boot has
    if !cfg.db_path.exists() {
        if let Some(parent) = cfg.db_path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        if let Ok(c) = rusqlite::Connection::open(&cfg.db_path) {
            let _ = c.close();
        }
    }
    let Some(db) = crate::writes::open(cfg) else {
        return;
    };
    if run_schema(&db).is_none() {
        eprintln!("nd-gateway: database boot: the schema snapshot failed; Python (if running) will make the schema");
        return;
    }
    if let Err(e) = seed(&db, cfg) {
        eprintln!("nd-gateway: database boot: seeding failed at {e} (the schema is in place)");
        return;
    }
    // a new install stores new pictures without loss (an existing database keeps what it has: see the offer on the Settings page)
    let _ = crate::layout::app_settings_row_pub(&db);
    let _ = db.execute("UPDATE app_settings SET static_format = 'lossless'", []);
    eprintln!(
        "nd-gateway: booted a fresh database (schema + seed rows) at {}",
        cfg.db_path.display()
    );
}

/// Before the schema heal of a new build: a verified `VACUUM INTO` copy in `<db dir>/pre-upgrade/`, newest 3 kept.
/// Returns whether the build marker may be written after a successful heal (no snapshot is needed when the build is unchanged).
fn pre_upgrade_snapshot(cfg: &Config, build: &str) -> bool {
    let Some(dir) = cfg.db_path.parent() else { return false };
    if build.is_empty() {
        return false;
    }
    let marker = dir.join(".nd-last-build");
    let old = std::fs::read_to_string(&marker).unwrap_or_default().trim().to_string();
    if old == build {
        return false;
    }
    let snaps = dir.join("pre-upgrade");
    let size = std::fs::metadata(&cfg.db_path).map(|m| m.len()).unwrap_or(0);
    let _ = std::fs::create_dir_all(&snaps);
    let tight = crate::disk::free_bytes(crate::disk::existing_dir(&snaps)).map_or(false, |f| f < size.saturating_mul(2));
    if tight {
        eprintln!("nd-gateway: pre-upgrade snapshot skipped: not enough free disk space");
        return true;
    }
    let now = unix_now();
    let (y, m, d) = civil_from_days(now.div_euclid(86400) as i64);
    let rem = now.rem_euclid(86400);
    let clean = |t: &str| -> String { t.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).take(40).collect() };
    let old_label = if old.is_empty() { "unknown".to_string() } else { clean(&old) };
    let stamp = format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60);
    // a same-second snapshot gets the next number, so the names keep sorting oldest to newest
    let same_second = std::fs::read_dir(&snaps)
        .map(|rd| rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&format!("world-{stamp}-"))).count())
        .unwrap_or(0);
    let dest = snaps.join(format!("world-{stamp}-{same_second:02}-{old_label}.db"));
    match verified_snapshot(&cfg.db_path, &dest) {
        Ok(bytes) => {
            eprintln!("nd-gateway: pre-upgrade snapshot {} ({bytes} bytes)", dest.display());
            prune_snapshots(&snaps, "world-", 3);
        }
        Err(e) => eprintln!("nd-gateway: pre-upgrade snapshot failed: {e}"),
    }
    true
}

/// The boot sweeps (each engine's `sweep_interrupted_jobs`): any job still mid-flight when the process last stopped
/// uncleanly has no background task in THIS one, so it's marked "interrupted" — the same status a clean shutdown
/// leaves a paused job in. Python's resume_interrupted_jobs re-runs them through its engines; the gateway's own audio
/// runner resumes its audio jobs the same way below.
/// the civil date of a days-since-epoch count (Howard Hinnant's civil_from_days)
pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// The live recording's segment table (idempotent): see `live_segments.rs`
pub fn ensure_live_segments(db: &rusqlite::Connection) -> bool {
    crate::live_segments::ensure_tables(db)
}

pub fn sweep_interrupted(cfg: &Config) {
    let Some(db) = crate::writes::open(cfg) else {
        return;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| {
            let secs = d.as_secs();
            let days = secs.div_euclid(86400) as i64;
            let rem = secs.rem_euclid(86400);
            let (y, m, d) = civil_from_days(days);
            Some(format!(
                "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.000000",
                rem / 3600,
                rem % 3600 / 60,
                rem % 60
            ))
        });
    let Some(stamp) = now else { return };
    let note = |cur: Option<i64>, total: Option<i64>| -> String {
        match (cur, total) {
            (Some(c), Some(t)) if c > 0 && t > 0 => format!(
                "Paused by a server restart at part {c} of {t} — the work so far is saved; it will resume automatically, or use ▶ Resume."),
            _ => "Paused by a server restart — the work so far is saved; it will resume automatically, or use ▶ Resume.".to_string(),
        }
    };
    // (table, in-progress statuses, note text, with_chunks) — each engine's own sweep fields: audio_jobs carries
    // chunk progress and a finished_at stamp; the others have their own note and no finished_at column
    let engines: [(&str, &[&str], &str, bool); 5] = [
        (
            "audio_jobs",
            &["pending", "transcribing", "summarizing"],
            "",
            true,
        ),
        (
            "image_jobs",
            &["pending", "generating"],
            "Paused by a server restart — it will restart automatically from the same request.",
            false,
        ),
        (
            "chat_jobs",
            &["pending", "generating"],
            "Paused by a server restart — it will restart automatically from the same request.",
            false,
        ),
        (
            "video_jobs",
            &["pending", "generating", "fetching"],
            "Paused by a server restart — it will restart automatically from the same request.",
            false,
        ),
        (
            "media_rename_runs",
            &["running"],
            "Paused by a server restart — it will resume automatically from the same items.",
            false,
        ),
    ];
    for (table, statuses, plain_note, has_chunks) in engines {
        let in_list: Vec<String> = statuses.iter().map(|s| format!("'{s}'")).collect();
        let sql = if has_chunks {
            format!(
                "SELECT id, chunk_current, chunk_total FROM {table} WHERE status IN ({})",
                in_list.join(", ")
            )
        } else {
            format!(
                "SELECT id, NULL, NULL FROM {table} WHERE status IN ({})",
                in_list.join(", ")
            )
        };
        let Ok(mut st) = db.prepare_cached(&sql) else {
            continue;
        };
        let rows: Vec<(i64, Option<i64>, Option<i64>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .ok()
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default();
        drop(st);
        let rows_len = rows.len();
        if rows_len == 0 {
            continue;
        }
        for (id, cur, total) in rows {
            let error_text = if has_chunks {
                note(cur, total)
            } else {
                plain_note.to_string()
            };
            let mut set = vec![
                ("status", Sql::Text("interrupted".into())),
                ("error", Sql::Text(error_text)),
            ];
            if has_chunks {
                set.push(("finished_at", Sql::Text(stamp.clone())));
            }
            crate::orm::update(&db, table, id, &set);
        }
        eprintln!("nd-gateway: marked {rows_len} interrupted {table} job(s)");
    }
    // the Workbench's agent / deep-audit loops run in this process only; the table may not exist yet on an old database (then nothing to do)
    if let Ok(n) = db.execute(
        "UPDATE ai_project_jobs SET status='interrupted', error='Paused by a server restart; resuming its saved checkpoint.', updated_at=strftime('%s','now')
         WHERE status='running' AND playbook='agent' AND CASE WHEN json_valid(result_json) THEN json_type(result_json,'$.state') END='object'",
        [],
    ) {
        if n > 0 {
            eprintln!("nd-gateway: found {n} resumable Workbench agent job(s)");
        }
    }
    if let Ok(n) = db.execute(
        "UPDATE ai_project_jobs SET status='error', error='Stopped by a server restart. Run it again.', updated_at=strftime('%s','now')
         WHERE status='running' AND playbook IN ('agent','deep_audit','media_read','entity_step')",
        [],
    ) {
        if n > 0 {
            eprintln!("nd-gateway: marked {n} interrupted Workbench job(s)");
        }
    }
    // (WB-24) a batch job the restart stopped keeps its finished drafts; Continue makes the rest
    if let Ok(n) = db.execute(
        "UPDATE ai_project_jobs SET status='interrupted', error='Stopped by a server restart. Continue to make the rest.', updated_at=strftime('%s','now') WHERE status='running' AND playbook IN ('create_batch','long_text','style_guide','fill_thin','scheduled_audit')",
        [],
    ) {
        if n > 0 {
            eprintln!("nd-gateway: marked {n} interrupted batch job(s)");
        }
    }
    // chat turns the server was writing (the answer is saved in the chat as far as it got)
    let turns = crate::world_workbench::sweep_turns(&db);
    let _ = crate::ai_stats::run::ensure_tables(&db);
    let _ = crate::ai_stats::run::sweep(&db);
    let _ = crate::ai_stats::bulk::ensure_tables(&db);
    let _ = crate::ai_stats::bulk::sweep(&db);
    let _ = crate::doc_import::job::ensure_tables(&db);
    let _ = crate::doc_import::job::sweep(&db);
    let _ = crate::archive_import::store::ensure_tables(&db);
    let _ = crate::archive_export::ensure_tables(&db);
    let _ = crate::archive_import::store::sweep(cfg, &db);
    crate::archive_export::job::sweep(cfg, &db);
    if turns > 0 {
        eprintln!("nd-gateway: marked {turns} interrupted Workbench chat turn(s)");
    }
    // Campaign Room summaries being written (their saved partials stay, so Continue picks up where they stopped)
    let segments = crate::live_segments::sweep(&db);
    if segments > 0 {
        eprintln!("nd-gateway: {segments} live recording segment(s) will be transcribed again");
    }
    let pipelines = crate::live_pipeline::sweep(&db);
    if pipelines > 0 {
        eprintln!("nd-gateway: marked {pipelines} interrupted post-session pipeline run(s)");
    }
    let summaries = crate::campaign_summary::sweep(&db);
    if summaries > 0 {
        eprintln!("nd-gateway: marked {summaries} interrupted Campaign summary job(s)");
    }
}

/// `db_upkeep.start` (app/db_upkeep.py): PRAGMA optimize once a day (an hour after boot), plus a one-way switch to
/// incremental auto-vacuum when more than a quarter of the file is free pages, releasing up to 25 000 pages a day.
pub fn db_upkeep(cfg: &Config) {
    let cfg = cfg.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(60 * 60)); // FIRST_DELAY: not while the server boots
        loop {
            if let Ok(con) = rusqlite::Connection::open(&cfg.db_path) {
                let _ = con.busy_timeout(std::time::Duration::from_secs(30));
                let _ = con.execute_batch("PRAGMA optimize");
                let pages: i64 = con
                    .query_row("PRAGMA page_count", [], |r| r.get(0))
                    .unwrap_or(1)
                    .max(1);
                let free: i64 = con
                    .query_row("PRAGMA freelist_count", [], |r| r.get(0))
                    .unwrap_or(0);
                let mode: i64 = con
                    .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
                    .unwrap_or(0);
                if mode == 2 {
                    if free > 0 {
                        let _ = con.execute_batch(&format!(
                            "PRAGMA incremental_vacuum({})",
                            free.min(25000)
                        ));
                    }
                } else if (free as f64 / pages as f64) > 0.25 {
                    let _ = con.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; VACUUM;");
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(24 * 60 * 60));
        }
    });
}

/// `_backups.start` (app/backups.py): when ND_BACKUP_DIR is configured, snapshot the database once per interval
/// (ND_BACKUP_INTERVAL_SECONDS, at least 60) via VACUUM INTO, keeping ND_BACKUP_KEEP snapshots. A no-op when
/// unconfigured — an unconfigured deployment must not grow surprise writes.
pub fn backups(cfg: &Config) {
    let dir = match std::env::var("ND_BACKUP_DIR") {
        Ok(d) if !d.trim().is_empty() => std::path::PathBuf::from(d),
        _ => return,
    };
    let interval: u64 = std::env::var("ND_BACKUP_INTERVAL_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(86400)
        .max(60);
    let keep: usize = std::env::var("ND_BACKUP_KEEP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7);
    let cfg = cfg.clone();
    std::thread::spawn(move || {
        // wait-first: the DB was fine a moment ago; the first snapshot matters after a full interval of use
        std::thread::sleep(std::time::Duration::from_secs(interval));
        loop {
            if run_backup_once(&cfg, &dir, keep).is_none() {
                eprintln!("nd-gateway: the scheduled database snapshot did not complete (see the line above)");
            }
            std::thread::sleep(std::time::Duration::from_secs(interval));
        }
    });
}

/// `create_snapshot` + `run_backup_once`: VACUUM INTO a `world-<stamp>.db` snapshot (a same-second collision gets
/// a -2 suffix), then prune to the newest `keep`
pub fn backup_now(cfg: &Config, dir: &std::path::Path, keep: usize) -> Option<std::path::PathBuf> {
    run_backup_once(cfg, dir, keep)
}

static LAST_BACKUP: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

use crate::util::now_secs as unix_now;

/// Remember the outcome of the latest scheduled or manual snapshot: in memory, and in `<dir>/last-run.json` so it survives a restart.
fn record_backup(dir: &std::path::Path, ok: bool, name: Option<&str>, error: Option<&str>) {
    let v = json!({"at": unix_now(), "ok": ok, "name": name, "error": error});
    if let Ok(mut g) = LAST_BACKUP.lock() {
        *g = Some(v.clone());
    }
    let _ = std::fs::write(dir.join("last-run.json"), v.to_string());
}

/// The outcome of the latest snapshot (this process, else the `last-run.json` an earlier one left in ND_BACKUP_DIR)
pub fn last_backup() -> Option<Value> {
    if let Some(v) = LAST_BACKUP.lock().ok().and_then(|g| g.clone()) {
        return Some(v);
    }
    let dir = std::env::var("ND_BACKUP_DIR").ok().filter(|d| !d.trim().is_empty())?;
    let text = std::fs::read_to_string(std::path::Path::new(dir.trim()).join("last-run.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// `VACUUM INTO` a snapshot at `dest` and check it with `PRAGMA quick_check`; a snapshot that fails the check is deleted.
pub(crate) fn verified_snapshot(db_path: &std::path::Path, dest: &std::path::Path) -> Result<u64, String> {
    let raw = rusqlite::Connection::open(db_path).map_err(|e| format!("cannot open the database: {e}"))?;
    let _ = raw.busy_timeout(std::time::Duration::from_secs(30));
    let result = raw.execute("VACUUM INTO ?1", [dest.to_string_lossy().to_string()]);
    let _ = raw.close();
    if let Err(e) = result {
        let _ = std::fs::remove_file(dest);
        return Err(format!("VACUUM INTO failed: {e}"));
    }
    let check = rusqlite::Connection::open_with_flags(dest, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())
        .and_then(|c| c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)).map_err(|e| e.to_string()));
    match check {
        Ok(r) if r == "ok" => Ok(std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0)),
        Ok(r) => {
            let _ = std::fs::remove_file(dest);
            Err(format!("the snapshot failed its integrity check: {r}"))
        }
        Err(e) => {
            let _ = std::fs::remove_file(dest);
            Err(format!("the snapshot could not be checked: {e}"))
        }
    }
}

fn run_backup_once(cfg: &Config, dir: &std::path::Path, keep: usize) -> Option<std::path::PathBuf> {
    let _ = std::fs::create_dir_all(dir);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let secs = now.as_secs();
    let (y, m, d) = civil_from_days(secs.div_euclid(86400) as i64);
    let rem = secs.rem_euclid(86400);
    let stamp = format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    );
    let mut candidate = dir.join(format!("world-{stamp}.db"));
    let mut n = 1;
    while candidate.exists() {
        candidate = dir.join(format!("world-{stamp}-{n}.db"));
        n += 1;
    }
    if !crate::disk::snapshot_fits(&cfg.db_path, dir) {
        let msg = format!("not enough free disk space (ND_MIN_FREE_MB={})", crate::disk::reserve_bytes() / (1024 * 1024));
        eprintln!("nd-gateway: database snapshot skipped: {msg}");
        record_backup(dir, false, None, Some(&msg));
        return None;
    }
    let name = candidate.file_name()?.to_string_lossy().to_string();
    match verified_snapshot(&cfg.db_path, &candidate) {
        Ok(size) => {
            eprintln!("nd-gateway: database snapshot {name} ({size} bytes)");
            record_backup(dir, true, Some(&name), None);
        }
        Err(e) => {
            eprintln!("nd-gateway: database snapshot failed: {e}");
            record_backup(dir, false, Some(&name), Some(&e));
            return None;
        }
    }
    prune_snapshots(dir, "world-", keep);
    Some(candidate)
}

/// `prune_snapshots`: keep the newest `keep` world-*.db snapshots (name-sorted, newest first)
fn prune_snapshots(dir: &std::path::Path, prefix: &str, keep: usize) {
    let snaps: Vec<std::path::PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .map_or(false, |n| n.starts_with(prefix) && n.ends_with(".db"))
            })
            .collect(),
        Err(_) => return,
    };
    let mut names: Vec<String> = snaps
        .iter()
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect();
    // compare without ".db", so a same-second "-1" copy sorts after the plain one
    names.sort_by(|a, b| a.trim_end_matches(".db").cmp(b.trim_end_matches(".db")));
    names.reverse();
    for name in names.iter().skip(keep.max(0)) {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drafts table from before the Entities tab could edit gets its two columns, and its drafts still say "a new entity"
    #[test]
    fn older_entity_drafts_gain_the_edit_columns() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE ai_projects (id INTEGER PRIMARY KEY, world_id INTEGER);
            CREATE TABLE ai_entity_drafts (id INTEGER PRIMARY KEY, world_id INTEGER NOT NULL, project_id INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'open', updated_at INTEGER NOT NULL DEFAULT 0);
            INSERT INTO ai_entity_drafts (world_id, project_id) VALUES (1, 1);").unwrap();
        ensure_world_workbench(&db).unwrap();
        ensure_world_workbench(&db).unwrap();
        let row: (i64, String) = db.query_row("SELECT target_id, edit_json FROM ai_entity_drafts", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(row, (0, "{}".to_string()));
        let row: (String, String) = db.query_row("SELECT primary_json, look FROM ai_entity_drafts", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(row, (String::new(), String::new()));
    }

    #[test]
    fn map_semantic_tables_are_created_idempotently() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        assert!(ensure_cartographer_object_bindings(&db).unwrap());
        assert!(!ensure_cartographer_object_bindings(&db).unwrap());
        assert!(ensure_cartographer_publications(&db).unwrap());
        assert!(!ensure_cartographer_publications(&db).unwrap());
        assert!(ensure_cartographer_scene_instances(&db).unwrap());
        assert!(!ensure_cartographer_scene_instances(&db).unwrap());
        assert!(ensure_cartographer_discoveries(&db).unwrap());
        assert!(!ensure_cartographer_discoveries(&db).unwrap());
        assert!(ensure_cartographer_regions(&db).unwrap());
        assert!(!ensure_cartographer_regions(&db).unwrap());
        assert!(ensure_cartographer_interactables(&db).unwrap());
        assert!(!ensure_cartographer_interactables(&db).unwrap());
        assert!(ensure_cartographer_encounter_instances(&db).unwrap());
        assert!(!ensure_cartographer_encounter_instances(&db).unwrap());
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS cartographer_scene_instances (
                instance_id TEXT PRIMARY KEY NOT NULL,
                world_id INTEGER NOT NULL,
                project_id TEXT NOT NULL,
                revision INTEGER NOT NULL,
                floor_id TEXT,
                schematic_id INTEGER,
                state_json TEXT NOT NULL DEFAULT '{}',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )
        .unwrap();
        assert!(!ensure_cartographer_scene_instances(&db).unwrap());
        let mut nested = db
            .prepare("PRAGMA table_info(cartographer_scene_instances)")
            .unwrap();
        let cols = nested
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .flatten()
            .collect::<Vec<_>>();
        assert!(cols.iter().any(|name| name == "parent_project_id"));
        assert!(cols.iter().any(|name| name == "anchor_object_id"));
        for table in [
            "cartographer_object_bindings",
            "cartographer_publications",
            "cartographer_scene_instances",
            "cartographer_discoveries",
            "cartographer_regions",
            "cartographer_interactables",
            "cartographer_encounter_instances",
        ] {
            let count: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "{table}");
        }
    }

    #[test]
    fn playable_update_runs_are_created_idempotently() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        assert!(ensure_cartographer_update_runs(&db).unwrap());
        assert!(!ensure_cartographer_update_runs(&db).unwrap());
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='cartographer_update_runs'",
            [], |r| r.get(0),
        ).unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn playable_geometry_baselines_migrate_without_changing_existing_links() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE cartographer_playable (
            project_id TEXT, floor_id TEXT, world_id INTEGER, schematic_id INTEGER, image_url TEXT
        ); INSERT INTO cartographer_playable VALUES ('doc_a', 'floor', 1, 7, '/uploads/a.webp');",
        )
        .unwrap();
        assert!(ensure_cartographer_playable(&db).unwrap());
        assert!(!ensure_cartographer_playable(&db).unwrap());
        let row: (String, Option<String>, Option<String>) = db.query_row(
            "SELECT image_url, walls_json, lights_json FROM cartographer_playable WHERE schematic_id = 7",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(row, ("/uploads/a.webp".into(), None, None));
    }

    #[test]
    fn heal_adds_what_is_missing_and_leaves_the_rest() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        // an old database: app_settings without the newer columns, no api_tokens table at all
        db.execute_batch("CREATE TABLE app_settings (id INTEGER NOT NULL, static_format VARCHAR(16), PRIMARY KEY (id)); INSERT INTO app_settings (id, static_format) VALUES (1, 'webp');").unwrap();
        let done = heal_schema(&db).unwrap();
        assert!(
            done.iter().any(|d| d == "created table api_tokens"),
            "{done:?}"
        );
        assert!(
            done.iter()
                .any(|d| d == "added column app_settings.hover_preview_delay_ms"),
            "{done:?}"
        );
        // the row survives and an added column takes the model's plain default
        let (fmt, delay): (String, i64) = db
            .query_row(
                "SELECT static_format, hover_preview_delay_ms FROM app_settings WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((fmt.as_str(), delay), ("webp", 5000));
        // a second pass has nothing left to do
        assert!(heal_schema(&db).unwrap().is_empty());
    }

    #[test]
    fn schematic_floor_table_is_created_idempotently() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE schematics (id INTEGER PRIMARY KEY);")
            .unwrap();

        assert!(ensure_schematic_floors(&db).unwrap());
        assert!(!ensure_schematic_floors(&db).unwrap());
        let columns: Vec<String> = {
            let mut st = db.prepare("PRAGMA table_info(schematic_floors)").unwrap();
            st.query_map([], |r| r.get(1)).unwrap().flatten().collect()
        };
        assert_eq!(
            columns,
            [
                "schematic_id",
                "world_id",
                "group_id",
                "floor_order",
                "label"
            ]
        );
    }

    #[test]
    fn schematic_physics_column_migrates_idempotently() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE schematics (id INTEGER PRIMARY KEY);")
            .unwrap();
        assert!(ensure_schematic_physics(&db).unwrap());
        assert!(!ensure_schematic_physics(&db).unwrap());
        let found: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('schematics') WHERE name='physics_json'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 1);
    }

    #[test]
    fn schematic_interactions_table_migrates_idempotently() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        assert!(ensure_schematic_interactions(&db).unwrap());
        assert!(!ensure_schematic_interactions(&db).unwrap());
        let columns: Vec<String> = {
            let mut st = db
                .prepare("PRAGMA table_info(schematic_interactions)")
                .unwrap();
            st.query_map([], |r| r.get(1)).unwrap().flatten().collect()
        };
        for name in [
            "world_id",
            "schematic_id",
            "actor_user_id",
            "operation_id",
            "action",
            "target_kind",
            "target_id",
            "scene_rev",
            "combat_rev",
            "http_status",
            "success",
            "status",
            "request_json",
            "result_json",
            "created_at",
        ] {
            assert!(
                columns.iter().any(|column| column == name),
                "{name} missing"
            );
        }
    }

    #[test]
    fn direct_interaction_tables_migrate_idempotently() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        assert!(ensure_direct_interactions(&db).unwrap());
        assert!(!ensure_direct_interactions(&db).unwrap());
        for (table, names) in [
            (
                "direct_interactions",
                [
                    "world_id",
                    "group_id",
                    "kind",
                    "status",
                    "revision",
                    "operation_id",
                    "from_user_id",
                    "target_user_id",
                    "party_id",
                    "body_json",
                    "payload_hash",
                    "gm_queue",
                    "claimed_by_user_id",
                    "created_at",
                    "updated_at",
                ]
                .as_slice(),
            ),
            (
                "direct_interaction_audience",
                [
                    "world_id",
                    "interaction_id",
                    "user_id",
                    "role",
                    "can_read_body",
                    "read_at",
                    "created_at",
                ]
                .as_slice(),
            ),
            (
                "direct_interaction_audit",
                [
                    "world_id",
                    "interaction_id",
                    "actor_user_id",
                    "target_user_id",
                    "kind",
                    "action",
                    "operation_id",
                    "payload_hash",
                    "status",
                    "http_status",
                    "result_status",
                    "created_at",
                ]
                .as_slice(),
            ),
            (
                "direct_interaction_presence",
                [
                    "world_id",
                    "user_id",
                    "group_id",
                    "status",
                    "pc_id",
                    "party_id",
                    "revision",
                    "last_seen_at",
                    "updated_at",
                ]
                .as_slice(),
            ),
            (
                "direct_interaction_queue",
                [
                    "world_id",
                    "group_id",
                    "interaction_id",
                    "queued_by_user_id",
                    "gm_user_id",
                    "status",
                    "revision",
                    "created_at",
                    "claimed_at",
                    "resolved_at",
                    "updated_at",
                ]
                .as_slice(),
            ),
        ] {
            let mut st = db.prepare(&format!("PRAGMA table_info({table})")).unwrap();
            let columns: Vec<String> = st
                .query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .flatten()
                .collect();
            drop(st);
            for name in names {
                assert!(
                    columns.iter().any(|column| column == name),
                    "{table}.{name} missing"
                );
            }
        }
    }
}
