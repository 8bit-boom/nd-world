//! Phase 3: the app's form and JSON writes, made by the gateway (docs/RUST_WRITES.md). Same rule as the dice roll: the gateway answers
//! **only the successful case**, after re-doing every check Python does; anything else - a refusal, a missing row, input Python would read
//! differently or reject, a row of another world (whose access rules are not ported) - goes to Python **unchanged**, body included.
//! Rows are written as SQLAlchemy writes them (crate::orm: Python-side defaults, `onupdate`, no UPDATE when nothing changed).

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, Response, StatusCode, Uri};
use percent_encoding::utf8_percent_encode;
use rusqlite::types::Value as Sql;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::form::{content_type, parse_multipart, py_int, Form};
use crate::layout::PageCtx;
use crate::orm;
use crate::proxy::Proxy;
use crate::strict;

const MAX_BODY: usize = 256 * 1024;

pub struct Ctx<'a> {
    pub cfg: &'a Config,
    /// a streamed upload's fields and file parts (crate::uploads)
    pub upload: Option<crate::uploads::Upload>,
    /// files this request wrote, removed again when the gateway does not answer after all
    pub created: Vec<std::path::PathBuf>,
    /// files / folders to remove once the answer is committed (an original replaced by its converted copy, a chunk folder)
    pub removals: Vec<std::path::PathBuf>,
    pub db: crate::writes::Pooled,
    pub p: PageCtx,
    pub uri: &'a Uri,
    pub headers: &'a HeaderMap,
    pub body: &'a [u8],
}

impl Ctx<'_> {
    /// After the commit: remove what the answer replaced (files, chunk folders)
    fn apply_removals(&self) {
        for p in &self.removals {
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(p);
            } else {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    /// After the commit: who uploaded the files this request made, and in which world (upload_access)
    fn record_uploads(&self) {
        if let Some(dir) = self.cfg.db_path.parent() {
            crate::upload_access::record(&self.db, &dir.join("uploads"), &self.created, self.world_id(), self.p.user_id);
        }
    }

    pub fn form(&self) -> Option<Form> {
        if let Some(u) = &self.upload {
            return Some(u.form.clone());
        }
        if content_type(self.headers) == "multipart/form-data" {
            // request.form() reads multipart the same way; a body with a file in it is not a plain form
            let (f, files) = parse_multipart(self.headers, self.body)?;
            return files.is_empty().then_some(f);
        }
        if self.body.is_empty() && content_type(self.headers).is_empty() {
            return Some(Form(vec![])); // no body at all: Starlette's request.form() is empty
        }
        if content_type(self.headers) != "application/x-www-form-urlencoded" {
            return None;
        }
        Form::parse(self.body)
    }

    /// `parse_json(body)` as an object (anything else makes Python fail - its own answer)
    pub fn json(&self) -> Option<Map<String, Value>> {
        if !plain_numbers(self.body) {
            return None;
        }
        match serde_json::from_slice::<Value>(self.body).ok()? {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    /// `json.loads(body)` of any shape (plain numbers only)
    pub fn json_value(&self) -> Option<Value> {
        if !plain_numbers(self.body) {
            return None;
        }
        serde_json::from_slice::<Value>(self.body).ok()
    }

    /// A scratch file name in the uploads folder (removed by the caller)
    pub fn uploads_scratch(&self) -> Option<std::path::PathBuf> {
        let dir = self.cfg.db_path.parent()?.join("uploads").join("_gateway");
        std::fs::create_dir_all(&dir).ok()?;
        let n = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_nanos();
        Some(dir.join(format!("note-{}-{n}.tmp", std::process::id())))
    }

    pub fn world_id(&self) -> Option<i64> {
        self.p.world.as_ref()?.get("id")?.as_i64()
    }

    pub fn is_assistant(&self) -> bool {
        self.p.role.as_deref() == Some("assistant")
    }

    /// `world_can_edit_section(request, active world, section)`
    pub fn can_edit_section(&self, section: &str) -> Option<bool> {
        crate::pages::edit_level(&self.p, self.p.world.as_ref()?, section)
    }

    /// `world_can_edit_row(request, active world, section, created_by)`
    pub fn can_edit_row(&self, section: &str, created_by: Option<i64>) -> Option<bool> {
        Some(self.can_edit_section(section)? && (self.p.is_gm || self.is_assistant() || created_by == Some(self.p.user_id)))
    }
}

/// Whether every whole number in a JSON text fits in 64 bits (Python keeps a bigger one exact; here it would turn into a float and be
/// written back differently)
pub(crate) fn plain_numbers(raw: &[u8]) -> bool {
    let (mut in_str, mut esc, mut run, mut frac) = (false, false, 0usize, false);
    for &b in raw {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'0'..=b'9' => {
                run += 1;
                if run > 18 && !frac {
                    return false;
                }
                continue;
            }
            b'.' | b'e' | b'E' if run > 0 => frac = true,
            b'-' | b'+' => {}
            _ => {
                run = 0;
                frac = false;
            }
        }
        if !b.is_ascii_digit() && !matches!(b, b'.' | b'e' | b'E' | b'-' | b'+') {
            run = 0;
            frac = false;
        }
    }
    true
}

/// Starlette's RedirectResponse(url, 303)
pub fn redirect(url: &str) -> Option<Response<Body>> {
    let loc = utf8_percent_encode(url, crate::pages::LOCATION_SAFE).to_string();
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, loc)
        .header(header::CONTENT_LENGTH, "0")
        .header("x-nd-served-by", "gateway")
        .body(Body::empty())
        .ok()
}

/// FastAPI's JSONResponse: `json.dumps(content, ensure_ascii=False, separators=(",", ":"))`, keys in the handler's order
pub fn json_response(v: &Value) -> Option<Response<Body>> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(v)))
        .ok()
}

type Handler = fn(&mut Ctx, &[i64]) -> Option<Response<Body>>;

/// (pattern with `{}` for an integer id, handler)
const ROUTES: &[(&str, Handler)] = &[
    ("/admin/backup/restore/cancel", crate::restore::cancel),
    ("/api/ai/sessions", ai_chat_session_save),
    ("/api/ai/projects", ai_chat_project_create),
    ("/api/ai/projects/{}/files/{}/delete", ai_project_file_delete),
    ("/api/kiy/plays", kiy_play_save),
    ("/api/characters/roll", characters_roll),
    ("/api/ai/imagegen/star", imagegen_star),
    ("/api/ai/imagegen/unstar", imagegen_unstar),
    ("/api/media-rename/apply", media_rename_apply),
    ("/api/media-rename/undo", media_rename_undo),
    ("/api/ai/attachments/audio-jobs/complete", attach_audio_job_complete),
    ("/api/ai/attachments/upload/complete", attach_complete),
    ("/api/ai/ollama/upload/complete", ollama_complete),
    ("/api/ai/imagegen/loras/upload/complete", lora_complete),
    ("/maps/schematic/new", schematic_new),
    ("/settings/resources", settings_resources_save),
    ("/settings", settings_save),
    ("/api/ai/attachments/audio-jobs/{}", attach_audio_job_status),
    ("/quests/new", quest_create),
    ("/quests/{}/edit", quest_edit),
    ("/quests/{}/delete", quest_delete),
    ("/api/quests/{}/status", quest_status),
    ("/facts/new", fact_create),
    ("/tables/import", tables_import),
    ("/api/quests/apply", quests_apply),
    ("/api/facts/bulk", facts_bulk),
    ("/images/delete", image_delete),
    ("/audio/{}/play-for-players", audio_play_for_players),
    ("/audio/now-playing/stop", audio_now_playing_stop),
    ("/video/settings", video_settings_save),
    ("/api/backups/run", backups_run),
    ("/images/delete-many", image_delete_many),
    ("/api/facts/from-job/{}", facts_from_job),
    ("/facts/{}/edit", fact_edit),
    ("/facts/{}/delete", fact_delete),
    ("/tables/new", table_create),
    ("/tables/{}/edit", table_update),
    ("/tables/{}/delete", table_delete),
    ("/api/tables/{}/roll", table_roll),
    ("/api/calendar/events", calendar_event_add),
    ("/api/calendar/events/{}/delete", calendar_event_delete),
    ("/api/calendar/advance", calendar_advance),
    ("/calendar/config", calendar_config_save),
    ("/api/calendar/icons/{}/delete", calendar_icon_delete),
    ("/api/calendar/days/{}/icons", calendar_icon_add),
    ("/api/calendar/set-date", calendar_set_date),
    ("/api/calendar/moon-colors", calendar_moon_colors),
    ("/boards/new", board_create),
    ("/sessions/new", session_create),
    ("/sessions/{}/edit", session_edit),
    ("/api/sessions/{}/prep/toggle", prep_toggle),
    ("/api/sessions/{}/prep/add", prep_add),
    ("/api/sessions/{}/prep/{}/delete", prep_delete),
    ("/api/entity/{}/field", entity_field),
    ("/api/entity/{}/rename", entity_rename),
    ("/api/entity/{}/stats", stats_tab::entity_stats),
    ("/api/entities/bulk-folder", bulk_folder),
    ("/api/entities/bulk-visibility", bulk_visibility),
    ("/api/entities/bulk-tags", bulk_tags),
    ("/api/entity/{}/alias", entity_alias),
    ("/api/entity/{}/markup", entity_markup),
    ("/api/entity/{}/send-to-player", entity_send_to_player),
    ("/api/characters/{}/hp-async", pc_hp),
    ("/api/characters/{}/shock", pc_shock),
    ("/api/characters/{}/level-up", pc_level_up),
    ("/api/characters/{}/feats", pc_feats),
    ("/api/characters/{}/ability-use", pc_ability_use),
    ("/api/characters/{}/advance", pc_advance),
    ("/api/characters/{}/hub/end-turn", hub_end_turn),
    ("/api/characters/{}/hub/handouts/seen", hub_handouts_seen),
    ("/api/characters/{}/hub/companions", hub_companion_add),
    ("/api/characters/{}/hub/pins", hub_pin_toggle),
    ("/api/characters/{}/hub/rest", hub_rest),
    ("/api/characters/{}/hub/rest/undo", hub_rest_undo),
    ("/api/characters/{}/hub/log/{}/undo", hub_log_undo),
    ("/api/characters/{}/hub/keepsakes", hub_keepsake_add),
    ("/api/characters/{}/hub/loot", hub_loot_claim),
    ("/api/characters/{}/hub/initiative", hub_roll_initiative),
    ("/api/cockpit/workspace", cockpit_save_workspace),
    ("/api/characters/{}/hub/keepsakes/{}", hub_keepsake_edit),
    ("/api/characters/{}/hub/keepsakes/{}/delete", hub_keepsake_delete),
    ("/api/characters/{}/hub/entries", hub_entry_create),
    ("/api/characters/{}/hub/entries/{}", hub_entry_update),
    ("/api/characters/{}/hub/entries/{}/delete", hub_entry_delete),
    ("/api/characters/{}/hub/pass-turn", hub_pass_turn),
    ("/api/characters/{}/resource", pc_resource),
    ("/api/characters/{}/ability-ready", pc_ability_ready),
    ("/api/characters/{}/equipment", pc_equipment),
    ("/api/characters/{}/carry-limit", pc_carry_limit),
    ("/api/characters/{}/roll", pc_roll),
    ("/characters/new", pc_new),
    ("/characters/{}/edit", pc_edit),
    ("/characters/{}/owner", pc_owner),
    ("/characters/{}/delete", pc_delete),
    ("/characters/{}/retire-to-npc", pc_retire),
    ("/api/characters/{}/portrait-from-url", pc_portrait_from_url),
    ("/api/worlds/{}/characters/sync", pc_sync_create),
    ("/api/characters/{}/xp", pc_xp),
    ("/api/characters/{}/conditions", pc_conditions),
    ("/api/characters/{}/currency", pc_currency),
    ("/api/characters/{}/pp", pc_pp),
    ("/api/characters/{}/mp", pc_mp),
    ("/sessions/{}/delete", session_delete),
    ("/sessions/{}/recap-publish", session_recap_publish),
    ("/api/sessions/{}/live-transcript/clear", session_live_clear),
    ("/api/sessions/{}/loot/transfer", session_loot),
    ("/api/sessions/{}/xp", session_xp),
    ("/audio/albums/new", audio_album_new),
    ("/audio/albums/{}/rename", audio_album_rename),
    ("/audio/albums/{}/delete", audio_album_delete),
    ("/audio/{}/edit", audio_item_edit),
    ("/audio/{}/delete", audio_item_delete),
    ("/api/audio/bulk-organize", audio_bulk_organize),
    ("/video/albums/new", video_album_new),
    ("/video/albums/{}/rename", video_album_rename),
    ("/video/albums/{}/delete", video_album_delete),
    ("/video/{}/edit", video_item_edit),
    ("/video/{}/delete", video_item_delete),
    ("/api/video/bulk-organize", video_bulk_organize),
    ("/pages/albums/new", pages_album_new),
    ("/pages/albums/{}/rename", pages_album_rename),
    ("/pages/albums/{}/delete", pages_album_delete),
    ("/pages/{}/edit", pages_item_edit),
    ("/pages/{}/delete", pages_item_delete),
    ("/images/albums/new", image_album_new),
    ("/images/albums/{}/rename", image_album_rename),
    ("/images/albums/{}/move", image_album_move),
    ("/images/albums/{}/delete", image_album_delete),
    ("/images/albums/{}/add", image_album_add),
    ("/images/albums/{}/remove", image_album_remove),
    ("/api/sessions/{}/recap-audio", sm_audio_attach),
    ("/api/sessions/{}/recap-audio/{}/visibility", sm_audio_visibility),
    ("/api/sessions/{}/recap-audio/{}/remove", sm_audio_remove),
    ("/api/sessions/{}/media/attach", sm_attach),
    ("/api/sessions/{}/media/audio/{}/visibility", sm_audio_item_visibility),
    ("/api/sessions/{}/media/video/{}/visibility", sm_video_item_visibility),
    ("/api/sessions/{}/media/audio/{}/rename", sm_audio_item_rename),
    ("/api/sessions/{}/media/video/{}/rename", sm_video_item_rename),
    ("/api/sessions/{}/media/audio/{}/remove", sm_audio_remove),
    ("/api/sessions/{}/media/video/{}/remove", sm_video_item_remove),
    ("/audio/upload/complete", audio_complete),
    ("/video/upload/complete", video_complete),
    ("/audio/{}/attach", audio_attach),
    ("/video/{}/attach", video_attach),
    ("/api/sessions/{}/media/upload/complete", sm_complete),
    ("/images/albums/upload/complete", gallery_complete),
    ("/pages/upload/complete", pages_complete),
    ("/folders/rename", folder_rename),
    ("/characters/templates/new", sheet_template_new),
    ("/characters/templates/{}/edit", sheet_template_edit),
    ("/characters/templates/{}/delete", sheet_template_delete),
    ("/entity-templates/new", entity_template_new),
    ("/entity-templates/{}/edit", entity_template_edit),
    ("/entity-templates/{}/delete", entity_template_delete),
    ("/api/entity/{}/image", entity_set_image),
    ("/races/new", race_new),
    ("/maps/new", map_new),
    ("/map-folders/rename", map_folder_rename),
    ("/combat/new", combat_new),
    ("/api/display/show", display_show),
    ("/api/display/clear", display_clear),
    ("/combat/{}/state", combat_save_state),
    ("/combat/{}/delete", combat_delete),
    ("/combat/{}/link-session", combat_link_session),
    ("/combat/{}/unlink-session", combat_unlink_session),
    ("/api/combat/{}/finish", combat_finish),
    ("/api/combat/{}/reopen", combat_reopen),
    ("/combat/{}/duplicate", combat_duplicate),
    ("/combat/{}/save-template", combat_save_template),
    ("/combat/templates/{}/run", combat_run_template),
    ("/api/combat/templates", api_combat_template_create),
    ("/api/combat/{}/sync-characters", combat_sync_characters),
    ("/images/spotlight", spotlight_send),
    ("/images/spotlight/clear", spotlight_clear),
    ("/entity/{}/notes/import", entity_note_import),
    ("/races/add-builtin", race_add_builtin),
    ("/races/add-all-builtin", race_add_all_builtin),
    ("/professions/add-builtin", profession_add_builtin),
    ("/professions/add-all-builtin", profession_add_all_builtin),
    ("/professions/new", profession_new),
    ("/races/{}/delete", race_delete),
    ("/professions/{}/delete", profession_delete),
    ("/worlds/{}/home/edit", home_edit),
    ("/api/worlds/{}/home/quick-link", home_quick_link),
    ("/api/worlds/{}/home/pinned-tile", home_pin_tile),
    ("/api/worlds/{}/home/pinned-tile/remove", home_unpin_tile),
    ("/api/worlds/{}/home/hide-kind", home_hide_kind),
    ("/account/tokens/{}/revoke", account_token_revoke),
    ("/account/trusted-devices/{}/revoke", account_device_revoke),
    ("/worlds/{}/edit", world_edit),
    ("/worlds/{}/invites/new", invite_new),
    ("/worlds/{}/invites/{}/revoke", invite_revoke),
    ("/worlds/{}/members/{}/remove", member_remove),
    ("/worlds/{}/members/{}/role", member_role),
    ("/boards/generate-orgs", boards_generate_orgs),
    ("/boards/generate-dreamlands", boards_generate_dreamlands),
    ("/groups/new", groups_new),
    ("/groups/switch", groups_switch),
    ("/groups/move-content", groups_move_content),
    ("/groups/{}/rename", groups_rename),
    ("/groups/{}/delete", groups_delete),
    ("/groups/members/{}", groups_assign),
    ("/worlds/{}/members/{}/clear-2fa", member_clear_2fa),
    ("/worlds/{}/notes/{}/new", private_note_new),
    ("/worlds/{}/notes/{}/{}/delete", private_note_delete),
    ("/worlds/{}/mood", theme_mood),
    ("/worlds/{}/theme/clear", theme_clear),
    ("/worlds/{}/theme/import", theme_import),
    ("/worlds/{}/theme/revert/{}", theme_revert),
    ("/worlds/{}/theme/draft/import", theme_draft_import),
    ("/worlds/{}/theme/draft/save", theme_draft_save),
    ("/worlds/{}/theme/draft/preset", theme_draft_preset),
    ("/worlds/{}/theme/draft/gallery", theme_draft_gallery),
    ("/worlds/{}/theme/draft/apply", theme_draft_apply),
    ("/worlds/{}/theme/draft/discard", theme_draft_discard),
    ("/worlds/{}/theme/draft/copy", theme_draft_copy),
    ("/worlds/{}/delete", world_delete),
    ("/worlds/new", world_create),
    ("/api/worlds", api_world_create),
    ("/worlds/{}/rules/edit", rules_edit),
    ("/worlds/{}/rules/import", rules_import),
    ("/worlds/{}/rules/overlay/suggest", rules_overlay_suggest),
    ("/worlds/{}/kinds/new", kinds_new),
    ("/worlds/{}/kinds/edit", kinds_save),
    ("/worlds/{}/nav-menus/edit", nav_menus_save),
    ("/worlds/{}/ai-instructions/import", ai_instruction_import),
    ("/worlds/{}/ai-instructions/{}/toggle", ai_instruction_toggle),
    ("/worlds/{}/ai-instructions/{}/toggle-players", ai_instruction_toggle_players),
    ("/worlds/{}/ai-instructions/{}/delete", ai_instruction_delete),
    ("/worlds/{}/theme/preset", theme_preset),
    ("/parties/new", party_new),
    ("/parties/{}/edit", party_edit),
    ("/parties/{}/delete", party_delete),
    ("/api/parties/{}/location", party_location),
    ("/api/maps/props/{}/update", props_update),
    ("/api/maps/props/{}/delete", props_delete),
    ("/api/parties/{}/loot", party_loot),
    ("/api/parties/{}/rest", party_rest),
    ("/api/parties/{}/rest/undo", party_rest_undo),
    ("/api/parties/{}/launch-combat", party_launch_combat),
    ("/api/parties/{}/members/toggle", party_member_toggle),
    ("/new", entity_new),
    ("/entity/{}/edit", entity_edit),
    ("/entity/{}/duplicate", entity_duplicate),
    ("/entity/{}/delete", entity_delete),
    ("/entity/{}/link/{}", entity_link),
    ("/entity/{}/unlink/{}", entity_unlink),
    ("/entity/{}/notes/new", note_add),
    ("/entity/{}/notes/{}/toggle", note_toggle),
    ("/entity/{}/notes/{}/delete", note_delete),
    ("/entity/{}/notes/{}/edit", note_edit),
    ("/api/entity/{}/media/attach", em_attach),
    ("/api/entity/{}/media/collect", em_collect),
    ("/api/entity/{}/media/organize", em_organize),
    ("/api/entity/{}/media/upload/complete", em_complete),
];

/// The handler for a POST path and the ids in it (digits only, as FastAPI's int converter reads them here)
/// Upload routes: their bodies are streamed to disk first (crate::uploads)
const UPLOAD_ROUTES: &[(&str, Handler)] = &[
    ("/audio/upload/chunk", audio_chunk),
    ("/video/upload/chunk", video_chunk),
    ("/pages/upload/chunk", pages_chunk),
    ("/audio/upload", audio_upload),
    ("/video/upload", video_upload),
    ("/pages/upload", pages_upload),
    ("/images/albums/upload/chunk", gallery_chunk),
    ("/images/albums/{}/upload", gallery_upload),
    ("/api/sessions/{}/media/upload", sm_upload),
    ("/api/sessions/{}/media/upload/chunk", sm_chunk),
    ("/api/sessions/{}/recap-audio/upload", sm_recap_audio_upload),
    ("/api/entity/{}/media/upload", em_upload),
    ("/api/entity/{}/media/upload/chunk", em_chunk),
    ("/api/upload-image", toolbar_image),
    ("/api/upload-media", toolbar_media),
    ("/api/characters/upload-image", toolbar_pc_image),
    ("/api/characters/upload-media", toolbar_pc_media),
    ("/api/characters/{}/hub/keepsakes/upload", hub_keepsake_upload),
    ("/worlds/{}/import", world_import),
    ("/admin/backup/restore", crate::restore::stage),
    ("/admin/backup/restore/preview", crate::restore::preview),
    ("/api/ai/attachments/audio-jobs", attach_audio_job_create),
    ("/api/ai/attachments/audio-jobs/chunk", attach_audio_job_chunk),
    ("/api/sessions/ai/audio-jobs/chunk", session_audio_job_chunk),
    ("/api/ai/attachments/upload", attach_upload),
    ("/api/ai/projects/{}/files", ai_project_file_add),
    ("/api/ai/attachments/upload/chunk", attach_chunk),
    ("/api/maps/props/upload", props_upload),
    ("/maps/schematic/import-uvtt", import_uvtt),
    ("/api/ai/ollama/upload/direct", ollama_direct),
    ("/api/ai/ollama/upload/chunk", ollama_chunk),
    ("/api/ai/imagegen/loras/upload/direct", lora_direct),
    ("/api/ai/imagegen/loras/upload/chunk", lora_chunk),
];

/// Form routes that carry an optional picture: streamed like an upload when the body is too big to hold in memory
const PICTURE_FORM_ROUTES: &[&str] = &["/entity/{}/notes/import", "/maps/new", "/worlds/{}/home/edit", "/races/new", "/professions/new", "/new", "/entity/{}/edit", "/characters/new", "/characters/{}/edit", "/api/calendar/days/{}/icons"];

fn picture_route(path: &str) -> Option<(Handler, Vec<i64>)> {
    let (h, ids) = route(path)?;
    let table: Vec<(&str, Handler)> = PICTURE_FORM_ROUTES.iter().map(|p| (*p, h)).collect();
    route_in(&table, path).map(|_| (h, ids))
}

pub fn handles_upload(method: &Method, path: &str, headers: &HeaderMap) -> bool {
    let big = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok()).map_or(true, |n| n > MAX_BODY);
    // a multipart picture form goes through the upload path at any size: a small body with a file
    // part is not a plain form (c.form() refuses it), and the streamed path answers it as Python's
    // read_form does
    let multipart = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map_or(false, |v| v.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("multipart/form-data"));
    method == Method::POST && (route_in(UPLOAD_ROUTES, path).is_some() || map_upload_slug(path).is_some() || sc_upload_route(path).is_some()
        || ((big || multipart) && picture_route(path).is_some()))
}

pub async fn serve_upload(cfg: Arc<Config>, proxy: &Proxy, req: Request<Body>, peer: Option<std::net::SocketAddr>) -> Response<Body> {
    crate::uploads::serve(cfg, proxy, req, peer, |cfg, method, uri, headers, up| {
        let up = up?;
        let slug: Option<(SlugHandler, String)> = map_upload_slug(uri.path()).map(|s| (map_upload as SlugHandler, s)).or_else(|| sc_upload_route(uri.path()));
        let (h, ids) = match &slug {
            Some(_) => (map_new as Handler, vec![]), // unused: the slug handler answers below
            None => route_in(UPLOAD_ROUTES, uri.path()).or_else(|| picture_route(uri.path()))?,
        };
        let db = crate::writes::open(cfg)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, cfg, method.as_str(), uri, headers, now)?;
        // The pictures a toolbar (the editor's "insert image / media" button) uploads are only files: the handler reads one setting and writes nothing to the database, but
        // it spends seconds converting the picture. Under BEGIN IMMEDIATE that whole time held SQLite's one write lock, and every other write in the app (an entity's
        // Save, a dice roll, the live counter) waited behind it - a speed report showed a Save taking 14.9 s behind nine uploads. A plain (read) transaction holds nothing.
        let files_only = matches!(uri.path(), "/api/upload-image" | "/api/upload-media" | "/api/characters/upload-image" | "/api/characters/upload-media");
        db.execute_batch(if files_only { "BEGIN" } else { "BEGIN IMMEDIATE" }).ok()?;
        let mut ctx = Ctx { cfg, upload: Some(up), created: vec![], removals: vec![], db, p, uri, headers, body: &[] };
        let answer = crate::entity_history::with_source(crate::entity_history::source_for_route(uri.path()), || match &slug {
            Some((sh, sl)) => sh(&mut ctx, sl),
            None => h(&mut ctx, &ids),
        });
        if answer.is_some() && ctx.db.execute_batch("COMMIT").is_ok() {
            ctx.record_uploads();
            ctx.apply_removals();
            return answer;
        }
        let _ = ctx.db.execute_batch("ROLLBACK");
        for f in &ctx.created {
            let _ = std::fs::remove_file(f);
        }
        None
    })
    .await
}

/// PUT routes, same patterns as ROUTES
const PUT_ROUTES: &[(&str, Handler)] = &[("/api/characters/{}/sync", pc_sync_put)];

fn route(path: &str) -> Option<(Handler, Vec<i64>)> {
    route_in(ROUTES, path)
}

fn route_in(table: &[(&str, Handler)], path: &str) -> Option<(Handler, Vec<i64>)> {
    'outer: for (pat, h) in table {
        let (mut rest, mut ids) = (path, vec![]);
        let parts: Vec<&str> = pat.split("{}").collect();
        for (i, part) in parts.iter().enumerate() {
            rest = rest.strip_prefix(part).map_or_else(|| "\u{0}", |r| r);
            if rest == "\u{0}" {
                continue 'outer;
            }
            if i + 1 < parts.len() {
                let n = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                if n == 0 || n > 15 {
                    continue 'outer;
                }
                ids.push(rest[..n].parse().ok()?);
                rest = &rest[n..];
            }
        }
        if rest.is_empty() {
            return Some((*h, ids));
        }
    }
    None
}

type SlugHandler = fn(&mut Ctx, &str) -> Option<Response<Body>>;

/// (prefix, suffix, handler) for paths addressed by a slug: `<prefix><slug><suffix>`, the slug plain letters, digits, `-` and `_`
const SLUG_ROUTES: &[(&str, &str, SlugHandler)] = &[("/api/maps/schematic/", "/move-token", sc_move_token), ("/api/maps/schematic/", "/pickup-item", sc_pickup),
    ("/api/maps/schematic/", "/buy-item", sc_buy),
    ("/api/maps/schematic/", "/door", sc_door), ("/api/maps/schematic/", "/break", sc_break),
    ("/api/maps/schematic/", "/move-element", sc_move_element), ("/api/maps/schematic/", "/body-visibility", sc_body_visibility),
    ("/api/maps/schematic/", "/self-visibility", sc_self_visibility), ("/api/maps/schematic/", "/drop-item", sc_drop_item),
    ("/api/maps/schematic/", "/play-manifest", sc_play_manifest), ("/api/maps/schematic/", "/play", sc_play),
    ("/maps/schematic/", "/add-floor", sc_add_floor), ("/maps/schematic/", "/portal", sc_floor_portal),
    ("/maps/schematic/", "/door", sc_door), ("/maps/schematic/", "/break", sc_break), ("/maps/schematic/", "/physics", sc_physics),
    ("/maps/schematic/", "/move-element", sc_move_element), ("/maps/schematic/", "/body-visibility", sc_body_visibility),
    ("/maps/schematic/", "/self-visibility", sc_self_visibility), ("/maps/schematic/", "/drop-item", sc_drop_item),
    ("/maps/schematic/", "/physics/set", sc_physics), ("/maps/schematic/", "/physics/tick", sc_physics), ("/maps/schematic/", "/physics/reset", sc_physics),
    ("/maps/schematic/", "/fog", sc_fog),
    ("/maps/schematic/", "/rooms", sc_rooms), ("/maps/schematic/", "/rooms/detect", sc_rooms_detect), ("/maps/schematic/", "/lights", sc_lights), ("/maps/schematic/", "/walls", sc_walls),
    ("/maps/schematic/", "/elements", sc_elements), ("/maps/schematic/", "/rename", sc_rename), ("/maps/schematic/", "/delete", sc_delete),
    ("/maps/schematic/", "/grid", sc_grid), ("/maps/schematic/", "/link-combat", sc_link_combat), ("/maps/schematic/", "/unlink-combat", sc_unlink_combat),
    ("/maps/schematic/", "/pull-combat", sc_pull_combat), ("/maps/schematic/", "/push-combat", sc_push_combat), ("/maps/schematic/", "/light", sc_light), ("/boards/", "/save", board_save), ("/boards/", "/delete", board_delete), ("/kind/", "/bulk-delete", bulk_delete), ("/maps/", "/rename", map_rename), ("/maps/", "/folder", map_set_folder), ("/maps/schematic/", "/folder", sc_set_folder), ("/maps/", "/delete", map_delete),
    ("/api/maps/", "/overlay", map_overlay_save), ("/api/table-settings/", "/save", crate::table_view::save)];

fn slug_route(path: &str) -> Option<(SlugHandler, String)> {
    // Phase 1 linked scene runtime: PATCH one existing token.
    // Key is "<slug>/<token_id>" and the handler splits it once.
    if let Some(rest) = path.strip_prefix("/api/maps/schematic/") {
        if let Some((slug, tail)) = rest.split_once("/tokens/") {
            if !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                && !tail.is_empty() && tail.len() <= 80 && !tail.contains('/') {
                return Some((sc_patch_token as SlugHandler, format!("{slug}/{tail}")));
            }
        }
    }
    // /api/entity/<id>/media/<image|audio|video>/<ref>/<visibility|rename|remove>: the handler reads the id, the kind and the ref back
    if let Some(rest) = path.strip_prefix("/api/entity/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() == 5 && parts[1] == "media" && matches!(parts[2], "image" | "audio" | "video") && !parts[0].is_empty() && parts[0].len() <= 15
            && parts[0].bytes().all(|b| b.is_ascii_digit()) && !parts[3].is_empty() && parts[3].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            let h: SlugHandler = match parts[4] {
                "visibility" => em_visibility,
                "rename" => em_rename,
                "remove" => em_remove,
                _ => return None,
            };
            return Some((h, format!("{}/{}/{}", parts[0], parts[2], parts[3])));
        }
    }
    // /api/sessions/<id>/media/image/<uid>/<visibility|rename|remove>: the handler reads the session id and uid back from the path
    if let Some(rest) = path.strip_prefix("/api/sessions/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() == 5 && parts[1] == "media" && parts[2] == "image" && !parts[0].is_empty() && parts[0].len() <= 15
            && parts[0].bytes().all(|b| b.is_ascii_digit()) && !parts[3].is_empty() && parts[3].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            let h: SlugHandler = match parts[4] {
                "visibility" => sm_image_visibility,
                "rename" => sm_image_rename,
                "remove" => sm_image_remove,
                _ => return None,
            };
            return Some((h, format!("{}/{}", parts[0], parts[3])));
        }
    }
    // /worlds/<id>/kinds/<kind id>/delete: the handler reads "<world id>/<kind id>"
    if let Some(rest) = path.strip_prefix("/worlds/").and_then(|r| r.strip_suffix("/delete")) {
        if let Some((wid, kid)) = rest.split_once("/kinds/") {
            if !wid.is_empty() && wid.len() <= 15 && wid.bytes().all(|b| b.is_ascii_digit()) && !kid.is_empty()
                && kid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Some((kinds_delete, format!("{wid}/{kid}")));
            }
        }
    }
    for (pre, post, h) in SLUG_ROUTES {
        if let Some(slug) = path.strip_prefix(pre).and_then(|r| r.strip_suffix(post)) {
            if !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                return Some((*h, slug.to_string()));
            }
        }
    }
    None
}

pub fn handles(method: &Method, path: &str) -> bool {
    ((method == Method::POST || method == Method::PATCH) && (route(path).is_some() || slug_route(path).is_some() || view_route(method, path).is_some()))
        || (method == Method::PUT && route_in(PUT_ROUTES, path).is_some())
        || view_route(method, path).is_some()
}

/// The saved-layout routes (app/routers/view_prefs_api.py): a section name in the path, POST and DELETE
fn view_route(method: &Method, path: &str) -> Option<(SlugHandler, String)> {
    let ok = |s: &str| !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if *method == Method::PATCH {
        if let Some(rest) = path.strip_prefix("/api/maps/schematic/") {
            if let Some((slug, tail)) = rest.split_once("/tokens/") {
                if !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    && !tail.is_empty() && tail.len() <= 80 && !tail.contains('/') {
                    return Some((sc_patch_token as SlugHandler, format!("{slug}/{tail}")));
                }
            }
        }
    }
    // the schematic editor's reads: walls / fog / lights and the room-drawing state, and the list card's SVG preview
    if *method == Method::GET {
        for prefix in ["/api/maps/schematic/", "/maps/schematic/"] {
            if let Some(rest) = path.strip_prefix(prefix) {
                if let Some(sl) = rest.strip_suffix("/interactions").filter(|s| !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')) {
                    return Some((sc_interactions_audit as SlugHandler, sl.to_string()));
                }
            }
        }
        if let Some(rest) = path.strip_prefix("/maps/schematic/") {
            let slug_ok = |s: &str| !s.is_empty() && !s.contains('/');
            if let Some(sl) = rest.strip_suffix("/walls.json").filter(|s| slug_ok(s)) {
                return Some((sc_walls_get as SlugHandler, sl.to_string()));
            }
            if let Some(sl) = rest.strip_suffix("/physics.json").filter(|s| slug_ok(s)) {
                return Some((sc_physics_get as SlugHandler, sl.to_string()));
            }
            if let Some(sl) = rest.strip_suffix("/physics").filter(|s| slug_ok(s)) {
                return Some((sc_physics_get as SlugHandler, sl.to_string()));
            }
            if let Some(sl) = rest.strip_suffix("/rooms.json").filter(|s| slug_ok(s)) {
                return Some((sc_rooms_get as SlugHandler, sl.to_string()));
            }
            if let Some(sl) = rest.strip_suffix("/preview.svg").filter(|s| slug_ok(s)) {
                return Some((sc_preview_svg as SlugHandler, sl.to_string()));
            }
        }
    }
    if let Some(id) = path.strip_prefix("/api/view-prefs/preset/").filter(|s| ok(s)) {
        return (*method == Method::POST).then(|| (view_pref_preset as SlugHandler, id.to_string()));
    }
    if let Some(id) = path.strip_prefix("/api/ai/imagegen/player/jobs/").filter(|s| !s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())) {
        return (*method == Method::DELETE).then(|| (imagegen_player_job_delete as SlugHandler, id.to_string()));
    }
    if let Some(id) = path.strip_prefix("/api/ai/imagegen/jobs/").filter(|s| !s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())) {
        return (*method == Method::DELETE).then(|| (imagegen_job_delete as SlugHandler, id.to_string()));
    }
    if let Some(id) = path.strip_prefix("/api/ai/sessions/").filter(|s| !s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit()) && !(s.len() > 1 && s.starts_with('0'))) {
        return (*method == Method::DELETE).then(|| (ai_chat_session_delete as SlugHandler, id.to_string()));
    }
    // /api/ai/projects/<id>: POST renames / edits the notes, DELETE ungroups the chats and removes the project
    if let Some(id) = path.strip_prefix("/api/ai/projects/").filter(|s| !s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit()) && !(s.len() > 1 && s.starts_with('0'))) {
        return match *method {
            Method::POST => Some((ai_chat_project_edit as SlugHandler, id.to_string())),
            Method::DELETE => Some((ai_chat_project_delete as SlugHandler, id.to_string())),
            _ => None,
        };
    }
    // /api/ai/sessions/<id>/project: POST moves a chat between projects (project_id null = ungroup)
    if let Some(id) = path.strip_prefix("/api/ai/sessions/").and_then(|r| r.strip_suffix("/project")).filter(|s| !s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit()) && !(s.len() > 1 && s.starts_with('0'))) {
        return (*method == Method::POST).then(|| (ai_chat_session_project as SlugHandler, id.to_string()));
    }
    if let Some(id) = path.strip_prefix("/api/kiy/plays/").filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')) {
        return (*method == Method::DELETE).then(|| (kiy_play_delete as SlugHandler, id.to_string()));
    }
    if path == "/api/view-prefs" && *method == Method::DELETE {
        return Some((view_pref_reset_all as SlugHandler, String::new()));
    }
    if let Some(sec) = path.strip_prefix("/api/view-prefs/").filter(|s| ok(s)) {
        return match *method {
            Method::POST => Some((view_pref_save as SlugHandler, sec.to_string())),
            Method::DELETE => Some((view_pref_reset as SlugHandler, sec.to_string())),
            _ => None,
        };
    }
    if let Some(rest) = path.strip_prefix("/api/characters/") {
        if let Some((pc, cid)) = rest.split_once("/hub/companions/") {
            let num = |t: &str| !t.is_empty() && t.len() <= 15 && t.bytes().all(|b| b.is_ascii_digit());
            if num(pc) && num(cid) {
                let key = format!("{pc}/{cid}");
                return match *method {
                    Method::PATCH => Some((hub_companion_edit as SlugHandler, key)),
                    Method::DELETE => Some((hub_companion_remove as SlugHandler, key)),
                    _ => None,
                };
            }
        }
    }
    if path == "/api/spotlight" && *method == Method::GET {
        return Some((spotlight_state as SlugHandler, String::new()));
    }
    if path == "/api/ai/attachments/audio-jobs" && *method == Method::GET {
        return Some((attach_list_get as SlugHandler, String::new()));
    }
    if path == "/api/sessions/{}/live-audio".replace("{}", "").as_str() && *method == Method::GET {
        return Some((live_audio_get as SlugHandler, String::new()));
    }
    if let Some(id) = path.strip_prefix("/api/sessions/") {
        if let Some(tail) = id.strip_suffix("/live-audio") {
            if *method == Method::GET && !tail.is_empty() && tail.len() < 16 && tail.bytes().all(|b| b.is_ascii_digit()) && !(tail.len() > 1 && tail.starts_with('0')) {
                return Some((live_audio_get as SlugHandler, tail.to_string()));
            }
        }
    }
    if let Some(id) = path.strip_prefix("/api/characters/") {
        if let Some(tail) = id.strip_suffix("/hub/companions") {
            if *method == Method::GET && !tail.is_empty() && tail.len() < 16 && tail.bytes().all(|b| b.is_ascii_digit()) && !(tail.len() > 1 && tail.starts_with('0')) {
                return Some((companions_get as SlugHandler, tail.to_string()));
            }
        }
    }
    if let Some(id) = path.strip_prefix("/api/ai/attachments/audio-jobs/") {
        if *method == Method::GET && !id.is_empty() && id.len() < 16 && id.bytes().all(|b| b.is_ascii_digit()) && !(id.len() > 1 && id.starts_with('0')) {
            return Some((attach_status_get as SlugHandler, id.to_string()));
        }
    }
    if let Some(id) = path.strip_prefix("/api/characters/").and_then(|r| r.strip_suffix("/share")) {
        if !id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit()) {
            return match *method {
                Method::POST => Some((share_make as SlugHandler, id.to_string())),
                Method::DELETE => Some((share_revoke as SlugHandler, id.to_string())),
                _ => None,
            };
        }
    }
    if let Some(rest) = path.strip_prefix("/api/saved-views/") {
        if *method == Method::POST && ok(rest) {
            return Some((saved_view_save as SlugHandler, rest.to_string()));
        }
        if let Some((sec, id)) = rest.split_once('/') {
            if *method == Method::DELETE && ok(sec) && !id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit()) {
                return Some((saved_view_delete as SlugHandler, rest.to_string()));
            }
        }
    }
    None
}

fn run(cfg: &Config, method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Response<Body>> {
    let mut by_id = if method == Method::PUT { route_in(PUT_ROUTES, uri.path()) } else { route(uri.path()) };
    // a GET slug route must not be shadowed by a POST-only ROUTES pattern on the same path (route() ignores the
    // method; every ROUTES handler declines a GET body, so preferring the slug route on GET changes nothing else)
    let by_slug = if by_id.is_none() || *method == Method::GET { view_route(method, uri.path()).or_else(|| if matches!(*method, Method::POST | Method::PATCH) { slug_route(uri.path()) } else { None }) } else { None };
    if by_slug.is_some() {
        by_id = None;
    }
    if by_id.is_none() && by_slug.is_none() {
        return None;
    }
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = match crate::layout::build(&db, cfg, method.as_str(), uri, headers, now) {
        Some(p) => p,
        None => return None,
    };
    // One transaction per request, as Python's one commit: a handler that gives up part-way (returns None, and the request goes to
    // Python) must leave nothing behind, or Python would apply the same write a second time
    // a theme import decodes and converts pictures: it starts in a read transaction and takes the write lock itself once they are ready (TH-17 g)
    let deferred = *method == Method::GET || by_id.as_ref().is_some_and(|(h, _)| *h as usize == theme_import as Handler as usize || *h as usize == theme_draft_import as Handler as usize || *h as usize == theme_draft_save as Handler as usize);
    db.execute_batch(if deferred { "BEGIN" } else { "BEGIN IMMEDIATE" }).ok()?;
    let mut ctx = Ctx { cfg, upload: None, created: vec![], removals: vec![], db, p, uri, headers, body };
    // entity writes made by this request are labelled in the entity's history by what the route is (docs/ENTITY_HISTORY.md)
    let label = crate::entity_history::source_for_route(uri.path());
    let answer = crate::entity_history::with_source(label, || match (by_id, by_slug) {
        (Some((h, ids)), _) => h(&mut ctx, &ids),
        (_, Some((h, slug))) => h(&mut ctx, &slug),
        _ => None,
    });
    if answer.is_none() && std::env::var_os("ND_DECLINE_TRACE").is_some() {
        // why did this route decline? the body is usually the answer (docs/RUST_PORT_HANDOFF.md)
        eprintln!("DECLINE {} {} body={}", method.as_str(), uri.path(), String::from_utf8_lossy(body));
    }
    if answer.is_some() && ctx.db.execute_batch("COMMIT").is_ok() {
        ctx.record_uploads();
        ctx.apply_removals();
        return answer;
    }
    let _ = ctx.db.execute_batch("ROLLBACK");
    for f in &ctx.created {
        let _ = std::fs::remove_file(f);
    }
    None
}

/// Entry point: reads the (small) body, tries to answer, and otherwise forwards the request - body included - to Python.
/// The routes that take a theme file, bundle or the editor's document with its new files.
fn theme_upload_path(path: &str) -> bool {
    path.strip_prefix("/worlds/")
        .and_then(|rest| rest.strip_suffix("/theme/import").or_else(|| rest.strip_suffix("/theme/draft/import")).or_else(|| rest.strip_suffix("/theme/draft/save")))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

pub async fn serve(cfg: Arc<Config>, proxy: &Proxy, req: Request<Body>, peer: Option<std::net::SocketAddr>) -> Response<Body> {
    // Next to Python a big body is streamed on to it unread (MAX_BODY). With no Python behind the gateway there is nowhere to send it, so a long text (the world's Rules,
    // an entity's body, a pasted chapter) is read here up to 16 MiB instead of being refused as "not available".
    let mut limit = if crate::config::python_free() { 16 * 1024 * 1024 } else { MAX_BODY };
    // TH-09: a theme bundle is a file in a multipart form, a little larger than the bundle itself
    if theme_upload_path(req.uri().path()) {
        limit = limit.max(crate::theme::limits::THEME_BUNDLE_MAX_BYTES + 1024 * 1024);
    }
    // a body of known, small length - or none at all (no Content-Length and no Transfer-Encoding: a DELETE, a bare POST)
    let small = match req.headers().get(header::CONTENT_LENGTH) {
        Some(v) => v.to_str().ok().and_then(|v| v.parse::<usize>().ok()).map_or(false, |n| n <= limit),
        None => req.headers().get(header::TRANSFER_ENCODING).is_none(),
    };
    if !small {
        return proxy.forward(req, peer).await;
    }
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, limit).await else {
        return Response::builder().status(StatusCode::BAD_REQUEST).body(Body::empty()).unwrap();
    };
    let (method, uri, headers) = (parts.method.clone(), parts.uri.clone(), parts.headers.clone());
    let b = bytes.clone();
    let answer = tokio::task::spawn_blocking(move || run(&cfg, &method, &uri, &headers, &b)).await.ok().flatten();
    match answer {
        Some(r) => r,
        None => proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await,
    }
}

// ── helpers ──────────────────────────────────────────────────────────────────

fn s(t: &str) -> Sql {
    Sql::Text(t.to_string())
}

fn strip(t: &str) -> String {
    nd_render::text::py_strip(t).to_string()
}

/// `str(form.get(name, default)).strip() or fallback`
fn field_or(f: &Form, name: &str, default: &str, fallback: &str) -> String {
    let v = strip(f.get(name).unwrap_or(default));
    if v.is_empty() { fallback.to_string() } else { v }
}

/// `int(form[name]) if form.get(name) else None` with int()'s whitespace and sign accepted; a junk
/// value is Python's uncaught ValueError (a 500 — decline, Err); Unicode digits Python accepts are
/// also decline (Forward)
fn opt_int_field(f: &Form, name: &str) -> Result<Option<i64>, ()> {
    match f.get(name) {
        None | Some("") => Ok(None),
        Some(v) => match py_int_str(v) {
            PyIntStr::Ok(i) => Ok(Some(i)),
            PyIntStr::Invalid | PyIntStr::Forward => Err(()),
        },
    }
}

/// `raw if json.loads(raw) succeeds else "[]"` - text this parser rejects but Python might read (NaN...) is Python's call
fn links_json(f: &Form) -> Option<String> {
    let raw = match f.get("linked_entities_json") {
        None | Some("") => "[]",
        Some(v) => v,
    };
    // json.loads decides: what it reads (bare NaN / Infinity) is stored verbatim, what it raises on
    // becomes "[]" — Python's own fallback, never a decline
    if serde_json::from_str::<Value>(raw).is_err() {
        let stripped = raw.replace("NaN", "null").replace("Infinity", "null");
        if serde_json::from_str::<Value>(stripped.as_str()).is_err() {
            return Some("[]".to_string());
        }
    }
    Some(raw.to_string())
}

fn row(db: &Connection, sql: &str, id: i64) -> Option<Map<String, Value>> {
    db.query_row(sql, [id], |r| crate::layout::row_map(r)).ok()
}

mod quests;
use quests::*;

mod facts;
use facts::*;

mod tables;
pub use tables::*;

mod calendar;
use calendar::*;

mod boards;
use boards::*;

mod sessions;
use sessions::*;

mod entity_links;
use entity_links::*;

mod groups;
use groups::*;

mod board_gen;
pub(crate) mod stats_tab;
use board_gen::*;

#[macro_use]
mod parties;
pub(crate) use parties::*;

#[macro_use]
mod characters;
pub use characters::*;

mod calendar_settings;
pub(crate) use calendar_settings::*;

mod media_libraries;
use media_libraries::*;

mod albums;
use albums::*;

mod session_media;
pub(crate) use session_media::*;

mod upload_parts;
use upload_parts::*;

mod entity_admin;
pub(crate) use entity_admin::*;

mod saved_layouts;
pub(crate) use saved_layouts::*;

mod chat_projects;
use chat_projects::*;

mod world_admin;
pub(crate) use world_admin::*;

mod markup;
use markup::*;

mod image_maps;
use image_maps::*;

mod media_rename;
use media_rename::*;

mod toolbar_uploads;
use toolbar_uploads::*;

mod char_share;
use char_share::*;

mod abilities;
pub use abilities::*;

mod spotlight;
use spotlight::*;

mod combat;
pub(crate) use combat::*;

mod cartographer_play;
pub(crate) use cartographer_play::*;

mod display;
use display::*;

mod schematic_player;
pub use schematic_player::*;

mod hub;
pub(crate) use hub::*;

mod player_cockpit;
pub use player_cockpit::*;

mod player_scene;
pub use player_scene::*;

mod sheet_page;
pub use sheet_page::*;

mod ai_attach;
pub(crate) use ai_attach::*;

mod settings_saves;
use settings_saves::*;

mod props;
pub(crate) use props::*;

mod entity_media;
use entity_media::*;
