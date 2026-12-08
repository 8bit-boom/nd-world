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
    ("/worlds/{}/theme/clear", theme_clear),
    ("/worlds/{}/theme/import", theme_import),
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
        let answer = match &slug {
            Some((sh, sl)) => sh(&mut ctx, sl),
            None => h(&mut ctx, &ids),
        };
        if answer.is_some() && ctx.db.execute_batch("COMMIT").is_ok() {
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
    ("/api/maps/", "/overlay", map_overlay_save)];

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
    db.execute_batch(if *method == Method::GET { "BEGIN" } else { "BEGIN IMMEDIATE" }).ok()?;
    let mut ctx = Ctx { cfg, upload: None, created: vec![], removals: vec![], db, p, uri, headers, body };
    let answer = match (by_id, by_slug) {
        (Some((h, ids)), _) => h(&mut ctx, &ids),
        (_, Some((h, slug))) => h(&mut ctx, &slug),
        _ => None,
    };
    if answer.is_none() && std::env::var_os("ND_DECLINE_TRACE").is_some() {
        // why did this route decline? the body is usually the answer (docs/RUST_PORT_HANDOFF.md)
        eprintln!("DECLINE {} {} body={}", method.as_str(), uri.path(), String::from_utf8_lossy(body));
    }
    if answer.is_some() && ctx.db.execute_batch("COMMIT").is_ok() {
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
pub async fn serve(cfg: Arc<Config>, proxy: &Proxy, req: Request<Body>, peer: Option<std::net::SocketAddr>) -> Response<Body> {
    // Next to Python a big body is streamed on to it unread (MAX_BODY). With no Python behind the gateway there is nowhere to send it, so a long text (the world's Rules,
    // an entity's body, a pasted chapter) is read here up to 16 MiB instead of being refused as "not available".
    let limit = if crate::config::python_free() { 16 * 1024 * 1024 } else { MAX_BODY };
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

// ── quests (app/routers/quests.py) ───────────────────────────────────────────

/// The quest by id and the viewer's right to edit it (`world_can_edit_row` on the quest's own world): Ok(quest), or Err(Python's 404 / 403).
/// A GM edits any world's quest; anyone else only the active world's.
fn editable_quest(c: &Ctx, id: i64) -> Option<Result<Map<String, Value>, Response<Body>>> {
    let Some(q) = row(&c.db, "SELECT * FROM quests WHERE id = ?1", id) else {
        return Some(Err(crate::idpages::refusal(404)));
    };
    if !c.p.is_gm && q.get("world_id")?.as_i64() != c.world_id() {
        return None;
    }
    let allowed = if c.p.is_gm { true } else { c.can_edit_row("quests", q.get("created_by_user_id").and_then(|v| v.as_i64()))? };
    Some(if allowed { Ok(q) } else { Err(crate::idpages::refusal(403)) })
}

fn quest_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("quests")? {
        return None;
    }
    let parent = opt_int_field(&f, "parent_id").ok()?;
    let party = opt_int_field(&f, "assigned_party_id").ok()?;
    let owner = if c.p.is_gm || c.is_assistant() { Sql::Null } else { Sql::Integer(c.p.user_id) };
    let id = orm::insert(
        &c.db,
        "quests",
        &[
            ("world_id", Sql::Integer(wid)),
            ("title", s(&field_or(&f, "title", "", "Untitled Quest"))),
            ("status", s(&field_or(&f, "status", "active", "active"))),
            ("category", s(&field_or(&f, "category", "main", "main"))),
            ("summary", s(&strip(f.get("summary").unwrap_or("")))),
            ("body", s(f.get("body").unwrap_or(""))),
            ("parent_id", parent.map_or(Sql::Null, Sql::Integer)),
            ("assigned_party_id", party.map_or(Sql::Null, Sql::Integer)),
            ("created_by_user_id", owner),
            ("linked_entities_json", s(&links_json(&f)?)),
        ],
    )?;
    redirect(&format!("/quests/{id}"))
}

fn quest_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let f = c.form()?;
    let q = match editable_quest(c, id)? {
        Ok(q) => q,
        Err(r) => return Some(r),
    };
    let old_title = q.get("title")?.as_str()?.to_string();
    let title = field_or(&f, "title", &old_title, &old_title);
    let parent = match f.get("parent_id") {
        None | Some("") => None,
        Some(v) => Some(py_int(v)?).filter(|p| *p != id),
    };
    let party = opt_int_field(&f, "assigned_party_id").ok()?;
    let links = links_json(&f)?;
    orm::update(
        &c.db,
        "quests",
        id,
        &[
            ("title", s(&title)),
            ("status", s(&field_or(&f, "status", "active", "active"))),
            ("category", s(&field_or(&f, "category", "main", "main"))),
            ("summary", s(&strip(f.get("summary").unwrap_or("")))),
            ("body", s(f.get("body").unwrap_or(""))),
            ("parent_id", parent.map_or(Sql::Null, Sql::Integer)),
            ("assigned_party_id", party.map_or(Sql::Null, Sql::Integer)),
            ("linked_entities_json", s(&links)),
        ],
    )?;
    redirect(&format!("/quests/{id}?saved=1"))
}

fn quest_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    if let Err(r) = editable_quest(c, id)? {
        return Some(r);
    }
    orm::bulk_update(&c.db, "quests", &[("parent_id", Sql::Null)], "quests.parent_id = ?", &[Sql::Integer(id)])?;
    c.db.execute("DELETE FROM main.quests WHERE id = ?1", [id]).ok()?;
    redirect("/quests")
}

fn quest_status(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let body = c.json()?;
    let q = match editable_quest(c, id)? {
        Ok(q) => q,
        Err(r) => return Some(r),
    };
    let status = match body.get("status") {
        None => String::new(),
        Some(Value::String(v)) => strip(v),
        Some(_) => return None, // str() of another JSON type ("None", "True", "[1, 2]"): Python's call
    };
    let mut current = q.get("status").cloned().unwrap_or(Value::Null);
    if !status.is_empty() {
        orm::update(&c.db, "quests", id, &[("status", s(&status))])?;
        orm::touch(&c.db, q.get("world_id")?.as_i64()?)?;
        current = json!(status);
    }
    json_response(&json!({"status": current}))
}

// ── facts (app/routers/facts.py) ─────────────────────────────────────────────

/// `_safe_next`: "/facts" or "/sessions/<digits>", else "/facts" (None: a value Python's regex might read differently)
fn facts_next(f: &Form) -> Option<String> {
    let v = f.get("next").unwrap_or("");
    if !v.is_ascii() {
        return None;
    }
    let ok = v == "/facts" || v.strip_prefix("/sessions/").map_or(false, |d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
    Some(if ok { v.to_string() } else { "/facts".to_string() })
}

/// `_normalize_tags_field` for a form value (text or nothing)
fn fact_tags(f: &Form) -> Sql {
    match f.get("tags").map(strip) {
        Some(t) if !t.is_empty() => s(&t),
        _ => Sql::Null,
    }
}

fn fact_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("facts")? {
        return None;
    }
    let next = facts_next(&f)?;
    let content = strip(f.get("content").unwrap_or(""));
    if content.is_empty() {
        return redirect(&next);
    }
    let session = opt_int_field(&f, "game_session_id").ok()?;
    orm::insert(
        &c.db,
        "facts",
        &[
            ("world_id", Sql::Integer(wid)),
            ("game_session_id", session.map_or(Sql::Null, Sql::Integer)),
            ("content", s(&content)),
            ("visible_to_players", Sql::Integer(f.has("visible_to_players") as i64)),
            ("tags", fact_tags(&f)),
            ("author_id", Sql::Integer(c.p.user_id)),
            ("updated_at", s(&orm::now_stamp())),
        ],
    )?;
    redirect(&next)
}

/// The fact by id, in the viewer's active world, and the right to edit facts there
fn editable_fact(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let fact = row(&c.db, "SELECT * FROM facts WHERE id = ?1", id)?;
    if fact.get("world_id")?.as_i64() != c.world_id() || !c.can_edit_section("facts")? {
        return None;
    }
    Some(fact)
}

fn fact_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let f = c.form()?;
    editable_fact(c, id)?;
    let next = facts_next(&f)?;
    let content = strip(f.get("content").unwrap_or(""));
    let session = opt_int_field(&f, "game_session_id").ok()?;
    let mut set: Vec<(&str, Sql)> = vec![];
    if !content.is_empty() {
        set.push(("content", s(&content)));
    }
    set.push(("visible_to_players", Sql::Integer(f.has("visible_to_players") as i64)));
    set.push(("tags", fact_tags(&f)));
    if let Some(sid) = session {
        set.push(("game_session_id", Sql::Integer(sid)));
    }
    set.push(("updated_at", s(&orm::now_stamp())));
    orm::update(&c.db, "facts", id, &set)?;
    redirect(&next)
}

fn fact_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let next = facts_next(&c.form()?)?;
    editable_fact(c, id)?;
    let wid = c.world_id()?;
    c.db.execute("DELETE FROM main.facts WHERE id = ?1", [id]).ok()?;
    // _bump_recap_content_touch: the world's recap-staleness watermark (a deleted fact leaves no row to timestamp)
    orm::update(&c.db, "worlds", wid, &[("recap_content_touch", s(&orm::now_stamp()))])?;
    redirect(&next)
}

// ── random tables (app/routers/tables.py) ────────────────────────────────────

/// `_slugify`: lowercase ASCII words joined by "-", at most 50 characters, unique over every table ("-2", "-3", ...); None for a non-ASCII
/// name (Python lowercases first, which can turn a non-ASCII letter into an ASCII one)
pub fn table_slug_pub(db: &Connection, name: &str) -> Option<String> {
    table_slug(db, name)
}

fn table_slug(db: &Connection, name: &str) -> Option<String> {
    let mut slug = String::new();
    let mut dash = false;
    for ch in crate::textfold::ascii_fold(name).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let base: String = slug.trim_matches('-').chars().take(50).collect();
    let base = if base.is_empty() { "table".to_string() } else { base };
    let taken = |sl: &str| -> Option<bool> {
        db.query_row("SELECT count(*) FROM random_tables WHERE slug = ?1", [sl], |r| r.get::<_, i64>(0)).ok().map(|n| n > 0)
    };
    let mut slug = base.clone();
    let mut n = 2;
    while taken(&slug)? {
        slug = format!("{base}-{n}");
        n += 1;
    }
    Some(slug)
}

/// `str(form.get("entries_json", "[]") or "[]")` kept when it parses as JSON, else "[]"
fn entries_json(f: &Form) -> Option<String> {
    let raw = match f.get("entries_json") {
        None | Some("") => "[]",
        Some(v) => v,
    };
    if serde_json::from_str::<Value>(raw).is_ok() {
        return Some(raw.to_string());
    }
    // Python: json.loads raises -> raw_entries = "[]" (a 303 with the entries reset); what it READS
    // (bare NaN / Infinity, detected by re-parsing with the tokens nulled) is stored verbatim, as
    // Python stores the raw text
    let python_ok = {
        let stripped = raw.replace("NaN", "null").replace("Infinity", "null");
        serde_json::from_str::<Value>(stripped.as_str()).is_ok()
    };
    if python_ok {
        return Some(raw.to_string());
    }
    Some("[]".to_string())
}

fn table_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("tables")? {
        return None;
    }
    let name = field_or(&f, "name", "", "Unnamed Table");
    let owner = if c.p.is_gm || c.is_assistant() { Sql::Null } else { Sql::Integer(c.p.user_id) };
    let slug = table_slug(&c.db, &name)?;
    let id = orm::insert(
        &c.db,
        "random_tables",
        &[
            ("world_id", Sql::Integer(wid)),
            ("name", s(&name)),
            ("slug", s(&slug)),
            ("category", s(&field_or(&f, "category", "", "general"))),
            ("description", s(&strip(f.get("description").unwrap_or("")))),
            ("is_builtin", Sql::Integer(0)),
            ("entries_json", s(&entries_json(&f)?)),
            ("created_by_user_id", owner),
        ],
    )?;
    redirect(&format!("/tables/{id}/edit"))
}

/// The table by id and the viewer's right to edit it (`_can_edit_table_row`, judged by the table's own world): Ok(table), or Err(Python's
/// 404 / 403 answer). A GM edits any world's table; anyone else only a global one or the active world's (their role elsewhere is not known here).
fn editable_table(c: &Ctx, id: i64, builtin_delete: bool) -> Option<Result<Map<String, Value>, Response<Body>>> {
    let Some(t) = row(&c.db, "SELECT * FROM random_tables WHERE id = ?1", id) else {
        return Some(Err(crate::idpages::refusal(404)));
    };
    if builtin_delete && t.get("is_builtin").and_then(|v| v.as_i64()).unwrap_or(0) != 0 {
        return Some(Err(crate::ai_more::detail(StatusCode::FORBIDDEN, "Cannot delete built-in tables")));
    }
    match t.get("world_id").and_then(|v| v.as_i64()) {
        None => {}
        Some(w) if Some(w) == c.world_id() || c.p.is_gm => {}
        Some(_) => return None,
    }
    if crate::pages::can_edit_table_row(&c.db, &c.p, &t)? {
        Some(Ok(t))
    } else {
        Some(Err(crate::idpages::refusal(403)))
    }
}

fn table_update(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let f = c.form()?;
    let t = match editable_table(c, id, false)? {
        Ok(t) => t,
        Err(r) => return Some(r),
    };
    let mut set: Vec<(&str, Sql)> = vec![];
    let name;
    if t.get("is_builtin").and_then(|v| v.as_i64()).unwrap_or(0) == 0 {
        let old = t.get("name")?.as_str()?.to_string();
        name = field_or(&f, "name", &old, &old);
        set.push(("name", s(&name)));
        set.push(("category", s(&field_or(&f, "category", "", "general"))));
        set.push(("description", s(&strip(f.get("description").unwrap_or("")))));
    }
    set.push(("entries_json", s(&entries_json(&f)?)));
    orm::update(&c.db, "random_tables", id, &set)?;
    redirect(&format!("/tables/{id}/edit?saved=1"))
}

fn table_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    if let Err(r) = editable_table(c, id, true)? {
        return Some(r);
    }
    c.db.execute("DELETE FROM random_tables WHERE id = ?1", [id]).ok()?;
    redirect("/tables")
}

fn table_roll(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use rand::Rng;
    let t = row(&c.db, "SELECT * FROM random_tables WHERE id = ?1", ids[0])?;
    // world_row_visible: a global table, or one of the viewer's active world with the section open to them
    if let Some(w) = t.get("world_id").and_then(|v| v.as_i64()) {
        let world = c.p.world.clone()?;
        if Some(w) != c.world_id() || !crate::pages::section_ok(&c.p, Some(&world), "tables")? {
            return None;
        }
    }
    let raw = t.get("entries_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let entries = serde_json::from_str::<Value>(raw).ok()?.as_array()?.clone();
    if entries.is_empty() {
        return None;
    }
    // weights: max(0, int(e.get("weight", 1) or 1)) - whole numbers only here
    let mut weights = vec![];
    for e in &entries {
        let e = e.as_object()?;
        let w = match e.get("weight") {
            None | Some(Value::Null) => 1,
            Some(Value::Number(n)) if n.is_i64() => match n.as_i64()? {
                0 => 1,
                x => x.max(0),
            },
            Some(Value::Bool(false)) => 1,
            _ => return None,
        };
        weights.push(w);
    }
    let sum: i64 = weights.iter().sum();
    let total = if sum == 0 { entries.len() as i64 } else { sum };
    if sum == 0 {
        weights = vec![1; entries.len()];
    }
    let mut rng = rand::thread_rng();
    let roll = rng.gen_range(1..=total);
    let pick_sum: i64 = weights.iter().sum();
    let mut x = rng.gen_range(0..pick_sum);
    let mut chosen = &entries[entries.len() - 1];
    for (e, w) in entries.iter().zip(&weights) {
        if x < *w {
            chosen = e;
            break;
        }
        x -= w;
    }
    let label = chosen.get("label").cloned().unwrap_or(json!(""));
    json_response(&json!({"result": label, "roll": roll, "total": total}))
}

// ── calendar (app/routers/calendar.py) ───────────────────────────────────────

/// `_safe_int(value, default)` for a JSON value: whole numbers and missing / null only (anything else - a float, text, a bool - is
/// read by Python's int() in its own way: Python's call)
/// `_safe_int(value, default)` = int(value) with the fallback on anything int() raises on (junk
/// text, containers); a bool is 1/0, a float truncs, int()-readable text parses, Unicode digits are
/// Python's (decline)
fn safe_int_json(v: Option<&Value>, default: i64) -> Option<i64> {
    match v {
        None | Some(Value::Null) => Some(default),
        Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite() && f.abs() < 9e15).map(|f| f.trunc() as i64),
        Some(Value::Bool(x)) => Some(*x as i64),
        Some(Value::String(t)) => match py_int_str(t) {
            PyIntStr::Ok(i) => Some(i),
            PyIntStr::Invalid => Some(default),
            PyIntStr::Forward => None,
        },
        Some(_) => Some(default),
    }
}

/// `int(body[k]) if body.get(k) else None` for a JSON value
fn opt_int_json(v: Option<&Value>) -> Result<Option<i64>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) if n.is_i64() => Ok(match n.as_i64() {
            Some(0) => None,
            x => x,
        }),
        Some(Value::String(t)) if t.is_empty() => Ok(None),
        Some(Value::String(t)) => py_int(t).map(Some).ok_or(()),
        Some(Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(1)),
        Some(_) => Err(()),
    }
}

/// `str(body.get(k, default))` for text (or a missing key)
fn json_text<'a>(b: &'a Map<String, Value>, k: &str, default: &'a str) -> Option<&'a str> {
    match b.get(k) {
        None => Some(default),
        Some(Value::String(t)) => Some(t),
        Some(_) => None, // str() of another value: a leaked borrowed default is impossible — callers use json_text_val
    }
}

/// `str(body.get(k, default))` owned: numbers their spelling, containers their repr, null "None"
fn json_text_val(b: &Map<String, Value>, k: &str, default: &str) -> Option<String> {
    Some(match b.get(k) {
        None => default.to_string(),
        Some(v) => py_str_val(v)
            .or_else(|| match v {
                Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(v)),
                _ => None,
            })?,
    })
}

/// `_can_manage_calendar`: calendar edit rights, GM or assistant
fn can_manage_calendar(c: &Ctx) -> Option<bool> {
    Some(c.can_edit_section("calendar")? && (c.p.is_gm || c.is_assistant()))
}

fn calendar_event_add(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("calendar")? {
        return None;
    }
    let (_, days, _) = crate::calendar::for_write(&c.db, wid)?;
    let day = crate::calendar::clamp_day(&days, safe_int_json(body.get("day"), 1)?);
    let title = strip(&json_text_val(&body, "title", "")?);
    let title = if title.is_empty() { "Event".to_string() } else { title };
    // int(body[k]) if body.get(k) else None: a bool is 1/0, int()-readable text parses, junk text is
    // an uncaught ValueError (a 500: Python's — decline)
    let id_of = |k: &str| -> Option<Sql> {
        match opt_int_json(body.get(k)) {
            Ok(v) => Some(v.map_or(Sql::Null, Sql::Integer)),
            Err(()) => None,
        }
    };
    let owner = if c.p.is_gm || c.is_assistant() { Sql::Null } else { Sql::Integer(c.p.user_id) };
    let id = orm::insert(
        &c.db,
        "calendar_events",
        &[
            ("world_id", Sql::Integer(wid)),
            ("day", Sql::Integer(day)),
            ("title", s(&title)),
            ("notes", s(&json_text_val(&body, "notes", "")?)),
            ("entity_id", id_of("entity_id")?),
            ("session_id", id_of("session_id")?),
            ("character_id", id_of("character_id")?),
            ("party_id", id_of("party_id")?),
            ("color", s(&json_text_val(&body, "color", "#4488ff")?)),
            ("created_by_user_id", owner),
        ],
    )?;
    json_response(&json!({"id": id, "day": day, "title": title}))
}

fn calendar_event_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let ev = row(&c.db, "SELECT * FROM calendar_events WHERE id = ?1", ids[0])?;
    if ev.get("world_id")?.as_i64() != c.world_id() || !c.can_edit_row("calendar", ev.get("created_by_user_id").and_then(|v| v.as_i64()))? {
        return None;
    }
    c.db.execute("DELETE FROM main.calendar_events WHERE id = ?1", [ids[0]]).ok()?;
    json_response(&json!({"ok": true}))
}

/// Writes the calendar's config back as `json.dumps(config)` does
fn save_calendar(db: &Connection, wid: i64, config: &Value) -> Option<()> {
    let id: i64 = db.query_row("SELECT id FROM world_calendars WHERE world_id = ?1 ORDER BY id LIMIT 1", [wid], |r| r.get(0)).ok()?;
    orm::update(db, "world_calendars", id, &[("config_json", s(&nd_render::py_dumps(config)))])?;
    Some(())
}

fn calendar_advance(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let (mut config, days, _) = crate::calendar::for_write(&c.db, wid)?;
    let delta = safe_int_json(body.get("days"), 1)?;
    let stored = safe_int_json(config.get("current_day"), 1)?;
    let day = crate::calendar::clamp_day(&days, stored.checked_add(delta)?);
    config.as_object_mut()?.insert("current_day".into(), json!(day));
    save_calendar(&c.db, wid, &config)?;
    let (y, m, d) = crate::calendar::resolve(&days, day);
    json_response(&json!({"current_day": day, "year": y, "month_idx": m, "dom": d}))
}

/// `POST /api/calendar/moon-colors`: `{moons: [{index, color?, dark_color?}]}` - the colour a moon is lit in and the colour of its dark side, from the calendar
/// itself. Colours are `#rgb` / `#rrggbb`; `dark_color: ""` goes back to the theme's. Whoever may manage the calendar.
fn calendar_moon_colors(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let Some(Value::Array(changes)) = body.get("moons") else { return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "moons must be a list of {index, color, dark_color}")) };
    let (mut config, _, _) = crate::calendar::for_write(&c.db, wid)?;
    let moons = config.as_object_mut()?.get_mut("moons").and_then(|m| m.as_array_mut());
    let Some(moons) = moons else { return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "This calendar has no moons")) };
    for ch in changes {
        let Some(i) = ch.get("index").and_then(|v| v.as_i64()).filter(|i| *i >= 0 && (*i as usize) < moons.len()) else {
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "No such moon"));
        };
        let moon = moons[i as usize].as_object_mut()?;
        for key in ["color", "dark_color"] {
            if let Some(v) = ch.get(key) {
                let raw = v.as_str().unwrap_or("");
                let ok = crate::calendar::clean_color(raw);
                if !ok.is_empty() {
                    moon.insert(key.into(), json!(ok));
                } else if key == "dark_color" && raw.trim().is_empty() {
                    moon.insert(key.into(), json!(""));
                } else {
                    return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "A colour is #rgb or #rrggbb"));
                }
            }
        }
    }
    save_calendar(&c.db, wid, &config)?;
    json_response(&json!({"ok": true, "moons": config["moons"]}))
}

fn calendar_set_date(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let (mut config, days, _) = crate::calendar::for_write(&c.db, wid)?;
    let year = safe_int_json(body.get("year"), 1)?.clamp(1, crate::calendar::MAX_YEAR_PUB);
    let idx = safe_int_json(body.get("month_idx"), 0)?.clamp(0, days.len() as i64 - 1) as usize;
    let dom = safe_int_json(body.get("dom"), 1)?.min(days[idx]).max(1);
    let day = crate::calendar::start_of(&days, year, idx) + dom - 1;
    config.as_object_mut()?.insert("current_day".into(), json!(day));
    save_calendar(&c.db, wid, &config)?;
    json_response(&json!({"current_day": day, "year": year, "month_idx": idx, "dom": dom}))
}

// ── investigation boards (app/main.py) ───────────────────────────────────────

/// A FastAPI `Form(default)` parameter: an empty value counts as missing (None = required and missing: FastAPI's 422)
fn form_param<'a>(f: &'a Form, name: &str, default: Option<&'a str>) -> Option<&'a str> {
    match f.get(name) {
        Some(v) if !v.is_empty() => Some(v),
        _ => default,
    }
}

fn board_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("boards")? {
        return None;
    }
    let name = form_param(&f, "name", None)?.to_string();
    let mut slug = String::new();
    let mut dash = false;
    for ch in crate::textfold::ascii_fold(&name).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let base = slug.trim_matches('-').to_string();
    let base = if base.is_empty() { "board".to_string() } else { base };
    let taken = |sl: &str| -> Option<bool> { c.db.query_row("SELECT count(*) FROM invest_boards WHERE slug = ?1", [sl], |r| r.get::<_, i64>(0)).ok().map(|n| n > 0) };
    let mut slug = base.clone();
    let mut i = 2;
    while taken(&slug)? {
        slug = format!("{base}-{i}");
        i += 1;
    }
    orm::insert(
        &c.db,
        "invest_boards",
        &[
            ("world_id", Sql::Integer(wid)),
            ("name", s(&name)),
            ("slug", s(&slug)),
            ("description", s(form_param(&f, "description", Some(""))?)),
            ("canvas_bg", s(form_param(&f, "canvas_bg", Some("cork"))?)),
        ],
    )?;
    redirect(&format!("/boards/{slug}"))
}

/// The board by slug with the viewer's edit rights over it: Ok(board), or Err(answer) for Python's 404 / 403 (None: Python decides).
/// A GM edits any world's board; anyone else only the active world's, where the section must be open to them at the edit tier.
fn editable_board(c: &Ctx, slug: &str) -> Option<Result<Map<String, Value>, Response<Body>>> {
    let Ok(b) = c.db.query_row("SELECT * FROM invest_boards WHERE slug = ?1 ORDER BY id LIMIT 1", [slug], |r| crate::layout::row_map(r)) else {
        return Some(Err(crate::idpages::refusal(404)));
    };
    if c.p.is_gm {
        return Some(Ok(b));
    }
    if b.get("world_id")?.as_i64() != c.world_id() {
        return None;
    }
    if !c.can_edit_section("boards")? {
        return Some(Err(crate::idpages::refusal(403)));
    }
    Some(Ok(b))
}

fn board_save(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = match editable_board(c, slug)? {
        Ok(b) => b,
        Err(r) => return Some(r),
    };
    let body = c.json()?;
    let pick = |k: &str| body.get(k).cloned().unwrap_or(json!([]));
    let mut nodes = Map::new();
    nodes.insert("nodes".into(), pick("nodes"));
    nodes.insert("groups".into(), pick("groups"));
    orm::update(
        &c.db,
        "invest_boards",
        b.get("id")?.as_i64()?,
        &[("nodes_json", s(&nd_render::py_dumps(&Value::Object(nodes)))), ("edges_json", s(&nd_render::py_dumps(&pick("edges"))))],
    )?;
    json_response(&json!({"ok": true}))
}

fn board_delete(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = match editable_board(c, slug)? {
        Ok(b) => b,
        Err(r) => return Some(r),
    };
    c.db.execute("DELETE FROM main.invest_boards WHERE id = ?1", [b.get("id")?.as_i64()?]).ok()?;
    redirect("/boards")
}

// ── sessions (app/routers/sessions.py) ───────────────────────────────────────

/// `int(form.get(name) or default)`
fn int_or(f: &Form, name: &str, default: i64) -> Option<i64> {
    match f.get(name) {
        None | Some("") => Some(default),
        Some(v) => py_int(v),
    }
}

fn session_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("sessions")? {
        return None;
    }
    let date = strip(f.get("session_date").unwrap_or(""));
    let id = orm::insert(
        &c.db,
        "game_sessions",
        &[
            ("world_id", Sql::Integer(wid)),
            ("title", s(&field_or(&f, "title", "", "Untitled Session"))),
            ("session_num", Sql::Integer(int_or(&f, "session_num", 1)?)),
            ("session_date", if date.is_empty() { Sql::Null } else { s(&date) }),
            ("summary", s(f.get("summary").unwrap_or(""))),
            ("party_id", opt_int_field(&f, "party_id").ok()?.map_or(Sql::Null, Sql::Integer)),
            ("xp_awarded", Sql::Integer(int_or(&f, "xp_awarded", 0)?)),
        ],
    )?;
    redirect(&format!("/sessions/{id}"))
}

/// The session by id, of the viewer's active world, with session edit rights there (`_require_edit_section` by membership)
fn editable_session(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let gs = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", id)?;
    // Python checks the SESSION'S own world (`_require_edit_section(request, db.get(World, gs.world_id))`), not the active one: a GM saving a recap from a page
    // opened with ?w=<world> (the save request carries no ?w=, so the active world falls back to the cookie's) must not be refused
    if c.p.is_gm {
        return Some(gs);
    }
    if gs.get("world_id")?.as_i64() != c.world_id() || !c.can_edit_section("sessions")? {
        return None;
    }
    Some(gs)
}

fn session_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let f = c.form()?;
    let gs = editable_session(c, id)?;
    let old_title = gs.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let old_num = gs.get("session_num").and_then(|v| v.as_i64())?;
    let date = strip(f.get("session_date").unwrap_or(""));
    // npc_entity_ids: entity ids, and "pc:<id>" for player characters (each list in the order given)
    let (mut ents, mut pcs) = (vec![], vec![]);
    for v in f.0.iter().filter(|(k, _)| k == "npc_entity_ids").map(|(_, v)| v.as_str()) {
        match v.strip_prefix("pc:") {
            Some(p) => pcs.push(py_int(p)?),
            None => ents.push(py_int(v)?),
        }
    }
    let name_of = |table: &str, i: i64| -> Value {
        c.db.query_row(&format!("SELECT name FROM {table} WHERE id = ?1"), [i], |r| r.get::<_, Option<String>>(0)).ok().flatten().map_or(json!(""), |n| json!(n))
    };
    let mut npcs = vec![];
    for i in &ents {
        npcs.push(json!({"entity_id": i, "name": name_of("entities", *i), "kind": "entity"}));
    }
    for i in &pcs {
        npcs.push(json!({"entity_id": i, "name": name_of("player_characters", *i), "kind": "player_character"}));
    }
    orm::update(
        &c.db,
        "game_sessions",
        id,
        &[
            ("title", s(&field_or(&f, "title", &old_title, &old_title))),
            ("session_num", Sql::Integer(int_or(&f, "session_num", old_num)?)),
            ("session_date", if date.is_empty() { Sql::Null } else { s(&date) }),
            ("summary", s(f.get("summary").unwrap_or(""))),
            ("party_id", opt_int_field(&f, "party_id").ok()?.map_or(Sql::Null, Sql::Integer)),
            ("npcs_json", s(&nd_render::py_dumps(&Value::Array(npcs)))),
        ],
    )?;
    redirect(&format!("/sessions/{id}?saved=1"))
}

/// The session's prep list (`json.loads(gs.prep_json or "[]")`) - a list, or Python's call
fn prep_list(gs: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = gs.get("prep_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

fn save_prep(c: &Ctx, id: i64, prep: Vec<Value>) -> Option<Response<Body>> {
    let v = Value::Array(prep);
    orm::update(&c.db, "game_sessions", id, &[("prep_json", s(&nd_render::py_dumps(&v)))])?;
    json_response(&json!({"prep": v}))
}

fn prep_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let gs = editable_session(c, ids[0])?;
    // int(body.get("index", -1)): a missing key is -1; null (int(None)) and other types are Python's
    let idx = match body.get("index") {
        None => -1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        Some(_) => return None,
    };
    let mut prep = prep_list(&gs)?;
    if idx >= 0 && (idx as usize) < prep.len() {
        let item = prep[idx as usize].as_object_mut()?;
        let done = match item.get("done") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) => true,
            _ => return None, // `not` of another value: Python's truthiness rules
        };
        item.insert("done".into(), json!(!done));
    }
    save_prep(c, ids[0], prep)
}

fn prep_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let gs = editable_session(c, ids[0])?;
    let task = strip(json_text(&body, "task", "")?);
    let mut prep = prep_list(&gs)?;
    if !task.is_empty() {
        prep.push(json!({"task": task, "done": false}));
    }
    save_prep(c, ids[0], prep)
}

fn prep_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = editable_session(c, ids[0])?;
    let mut prep = prep_list(&gs)?;
    let idx = ids[1];
    if idx >= 0 && (idx as usize) < prep.len() {
        prep.remove(idx as usize);
    }
    save_prep(c, ids[0], prep)
}

// ── entity links and notes (app/main.py; auth_gate lets only the GM / assistants reach these) ──

/// The entity by id, when it is of the viewer's active world (another world's is Python's)
fn world_entity(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let e = row(&c.db, "SELECT * FROM entities WHERE id = ?1", id)?;
    (e.get("world_id")?.as_i64() == c.world_id()).then_some(e)
}

fn entity_link(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (src, tgt) = (world_entity(c, ids[0])?, world_entity(c, ids[1])?);
    if src.get("world_id") != tgt.get("world_id") {
        return None;
    }
    c.db.execute("INSERT OR IGNORE INTO entity_links (source_id, target_id) VALUES (?1, ?2)", [ids[0], ids[1]]).ok()?;
    redirect(&format!("/entity/{}", ids[0]))
}

fn entity_unlink(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    world_entity(c, ids[0])?;
    world_entity(c, ids[1])?;
    c.db.execute("DELETE FROM entity_links WHERE source_id = ?1 AND target_id = ?2", [ids[0], ids[1]]).ok()?;
    redirect(&format!("/entity/{}", ids[0]))
}

/// A required FastAPI `Form(...)` text: present and non-empty (an empty value is FastAPI's 422: Python's)
fn required(f: &Form, name: &str) -> Option<String> {
    f.get(name).filter(|v| !v.is_empty()).map(str::to_string)
}

/// `bool(visible)` for an optional `Form(None)`: an empty value counts as missing
fn flag_param(f: &Form, name: &str) -> i64 {
    f.get(name).map_or(0, |v| !v.is_empty() as i64)
}

fn note_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    world_entity(c, ids[0])?;
    let content = strip(&required(&f, "content")?);
    if !content.is_empty() {
        orm::insert(
            &c.db,
            "entity_notes",
            &[
                ("entity_id", Sql::Integer(ids[0])),
                ("author_id", Sql::Integer(c.p.user_id)),
                ("content", s(&content)),
                ("visible_to_players", Sql::Integer(flag_param(&f, "visible"))),
            ],
        )?;
    }
    redirect(&format!("/entity/{}", ids[0]))
}

/// The note, when it belongs to the entity (of the active world)
/// The note by id when it belongs to the entity in the path (Python looks at no world here): Ok(note) or Err(its 404)
fn entity_note(c: &Ctx, entity_id: i64, note_id: i64) -> Result<Map<String, Value>, Response<Body>> {
    match row(&c.db, "SELECT * FROM entity_notes WHERE id = ?1", note_id) {
        Some(n) if n.get("entity_id").and_then(|v| v.as_i64()) == Some(entity_id) => Ok(n),
        _ => Err(crate::idpages::refusal(404)),
    }
}

fn note_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let n = match entity_note(c, ids[0], ids[1]) {
        Ok(n) => n,
        Err(r) => return Some(r),
    };
    let shown = py_truthy(n.get("visible_to_players"));
    orm::update(&c.db, "entity_notes", ids[1], &[("visible_to_players", Sql::Integer(!shown as i64))])?;
    redirect(&format!("/entity/{}", ids[0]))
}

fn note_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(n) = row(&c.db, "SELECT * FROM entity_notes WHERE id = ?1", ids[1]) {
        if n.get("entity_id")?.as_i64() == Some(ids[0]) {
            c.db.execute("DELETE FROM entity_notes WHERE id = ?1", [ids[1]]).ok()?;
        }
    }
    redirect(&format!("/entity/{}", ids[0]))
}

fn note_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let content = strip(&required(&f, "content")?);
    if let Err(r) = entity_note(c, ids[0], ids[1]) {
        return Some(r);
    }
    let mut set: Vec<(&str, Sql)> = vec![];
    if !content.is_empty() {
        set.push(("content", s(&content)));
    }
    set.push(("visible_to_players", Sql::Integer(flag_param(&f, "visible"))));
    orm::update(&c.db, "entity_notes", ids[1], &set)?;
    redirect(&format!("/entity/{}", ids[0]))
}

/// `s[:n]` in code points
fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// A pydantic `str` field: a JSON string (anything else is pydantic's 422: Python's); `default` when absent
fn json_str<'a>(b: &'a Map<String, Value>, name: &str, default: Option<&'a str>) -> Option<&'a str> {
    match b.get(name) {
        None => default,
        Some(Value::String(v)) => Some(v),
        _ => None,
    }
}

/// `deps.can_edit_content`: the GM or a GM-assistant
fn content_editor(c: &Ctx) -> bool {
    c.p.is_gm || c.is_assistant()
}

fn entity_field(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (field, value) = (json_str(&b, "field", None)?, json_str(&b, "value", Some(""))?);
    if !content_editor(c) || field != "subtype" {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    let value = take_chars(&nd_render::text::py_split_join(value), 64);
    let old = e.get("subtype").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !value.is_empty() || e.get("subtype").is_some_and(|v| !v.is_null()) {
        let new = if value.is_empty() { Sql::Null } else { s(&value) };
        orm::update(&c.db, "entities", ids[0], &[("subtype", new)])?;
    }
    json_response(&json!({"ok": true, "id": ids[0], "field": "subtype", "value": value, "old": old}))
}

fn entity_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let name = json_str(&b, "name", None)?;
    if !content_editor(c) {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    let name = take_chars(&nd_render::text::py_split_join(name), 256);
    let old = e.get("name").and_then(|v| v.as_str())?.to_string();
    if name.is_empty() || name == old {
        return None; // the 422s: Python's
    }
    orm::update(&c.db, "entities", ids[0], &[("name", s(&name))])?;
    json_response(&json!({"ok": true, "id": ids[0], "name": name, "old": old}))
}

fn bulk_folder(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let world = c.world_id()?;
    // only plain integer ids (Python's int() also takes numeric strings, floats and bools: those requests are Python's)
    let ids: Vec<i64> = match b.get("entity_ids") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.iter().map(|v| v.as_i64()).collect::<Option<_>>()?,
        _ => return None,
    };
    let folder = strip(json_str(&b, "folder", Some(""))?);
    let folder = if folder.is_empty() { Sql::Null } else { s(&folder) };
    let mut hit: Vec<i64> = vec![];
    for id in ids {
        let w: Option<i64> = c.db.query_row("SELECT world_id FROM entities WHERE id = ?1", [id], |r| r.get(0)).ok().flatten();
        if w == Some(world) && !hit.contains(&id) {
            hit.push(id);
        }
    }
    for id in &hit {
        orm::update(&c.db, "entities", *id, &[("folder", folder.clone())])?;
    }
    json_response(&json!({"updated": hit.len()}))
}

fn entity_tag_values(raw: &str) -> Vec<String> {
    let mut tags = vec![];
    for tag in raw.split(',') {
        let tag = take_chars(&strip(tag), 80);
        if !tag.is_empty() && !tags.iter().any(|old: &String| old.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag);
        }
        if tags.len() >= 40 {
            break;
        }
    }
    tags
}

fn stored_entity_tag_values(raw: &str) -> Vec<String> {
    let mut tags = vec![];
    for tag in raw.split(',') {
        let tag = strip(tag);
        if !tag.is_empty() && !tags.iter().any(|old: &String| old.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag);
        }
    }
    tags
}

fn merged_entity_tags(current: Option<&str>, requested: &str, mode: &str) -> String {
    let mut tags = stored_entity_tag_values(current.unwrap_or(""));
    let changes = entity_tag_values(requested);
    if mode == "remove" {
        tags.retain(|tag| !changes.iter().any(|gone| gone.to_lowercase() == tag.to_lowercase()));
    } else {
        for tag in changes {
            if !tags.iter().any(|old| old.to_lowercase() == tag.to_lowercase()) {
                tags.push(tag);
            }
        }
    }
    tags.join(", ")
}

fn bulk_tags(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let world = c.world_id()?;
    let ids = json_ids(b.get("entity_ids"))?;
    let tags = strip(json_str(&b, "tags", None)?);
    let mode = json_str(&b, "mode", Some("add"))?;
    if tags.is_empty() || !matches!(mode, "add" | "remove") {
        return None;
    }
    let hit = world_entity_ids(&c.db, world, &ids, None);
    for id in &hit {
        let current: Option<String> = c.db.query_row("SELECT tags FROM entities WHERE id = ?1", [id], |r| r.get(0)).ok();
        let merged = merged_entity_tags(current.as_deref(), &tags, mode);
        orm::update(&c.db, "entities", *id, &[("tags", if merged.is_empty() { Sql::Null } else { s(&merged) })])?;
    }
    json_response(&json!({"updated": hit.len(), "mode": mode}))
}

#[cfg(test)]
mod entity_tag_tests {
    use super::*;

    #[test]
    fn bulk_tags_add_and_remove_case_insensitively() {
        assert_eq!(merged_entity_tags(Some("Harbor, ally"), "Ally, villain", "add"), "Harbor, ally, villain");
        assert_eq!(merged_entity_tags(Some("Harbor, ally, villain"), "ALLY", "remove"), "Harbor, villain");
        assert_eq!(merged_entity_tags(None, "Rumor, rumor, lead", "add"), "Rumor, lead");
        let many = (1..=41).map(|n| format!("tag{n}")).collect::<Vec<_>>().join(", ");
        assert_eq!(stored_entity_tag_values(&many).len(), 41);
        assert!(merged_entity_tags(Some(&many), "new", "add").ends_with(", new"));
    }
}

/// `urllib.parse.quote(s)` (safe="/")
const QUOTE: &percent_encoding::AsciiSet =
    &percent_encoding::NON_ALPHANUMERIC.remove(b'/').remove(b'_').remove(b'.').remove(b'-').remove(b'~');

/// A FastAPI `Form(default)` text: an empty value counts as missing
fn opt<'a>(f: &'a Form, name: &str, default: &'a str) -> &'a str {
    f.get(name).filter(|v| !v.is_empty()).unwrap_or(default)
}

/// `_normalize_aliases`: aliases in any script, once each (compared lower-cased), at most 20
fn normalize_aliases(raw: &str) -> Option<Option<String>> {
    let (mut seen, mut out): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for part in raw.split(',') {
        let alias = strip(part);
        if alias.is_empty() {
            continue;
        }
        let alias = take_chars(&alias, 64);
        let key = alias.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(alias);
        if out.len() >= 20 {
            break;
        }
    }
    Some((!out.is_empty()).then(|| out.join(", ")))
}

/// The columns the create / edit forms set, as Python sets them, and the players for `_sync_entity_access`
struct EntityFields {
    cols: Vec<(&'static str, Sql)>,
    players: Vec<i64>,
    image_url: String,
    /// visibility_mode == "groups": the group ids ticked (to be checked against the world's own groups)
    groups: Option<Vec<i64>>,
}

fn entity_fields(f: &Form) -> Option<EntityFields> {
    let (kind, name) = (required(f, "kind")?, required(f, "name")?);
    // List[int] = Form([]): every value must be an int to pydantic (only plain digits here)
    let ids: Vec<i64> = f.all("allowed_player_ids").iter().map(|v| py_int(v)).collect::<Option<_>>()?;
    let group_ids: Vec<i64> = f.all("allowed_group_ids").iter().map(|v| py_int(v)).collect::<Option<_>>()?;
    let template = match opt(f, "template_id", "") {
        "" => Sql::Null,
        v if v.bytes().all(|b| b.is_ascii_digit()) && v.len() <= 15 => Sql::Integer(v.parse().ok()?),
        v if v.is_ascii() => Sql::Null,
        _ => return None, // str.isdigit() knows other scripts' digits
    };
    let custom = opt(f, "custom_fields_json", "{}");
    if serde_json::from_str::<Value>(custom).is_err() {
        return None; // json.loads accepts more (NaN, ...) than serde: Python decides
    }
    let visibility = opt(f, "visibility_mode", "everyone");
    let or_null = |v: &str| if v.is_empty() { Sql::Null } else { s(v) };
    let folder = strip(opt(f, "folder", ""));
    let cols = vec![
        ("kind", s(&kind)),
        ("subtype", or_null(opt(f, "subtype", ""))),
        ("folder", or_null(&folder)),
        ("name", s(&name)),
        ("tags", or_null(opt(f, "tags", ""))),
        ("aliases", normalize_aliases(opt(f, "aliases", ""))?.map_or(Sql::Null, |a| s(&a))),
        ("roleplay_personality", s(&take_chars(&strip(opt(f, "roleplay_personality", "")), 4000))),
        ("summary", or_null(opt(f, "summary", ""))),
        ("body", or_null(opt(f, "body", ""))),
        ("visible_to_players", Sql::Integer((visibility == "everyone") as i64)),
        ("group_ids_json", s("")),
        ("rag_priority", Sql::Integer(flag_param(f, "rag_priority"))),
        ("template_id", template),
        ("custom_fields_json", s(custom)),
    ];
    let mut players = vec![];
    if visibility == "players" {
        for id in ids {
            if !players.contains(&id) {
                players.push(id);
            }
        }
    }
    Some(EntityFields { cols, players, image_url: strip(opt(f, "image_url", "")), groups: (visibility == "groups").then_some(group_ids) })
}

/// `_sync_entity_access`
fn sync_access(db: &Connection, entity_id: i64, players: &[i64]) -> Option<()> {
    db.execute("DELETE FROM entity_player_access WHERE entity_id = ?1", [entity_id]).ok()?;
    for uid in players {
        db.execute("INSERT INTO entity_player_access (entity_id, user_id) VALUES (?1, ?2)", [entity_id, *uid]).ok()?;
    }
    Some(())
}

// ── player groups (app/groups.py) ──

/// The ids in an entity's `group_ids_json` (plain ints; anything else is ignored, as `parse_ids` does)
fn group_id_list(raw: Option<&str>) -> Vec<i64> {
    match raw.filter(|r| !r.is_empty()).and_then(|r| serde_json::from_str::<Value>(r).ok()) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_i64()).collect(),
        _ => vec![],
    }
}

/// `valid_group_ids`: these ids that are groups of the world, once each, in id order
fn valid_group_ids(db: &Connection, world: i64, ids: &[i64]) -> Vec<i64> {
    let mut out: Vec<i64> = vec![];
    for id in ids {
        let ok = db.query_row("SELECT 1 FROM player_groups WHERE id = ?1 AND world_id = ?2", [id, &world], |_| Ok(())).is_ok();
        if ok && !out.contains(id) {
            out.push(*id);
        }
    }
    out.sort();
    out
}

/// `apply_to_entity`: limit the entity to these groups (no valid group = GM only): hidden from everyone, visible to the groups' members
fn apply_group_access(db: &Connection, entity_id: i64, world: i64, wanted: &[i64]) -> Option<()> {
    let gids = valid_group_ids(db, world, wanted);
    let json = if gids.is_empty() { String::new() } else { nd_render::py_dumps(&json!(gids)) };
    orm::update(db, "entities", entity_id, &[("group_ids_json", s(&json)), ("visible_to_players", Sql::Integer(0))])?;
    let mut members: Vec<i64> = vec![];
    for g in &gids {
        let mut st = db.prepare_cached("SELECT user_id FROM world_memberships WHERE world_id = ?1 AND group_id = ?2").ok()?;
        for u in st.query_map([world, *g], |r| r.get::<_, i64>(0)).ok()? {
            let u = u.ok()?;
            if !members.contains(&u) {
                members.push(u);
            }
        }
    }
    members.sort();
    sync_access(db, entity_id, &members)
}

/// `resync`: after a member changed group or a group went away, every group-limited entity of the world is brought back in step
fn resync_groups(db: &Connection, world: i64) -> Option<()> {
    let mut st = db.prepare_cached("SELECT id, group_ids_json FROM entities WHERE world_id = ?1 AND group_ids_json IS NOT NULL AND group_ids_json != ''").ok()?;
    let found: Vec<(i64, String)> = st.query_map([world], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    for (id, raw) in found {
        apply_group_access(db, id, world, &group_id_list(Some(&raw)))?;
    }
    Some(())
}

fn groups_gm_world(c: &Ctx) -> Option<i64> {
    if !c.p.is_gm {
        return None; // the 403 is Python's
    }
    c.world_id()
}

fn groups_new(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    let name = take_chars(&strip(opt(&f, "name", "")), 120);
    let have: i64 = c.db.query_row("SELECT count(*) FROM player_groups WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    if name.is_empty() || have >= 50 {
        return None; // the 400s are Python's
    }
    orm::insert(&c.db, "player_groups", &[("world_id", Sql::Integer(wid)), ("name", s(&name))])?;
    redirect("/groups")
}

fn group_of_world(c: &Ctx, wid: i64, gid: i64) -> Option<()> {
    c.db.query_row("SELECT 1 FROM player_groups WHERE id = ?1 AND world_id = ?2", [gid, wid], |_| Ok(())).ok()
}

fn groups_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    group_of_world(c, wid, ids[0])?;
    let name = take_chars(&strip(opt(&f, "name", "")), 120);
    if name.is_empty() {
        return None;
    }
    orm::update(&c.db, "player_groups", ids[0], &[("name", s(&name))])?;
    redirect("/groups")
}

/// a "move to" choice: "shared" -> NULL, "hidden" (or blank) -> 0, a group id of this world -> that id (None = not a valid choice)
fn group_target(c: &Ctx, wid: i64, raw: &str) -> Option<Sql> {
    let raw = raw.trim();
    if raw == "shared" {
        return Some(Sql::Null);
    }
    if !raw.is_empty() && raw.len() <= 15 && raw.bytes().all(|b| b.is_ascii_digit()) && raw.parse::<i64>().ok()? != 0 {
        let g: i64 = raw.parse().ok()?;
        group_of_world(c, wid, g)?;
        return Some(Sql::Integer(g));
    }
    Some(Sql::Integer(0))
}

/// groups.move_content: every row of the world whose group is `src` (NULL = shared) goes to `target`, in one table or all
fn move_group_content(db: &Connection, wid: i64, src: &Sql, target: &Sql, table: &str) -> Option<()> {
    for t in crate::grp::SCOPED {
        if table != "all" && table != t {
            continue;
        }
        let (cond, mut p): (&str, Vec<Sql>) = match src {
            Sql::Null => ("group_id IS NULL", vec![]),
            v => ("group_id = ?", vec![v.clone()]),
        };
        let mut vals = vec![target.clone(), Sql::Integer(wid)];
        vals.append(&mut p);
        db.execute(&format!("UPDATE main.{t} SET group_id = ? WHERE world_id = ? AND {cond}"), rusqlite::params_from_iter(vals.iter())).ok()?;
    }
    Some(())
}

fn groups_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    group_of_world(c, wid, ids[0])?;
    let target = group_target(c, wid, opt(&f, "move_to", "hidden"))?;
    if matches!(target, Sql::Integer(t) if t == ids[0]) {
        return None; // the 400 is Python's
    }
    move_group_content(&c.db, wid, &Sql::Integer(ids[0]), &target, "all")?;
    c.db.execute("UPDATE world_memberships SET group_id = NULL WHERE world_id = ?1 AND group_id = ?2", [wid, ids[0]]).ok()?;
    c.db.execute("DELETE FROM player_groups WHERE id = ?1", [ids[0]]).ok()?;
    resync_groups(&c.db, wid)?;
    redirect("/groups")
}

fn groups_move_content(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    let table = opt(&f, "table", "all");
    if table != "all" && !crate::grp::is_scoped(table) {
        return None;
    }
    let source = opt(&f, "source", "");
    let src = match source {
        "shared" => Sql::Null,
        "hidden" => Sql::Integer(0),
        v if !v.is_empty() && v.len() <= 15 && v.bytes().all(|b| b.is_ascii_digit()) => {
            let g: i64 = v.parse().ok()?;
            if g != 0 {
                group_of_world(c, wid, g)?;
            }
            Sql::Integer(g)
        }
        _ => return None,
    };
    let traw = opt(&f, "target", "");
    if traw.trim().is_empty() {
        return None;
    }
    let target = group_target(c, wid, traw)?;
    if same_group(&src, &target) {
        return None;
    }
    move_group_content(&c.db, wid, &src, &target, table)?;
    redirect("/groups")
}

fn same_group(a: &Sql, b: &Sql) -> bool {
    match (a, b) {
        (Sql::Null, Sql::Null) => true,
        (Sql::Integer(x), Sql::Integer(y)) => x == y,
        _ => false,
    }
}

/// the top bar's "Playing: <group>" chooser (a GM or GM-Assistant)
fn groups_switch(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm && c.p.role.as_deref() != Some("assistant") {
        return None;
    }
    let wid = c.world_id()?;
    let f = c.form()?;
    let next = opt(&f, "next", "/");
    let dest = if next.starts_with('/') && !next.starts_with("//") { next } else { "/" };
    let g = strip(opt(&f, "group_id", ""));
    let valid = !g.is_empty() && g.len() <= 15 && g.bytes().all(|b| b.is_ascii_digit()) && g.parse::<i64>().ok().map_or(false, |gid| group_of_world(c, wid, gid).is_some());
    let mut r = redirect(dest)?;
    let cookie = if valid {
        format!("active_group={g}; Max-Age=31536000; Path=/; SameSite=lax")
    } else {
        "active_group=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Path=/; SameSite=lax".to_string()
    };
    r.headers_mut().append(header::SET_COOKIE, cookie.parse().ok()?);
    Some(r)
}

fn groups_assign(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    let m = membership(c, wid, ids[0])?;
    let raw = strip(opt(&f, "group_id", ""));
    let gid = if raw.is_empty() {
        Sql::Null
    } else {
        if !raw.bytes().all(|b| b.is_ascii_digit()) || raw.len() > 15 {
            return None;
        }
        let gid: i64 = raw.parse().ok()?;
        group_of_world(c, wid, gid)?;
        Sql::Integer(gid)
    };
    orm::update(&c.db, "world_memberships", m, &[("group_id", gid.clone())])?;
    // groups.follow_member: a player's characters move with them
    c.db.execute("UPDATE main.player_characters SET group_id = ?1 WHERE world_id = ?2 AND owner_user_id = ?3", rusqlite::params![gid, wid, ids[0]]).ok()?;
    resync_groups(&c.db, wid)?;
    redirect("/groups")
}

// ── the two deterministic board generators (app/routers/boards_generate.py) ──

/// `_upsert_board`: the board `replace` names (this world's), else a new one under a free slug; its slug
fn upsert_generated_board(c: &Ctx, wid: i64, replace: Option<&str>, name: &str, base_slug: &str, description: &str, nodes: &Value, edges: &Value) -> Option<String> {
    let find = |slug: &str| c.db.query_row("SELECT id FROM invest_boards WHERE slug = ?1 AND world_id = ?2 ORDER BY id LIMIT 1", rusqlite::params![slug, wid], |r| r.get::<_, i64>(0)).ok();
    let (nodes_json, edges_json) = (nd_render::py_dumps(nodes), nd_render::py_dumps(edges));
    if let Some(id) = replace.filter(|r| !r.is_empty()).and_then(|r| find(r)) {
        orm::update(&c.db, "invest_boards", id, &[("nodes_json", s(&nodes_json)), ("edges_json", s(&edges_json))])?;
        return c.db.query_row("SELECT slug FROM invest_boards WHERE id = ?1", [id], |r| r.get(0)).ok();
    }
    let mut slug = base_slug.to_string();
    let mut i = 2;
    while find(&slug).is_some() {
        slug = format!("{base_slug}-{i}");
        i += 1;
    }
    orm::insert(&c.db, "invest_boards", &[("world_id", Sql::Integer(wid)), ("name", s(name)), ("slug", s(&slug)), ("description", s(description)),
        ("canvas_bg", s("dark")), ("nodes_json", s(&nodes_json)), ("edges_json", s(&edges_json))])?;
    Some(slug)
}

fn generated_board_gate(c: &Ctx) -> Option<(i64, Option<String>)> {
    if !c.p.is_gm {
        return None; // another role's refusal is Python's
    }
    let wid = c.world_id()?;
    let replace = crate::pages::query_param(c.uri, "replace");
    Some((wid, replace))
}

/// `POST /boards/generate-orgs`: the faction / organization relationship board, built from the world's organizations
fn boards_generate_orgs(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let (wid, replace) = generated_board_gate(c)?;
    let world_name = c.p.world.as_ref()?.get("name")?.as_str()?.to_string();
    let (nodes, edges) = crate::apis::faction_graph(&c.db, wid)?;
    let name = format!("Factions \u{2014} {world_name}");
    let mut base = String::new();
    for ch in format!("factions-{}", crate::textfold::ascii_fold(&world_name)).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            base.push(ch);
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    let base = base.trim_matches('-').to_string();
    let slug = upsert_generated_board(c, wid, replace.as_deref(), &name, &base, "Auto-generated faction & organization relationship board.",
        &json!({"nodes": nodes, "groups": []}), &Value::Array(edges))?;
    redirect(&format!("/boards/{slug}"))
}

/// `POST /boards/generate-dreamlands`: the fixed 50-location Dreamlands atlas
fn boards_generate_dreamlands(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let (wid, replace) = generated_board_gate(c)?;
    let atlas: Value = serde_json::from_str(include_str!("../../nd-render/data/dreamlands.json")).ok()?;
    let slug = upsert_generated_board(c, wid, replace.as_deref(), "Atlas of Dreams \u{2014} Dreamlands Map", "atlas-of-dreams",
        "Geographic map of the 50 canonical Dreamlands locations, colour-coded by region.", atlas.get("payload")?, atlas.get("edges")?)?;
    redirect(&format!("/boards/{slug}"))
}

fn entity_new(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "image_file")?;
    let world = c.world_id()?;
    let slug = c.p.world.as_ref()?.get("slug")?.as_str()?.to_string();
    let e = entity_fields(&f)?;
    let saved = match &pick {
        Some(p) => save_picture(c, p, "", true)?,
        None => None,
    };
    let mut cols = e.cols;
    cols.push(("world_id", Sql::Integer(world)));
    // save_upload(image_file) or (image_url.strip() or None)
    let image = saved.unwrap_or(e.image_url);
    cols.push(("image_url", if image.is_empty() { Sql::Null } else { s(&image) }));
    let id = orm::insert(&c.db, "entities", &cols)?;
    sync_access(&c.db, id, &e.players)?;
    if let Some(g) = &e.groups {
        apply_group_access(&c.db, id, world, g)?;
    }
    if !opt(&f, "save_and_return", "").is_empty() {
        return entity_save_return(c, &f);
    }
    if !opt(&f, "save_and_new", "").is_empty() {
        let q = |v: &str| utf8_percent_encode(v, QUOTE).to_string();
        let kind = required(&f, "kind")?;
        return redirect(&format!("/new?kind={}&folder={}&w={slug}", q(&kind), q(&strip(opt(&f, "folder", "")))));
    }
    redirect(&format!("/entity/{id}"))
}

fn entity_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "image_file")?;
    world_entity(c, ids[0])?;
    let e = entity_fields(&f)?;
    let uploaded = match &pick {
        Some(p) => save_picture(c, p, "", true)?,
        None => None,
    };
    let mut cols = e.cols;
    if let Some(u) = uploaded {
        cols.push(("image_url", s(&u)));
    } else if !e.image_url.is_empty() {
        cols.push(("image_url", s(&e.image_url)));
    } else if !opt(&f, "remove_image", "").is_empty() {
        cols.push(("image_url", Sql::Null));
    }
    orm::update(&c.db, "entities", ids[0], &cols)?;
    sync_access(&c.db, ids[0], &e.players)?;
    if let Some(g) = &e.groups {
        let world = c.db.query_row("SELECT world_id FROM entities WHERE id = ?1", [ids[0]], |r| r.get::<_, i64>(0)).ok()?;
        apply_group_access(&c.db, ids[0], world, g)?;
    }
    if !opt(&f, "save_and_return", "").is_empty() {
        return entity_save_return(c, &f);
    }
    redirect(&format!("/entity/{}", ids[0]))
}

fn entity_save_return(c: &Ctx, f: &Form) -> Option<Response<Body>> {
    let q = |v: &str| utf8_percent_encode(v, QUOTE).to_string();
    let kind = required(f, "kind")?;
    let folder = strip(opt(f, "folder", ""));
    let slug = c.p.world.as_ref()?.get("slug")?.as_str()?;
    redirect(&format!("/kind/{}?folder={}&w={}", q(&kind), q(&folder), q(slug)))
}

fn entity_duplicate(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let src = world_entity(c, ids[0])?;
    let destination_folder = c.form()?.get("folder").map(|v| strip(v)).unwrap_or_else(|| {
        src.get("folder").and_then(|v| v.as_str()).unwrap_or("").to_string()
    });
    let v = |k: &str| -> Option<Sql> {
        Some(match src.get(k)? {
            Value::Null => Sql::Null,
            Value::String(t) => s(t),
            Value::Number(n) if n.is_i64() => Sql::Integer(n.as_i64()?),
            Value::Bool(b) => Sql::Integer(*b as i64),
            _ => return None,
        })
    };
    let name = format!("{} (copy)", src.get("name")?.as_str()?);
    let mut cols: Vec<(&str, Sql)> = vec![("name", s(&name))];
    for k in ["world_id", "kind", "subtype", "folder", "tags", "aliases", "image_url", "summary", "body", "visible_to_players", "template_id",
              "custom_fields_json"] {
        if k == "folder" && !destination_folder.is_empty() {
            cols.push(("folder", s(&destination_folder)));
        } else if k == "folder" && destination_folder.is_empty() {
            cols.push(("folder", Sql::Null));
        } else {
            cols.push((k, v(k)?));
        }
    }
    let id = orm::insert(&c.db, "entities", &cols)?;
    redirect(&format!("/entity/{id}"))
}

fn entity_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    world_entity(c, ids[0])?;
    let id = ids[0];
    for sql in [
        "DELETE FROM entity_links WHERE source_id = ?1 OR target_id = ?1",
        "DELETE FROM entity_player_access WHERE entity_id = ?1",
        "DELETE FROM entity_notes WHERE entity_id = ?1",
        "DELETE FROM entity_voice_hints WHERE entity_id = ?1",
        "DELETE FROM entity_map_links WHERE entity_id = ?1",
        "DELETE FROM entity_relations WHERE source_id = ?1 OR target_id = ?1",
        "UPDATE audio_clips SET entity_id = NULL WHERE entity_id = ?1",
        "UPDATE video_clips SET entity_id = NULL WHERE entity_id = ?1",
        "DELETE FROM entities WHERE id = ?1",
    ] {
        c.db.execute(sql, [id]).ok()?;
    }
    redirect("/")
}

/// The ids of a JSON list as plain integers (None when one is anything else: Python's int() reads more, so that request is Python's)
fn json_ids(v: Option<&Value>) -> Option<Vec<i64>> {
    match v {
        None | Some(Value::Null) => Some(vec![]),
        Some(Value::Array(a)) => a.iter().map(|v| v.as_i64()).collect(),
        Some(Value::Bool(false)) => Some(vec![]),
        _ => None,
    }
}

/// The ids among `ids` that are entities of `world`, each once (the `Entity.id.in_(ids)` query), in id order
fn world_entity_ids(db: &Connection, world: i64, ids: &[i64], kind: Option<&str>) -> Vec<i64> {
    let mut hit: Vec<i64> = vec![];
    for id in ids {
        let row: Option<(i64, String)> = db.query_row("SELECT world_id, kind FROM entities WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).ok();
        if let Some((w, k)) = row {
            if w == world && kind.map_or(true, |kd| kd == k) && !hit.contains(id) {
                hit.push(*id);
            }
        }
    }
    hit.sort();
    hit
}

fn bulk_visibility(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let world = c.world_id()?;
    let ids = json_ids(b.get("entity_ids"))?;
    let mode = strip(json_str(&b, "visibility_mode", Some(""))?);
    if !matches!(mode.as_str(), "everyone" | "gm" | "players" | "groups") {
        return None; // the 400: Python's
    }
    let players = if mode == "players" { json_ids(b.get("allowed_player_ids"))? } else { vec![] };
    let groups = if mode == "groups" { valid_group_ids(&c.db, world, &json_ids(b.get("group_ids"))?) } else { vec![] };
    let mut uniq: Vec<i64> = vec![];
    for p in players {
        if !uniq.contains(&p) {
            uniq.push(p);
        }
    }
    let hit = world_entity_ids(&c.db, world, &ids, None);
    for id in &hit {
        orm::update(&c.db, "entities", *id, &[("visible_to_players", Sql::Integer((mode == "everyone") as i64)), ("group_ids_json", s(""))])?;
    }
    for id in &hit {
        sync_access(&c.db, *id, &uniq)?;
        if mode == "groups" {
            apply_group_access(&c.db, *id, world, &groups)?;
        }
    }
    json_response(&json!({"updated": hit.len()}))
}

fn entity_alias(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let alias = json_str(&b, "alias", None)?;
    if !c.p.is_gm {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    let alias = take_chars(&nd_render::text::py_split_join(&alias.replace(',', " ")), 64);
    let name = e.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if alias.chars().count() < 2 || alias.to_lowercase() == name.to_lowercase() {
        return None; // the 422s
    }
    let existing: Vec<String> = e.get("aliases").and_then(|v| v.as_str()).unwrap_or("").split(',').map(strip).filter(|a| !a.is_empty()).collect();
    if existing.iter().any(|a| a.to_lowercase() == alias.to_lowercase()) {
        return None;
    }
    let joined = existing.into_iter().chain([alias]).collect::<Vec<_>>().join(", ");
    let aliases = normalize_aliases(&joined)?;
    let v = aliases.as_ref().map_or(Sql::Null, |a| s(a));
    orm::update(&c.db, "entities", ids[0], &[("aliases", v)])?;
    json_response(&json!({"ok": true, "aliases": aliases}))
}

fn bulk_delete(c: &mut Ctx, kind: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let world = c.world_id()?;
    let slug = c.p.world.as_ref()?.get("slug")?.as_str()?.to_string();
    let mut ids = vec![];
    for v in f.all("entity_ids") {
        match py_int(v) {
            Some(n) => ids.push(n),
            None if v.is_empty() => {}             // int("") fails: skipped
            None => return None,                    // " 5", "+5", "1_0"...: Python's
        }
    }
    let hit = world_entity_ids(&c.db, world, &ids, Some(kind));
    for id in &hit {
        // as Python's bulk delete: links, access, notes, relations, the entity (voice hints stay, unlike the single delete)
        for sql in [
            "DELETE FROM entity_links WHERE source_id = ?1 OR target_id = ?1",
            "DELETE FROM entity_player_access WHERE entity_id = ?1",
            "DELETE FROM entity_notes WHERE entity_id = ?1",
            "DELETE FROM entity_map_links WHERE entity_id = ?1",
            "DELETE FROM entity_relations WHERE source_id = ?1 OR target_id = ?1",
            "UPDATE audio_clips SET entity_id = NULL WHERE entity_id = ?1",
            "UPDATE video_clips SET entity_id = NULL WHERE entity_id = ?1",
            "DELETE FROM entities WHERE id = ?1",
        ] {
            c.db.execute(sql, [id]).ok()?;
        }
    }
    let q = |v: &str| utf8_percent_encode(v, QUOTE).to_string();
    let mut params = vec![];
    if let Some(folder) = f.get("folder") {
        params.push(format!("folder={}", q(folder)));
    }
    let query = f.get("q").unwrap_or("");
    if !query.is_empty() {
        params.push(format!("q={}", q(query)));
    }
    let mut url = format!("/kind/{kind}");
    if !params.is_empty() {
        url += &format!("?{}", params.join("&"));
    }
    url += if url.contains('?') { "&" } else { "?" };
    redirect(&format!("{url}w={slug}"))
}

// ── parties (app/routers/parties.py) ─────────────────────────────────────────

/// `_can_manage_parties`: the GM or an assistant, with parties:edit
fn can_manage_parties(c: &Ctx) -> Option<bool> {
    Some(c.can_edit_section("parties")? && content_editor(c))
}

/// A stored JSON list of plain integers (None for anything else: Python's `in` / `==` would compare it its own way)
fn int_list(v: Option<&Value>) -> Option<Vec<i64>> {
    let raw = v.and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Array(a) => a.iter().map(|x| x.as_i64()).collect(),
        _ => None,
    }
}

fn ints_json(ids: &[i64]) -> String {
    nd_render::py_dumps(&json!(ids))
}

/// `_party_for_write` + `_party_edit_level`: the party of the active world and the viewer's level ("full" / "member" / "none")
fn party_for_write(c: &Ctx, id: i64) -> Option<(Map<String, Value>, &'static str)> {
    let p = row(&c.db, "SELECT * FROM parties WHERE id = ?1", id)?;
    if p.get("world_id")?.as_i64() != c.world_id() {
        return None; // a GM's write in another world, or a 404: Python's
    }
    if can_manage_parties(c)? {
        return Some((p, "full"));
    }
    if !c.can_edit_section("parties")? {
        return Some((p, "none"));
    }
    let pcs = int_list(p.get("member_pc_ids_json"))?;
    let mut mine = false;
    for pc in pcs {
        let owner: Option<i64> = c.db.query_row("SELECT owner_user_id FROM player_characters WHERE id = ?1", [pc], |r| r.get(0)).ok().flatten();
        mine |= owner == Some(c.p.user_id);
    }
    Some((p, if mine { "member" } else { "none" }))
}

fn party_new(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let world = c.world_id()?;
    if !can_manage_parties(c)? {
        return None;
    }
    let name = strip(opt(&f, "name", "New Party"));
    let name = if name.is_empty() { "New Party".to_string() } else { name };
    let id = orm::insert(&c.db, "parties", &[("world_id", Sql::Integer(world)), ("name", s(&name))])?;
    orm::touch(&c.db, world)?;
    redirect(&format!("/parties/{id}"))
}

fn party_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let (p, level) = party_for_write(c, ids[0])?;
    let world = p.get("world_id")?.as_i64()?;
    let mut cols: Vec<(&str, Sql)> = vec![("notes", s(&strip(f.get("notes").unwrap_or("")))), ("goals", s(&strip(f.get("goals").unwrap_or(""))))];
    match level {
        "none" => return Some(crate::idpages::refusal(403)), // Python's HTTPException(403): the viewer may not edit this party at all
        "full" => {
            let old = p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let name = strip(f.get("name").unwrap_or(&old));
            cols.push(("name", s(if name.is_empty() { &old } else { &name })));
            // [int(v) for v in getlist(...)] — int()'s whitespace / sign; junk is the
            // 400 "Member ids must be numbers"
            let mut member_ids = |name: &str| -> Result<Vec<i64>, Response<Body>> {
                let mut out = vec![];
                for v in f.all(name) {
                    match py_int_str(v) {
                        PyIntStr::Ok(i) => out.push(i),
                        PyIntStr::Invalid => {
                            return Err(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Member ids must be numbers"))
                        }
                        PyIntStr::Forward => {
                            return Err(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Member ids must be numbers"))
                        }
                    }
                }
                Ok(out)
            };
            let pcs = match member_ids("member_pc_ids") { Ok(v) => v, Err(r) => return Some(r) };
            let mut ents = match member_ids("member_entity_ids") { Ok(v) => v, Err(r) => return Some(r) };
            let in_world = |table: &str, id: i64| -> bool {
                c.db.query_row(&format!("SELECT world_id FROM {table} WHERE id = ?1"), [id], |r| r.get::<_, Option<i64>>(0)).ok().flatten() == Some(world)
            };
            let pcs: Vec<i64> = pcs.into_iter().filter(|i| in_world("player_characters", *i)).collect();
            let uid = c.p.user_id;
            // _visible_entity_ids: of these ids, the ones in this world the viewer may know exist —
            // a GM every existing one, anyone else only visible_to_players or shared with them
            let seen_of = |ids: &[i64]| -> Option<Vec<i64>> {
                if ids.is_empty() {
                    return Some(vec![]);
                }
                let marks = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
                let vis = if c.p.is_gm { "" } else {
                    " AND (visible_to_players IS NOT 0 OR id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?))"
                };
                let mut stmt = c.db.prepare_cached(&format!("SELECT id FROM entities WHERE id IN ({marks}) AND world_id = ?{vis}")).ok()?;
                let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = ids.iter().map(|i| Box::new(*i) as _).collect();
                params.push(Box::new(world));
                if !c.p.is_gm {
                    params.push(Box::new(uid));
                }
                let rows: Vec<i64> = stmt.query_map(rusqlite::params_from_iter(params.iter().map(|b| b.as_ref())), |r| r.get(0)).ok()?.filter_map(Result::ok).collect();
                Some(rows)
            };
            let mut ents: Vec<i64> = {
                let keep = seen_of(&ents)?;
                ents.into_iter().filter(|i| keep.contains(i)).collect()
            };
            if !c.p.is_gm {
                // the assistant's editor only listed the companions they may see; the hidden ones the
                // GM added are carried over untouched
                let old_ids: Vec<i64> = stored_list(&p, "member_entity_ids_json")?.iter().map(|v| v.as_i64()).collect::<Option<_>>()?;
                let seen_old = seen_of(&old_ids)?;
                ents.extend(old_ids.into_iter().filter(|i| !seen_old.contains(i)));
            }
            cols.push(("member_pc_ids_json", s(&ints_json(&pcs))));
            cols.push(("member_entity_ids_json", s(&ints_json(&ents))));
        }
        _ => {}
    }
    orm::update(&c.db, "parties", ids[0], &cols)?;
    orm::touch(&c.db, world)?;
    redirect(&format!("/parties/{}", ids[0]))
}

fn party_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (p, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    orm::bulk_update(&c.db, "quests", &[("assigned_party_id", Sql::Null)], "assigned_party_id = ?", &[Sql::Integer(ids[0])])?;
    c.db.execute("DELETE FROM main.parties WHERE id = ?1", [ids[0]]).ok()?;
    orm::touch(&c.db, p.get("world_id")?.as_i64()?)?;
    redirect("/parties")
}

fn party_location(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (p, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    let kind = b.get("kind").and_then(|v| v.as_str());
    let loc = match kind {
        Some(k @ ("map" | "schematic")) => {
            let slug = strip(json_str(&b, "slug", Some(""))?);
            if slug.is_empty() {
                return None;
            }
            // float(x) of a JSON number (strings, bools and the rest: Python's)
            let num = |k: &str| -> Option<f64> { b.get(k).filter(|v| v.is_number())?.as_f64() };
            let (a, bk) = if k == "map" { ("lat", "lng") } else { ("x", "y") };
            let mut m = Map::new();
            m.insert("kind".into(), json!(k));
            m.insert("slug".into(), json!(slug));
            m.insert(a.into(), Value::from(num(a)?));
            m.insert(bk.into(), Value::from(num(bk)?));
            Value::Object(m)
        }
        _ if b.get("kind").map_or(true, |v| v.is_string() || v.is_null()) => json!({}),
        _ => return None,
    };
    if !loc.as_object()?.values().all(|v| !v.as_f64().is_some_and(|f| !f.is_finite())) {
        return None;
    }
    orm::update(&c.db, "parties", ids[0], &[("location_json", s(&nd_render::py_dumps(&loc)))])?;
    orm::touch(&c.db, p.get("world_id")?.as_i64()?)?;
    json_response(&json!({"location": loc}))
}

fn party_member_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (p, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    let text = |k: &str| -> Option<String> {
        match b.get(k) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => Some(String::new()),
            Some(Value::String(v)) => Some(v.clone()),
            _ => None,
        }
    };
    let kind = text("kind")?;
    if kind != "pc" && (kind != "entity" || !c.p.is_gm) {
        return None; // a bad kind's 400, and a non-GM's view of hidden entities: Python's
    }
    let member_id = match b.get("id") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 0,
        Some(Value::String(v)) if v.is_empty() => 0,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    let name = strip(&text("name")?);
    let world = p.get("world_id")?.as_i64()?;
    let table = if kind == "pc" { "player_characters" } else { "entities" };
    let found: Option<(i64, Option<i64>)> = if member_id != 0 {
        c.db.query_row(&format!("SELECT id, world_id FROM {table} WHERE id = ?1"), [member_id], |r| Ok((r.get(0)?, r.get(1)?))).ok()
    } else if !name.is_empty() {
        c.db.query_row(&format!("SELECT id, world_id FROM {table} WHERE world_id = ?1 AND name = ?2 LIMIT 1"), rusqlite::params![world, name],
                       |r| Ok((r.get(0)?, r.get(1)?))).ok()
    } else {
        None
    };
    let (mid, mw) = found?;
    if mw != Some(world) {
        return None;
    }
    let field = if kind == "pc" { "member_pc_ids_json" } else { "member_entity_ids_json" };
    let mut list = int_list(p.get(field))?;
    let added = match list.iter().position(|x| *x == mid) {
        Some(i) => {
            list.remove(i);
            false
        }
        None => {
            list.push(mid);
            true
        }
    };
    orm::update(&c.db, "parties", ids[0], &[(field, s(&ints_json(&list)))])?;
    orm::touch(&c.db, world)?;
    json_response(&json!({"ok": true, "added": added}))
}

const LOOT_NAME_MAX: usize = 120;
const LOOT_NOTES_MAX: usize = 500;
const LOOT_QTY_MAX: i64 = 9999;

/// `load_loot` for a stash that is already clean (every item an object with its own string `lid`, text name / notes, an int qty and int
/// claims); None for anything `load_loot` would repair (derived lids, str() of other values): Python's
/// `load_loot` (app/party_refs.py): bad JSON an empty stash, non-dict entries dropped, every item a
/// stable `lid` (a legacy item's is sha1 of "pos|name", derived not random), int qty >= 1, an int
/// `claimed_by` list, name / notes through str() with the falsy defaults. Never declines.
pub(crate) fn load_loot(p: &Map<String, Value>) -> Option<Vec<Map<String, Value>>> {
    let raw = p.get("loot_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let items = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        _ => vec![], // json.loads' ValueError, and every non-list it does parse
    };
    let mut seen: Vec<String> = vec![];
    let mut out = vec![];
    for (pos, it) in items.into_iter().enumerate() {
        let Some(mut m) = (match it {
            Value::Object(m) => Some(m),
            _ => None, // not a dict: dropped
        }) else {
            continue;
        };
        let raw_name = m.get("name").cloned().unwrap_or(Value::Null);
        let lid = match m.get("lid") {
            Some(Value::String(l)) if !l.is_empty() && !seen.iter().any(|x| x == l) => l.clone(),
            _ => {
                // sha1(f"{pos}|{item.get('name')}")[:8], re-hashed on a collision — the raw name as
                // Python's f-string str()s it
                let basis = format!("{}|{}", pos, py_str_val(&raw_name)
                    .or_else(|| match raw_name { Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(&raw_name)), _ => None })
                    .unwrap_or_else(|| "None".into()));
                let mut lid = sha1_hex(&basis);
                while seen.iter().any(|x| *x == lid) {
                    lid = sha1_hex(&lid);
                }
                lid
            }
        };
        seen.push(lid.clone());
        // str(name or "Item")[:max]: a falsy name is "Item", str() of a number its spelling
        let name_val = if py_truthy(Some(&raw_name)) { raw_name.clone() } else { json!("Item") };
        let name = py_str_val(&name_val)
            .or_else(|| match name_val { Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(&name_val)), _ => None })?;
        let name: String = name.chars().take(LOOT_NAME_MAX as usize).collect();
        // max(1, int(qty or 1)): falsy is 1; int() of a float truncs, of bad text falls back to 1
        let qty = match m.get("qty") {
            None | Some(Value::Null) => 1,
            Some(v) if !py_truthy(Some(v)) => 1,
            Some(Value::Bool(x)) => *x as i64,
            Some(Value::Number(n)) => match n.as_i64() {
                Some(i) => i,
                None => n.as_f64().filter(|f| f.is_finite() && f.abs() < 9e15).map(|f| f.trunc() as i64).unwrap_or(1),
            },
            Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(i) => i, _ => 1 },
            Some(_) => 1,
        }
        .max(1);
        let notes_val = if py_truthy(m.get("notes")) { m.get("notes").cloned().unwrap() } else { json!("") };
        let notes = py_str_val(&notes_val)
            .or_else(|| match notes_val { Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(&notes_val)), _ => None })?;
        let notes: String = notes.chars().take(LOOT_NOTES_MAX as usize).collect();
        // [i for i in claimed_by or [] if isinstance(i, int)] — a bool counts (json true stays true)
        let claimed: Vec<Value> = match m.get("claimed_by") {
            Some(Value::Array(a)) => a.iter().filter(|x| x.is_i64() || x.is_boolean()).cloned().collect(),
            _ => vec![],
        };
        m.insert("lid".into(), json!(lid));
        m.insert("name".into(), json!(name));
        m.insert("qty".into(), json!(qty));
        m.insert("notes".into(), json!(notes));
        m.insert("claimed_by".into(), Value::Array(claimed));
        out.push(m);
    }
    Some(out)
}

/// sha1(text).hexdigest()[:8]
fn sha1_hex(text: &str) -> String {
    use sha1::Digest;
    let digest = sha1::Sha1::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect::<String>().chars().take(8).collect()
}

/// `_loot_int` for a JSON int (strings, floats and bools are int()'s: Python's; out of range is the 400: Python's)
fn loot_int(b: &Map<String, Value>, key: &str, default: Option<i64>, lo: Option<i64>, hi: Option<i64>) -> Option<i64> {
    let v = match b.get(key) {
        None => default?,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    (lo.map_or(true, |l| v >= l) && hi.map_or(true, |h| v <= h)).then_some(v)
}

/// `_loot_int` with its refusals: Ok(value), Err(Some(400)), Err(None) to decline (a string or float int() reads: Python's)
fn loot_int_r(b: &Map<String, Value>, key: &str, default: Option<Value>, lo: Option<i64>, hi: Option<i64>) -> Result<i64, Option<Response<Body>>> {
    let bad = |m: String| Err(Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m)));
    let v = match b.get(key).cloned().or(default) {
        None | Some(Value::Null) | Some(Value::Bool(_)) => return bad(format!("{key} must be a whole number")),
        Some(Value::Number(n)) => n.as_i64().ok_or(None)?,
        Some(Value::Array(_)) | Some(Value::Object(_)) => return bad(format!("{key} must be a whole number")),
        Some(Value::String(t)) => match py_int_str(&t) {
            PyIntStr::Ok(i) => i,
            PyIntStr::Invalid => return bad(format!("{key} must be a whole number")),
            PyIntStr::Forward => return Err(None),
        },
    };
    if lo.map_or(false, |l| v < l) || hi.map_or(false, |h| v > h) {
        return bad(format!("{key} is out of range"));
    }
    Ok(v)
}

/// Python's refusals of a stash edit (no such party, no edit right, a bad body, a bad item / member / action); Some(None) when it goes on
fn loot_refusal(c: &Ctx, id: i64) -> Option<Option<Response<Body>>> {
    let detail = crate::ai_more::detail;
    let Some(p) = row(&c.db, "SELECT * FROM parties WHERE id = ?1", id) else {
        return Some(Some(detail(StatusCode::NOT_FOUND, "Not Found")));
    };
    if p.get("world_id")?.as_i64() != c.world_id() {
        return if c.p.is_gm { None } else { Some(Some(detail(StatusCode::NOT_FOUND, "Not Found"))) };
    }
    let (p, level) = party_for_write(c, id)?;
    if level == "none" {
        return Some(Some(detail(StatusCode::FORBIDDEN, "Forbidden")));
    }
    if let Some(r) = json_body_refusal(c.body)? {
        return Some(Some(r));
    }
    let b = c.json()?;
    let loot = load_loot(&p)?;
    let members = int_list(p.get("member_pc_ids_json"))?;
    let bad = |m: &str| Some(Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m.to_string())));
    macro_rules! int_or {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(r) => return r.map(Some),
            }
        };
    }
    let index_ok = || -> Option<Option<Response<Body>>> {
        match b.get("lid") {
            None | Some(Value::Null) => {
                let i = int_or!(loot_int_r(&b, "index", Some(json!(-1)), None, None));
                if !(0..loot.len() as i64).contains(&i) {
                    return bad("Invalid loot item");
                }
            }
            Some(lid) => {
                if !loot.iter().any(|it| it.get("lid") == Some(lid)) {
                    if !lid.is_string() {
                        return None; // Python's == between other types
                    }
                    return Some(Some(detail(StatusCode::CONFLICT, "That loot item no longer exists \u{2014} it was removed or given away. Refresh the page.")));
                }
            }
        }
        Some(None)
    };
    let member_ok = || -> Option<Option<Response<Body>>> {
        let pc = int_or!(loot_int_r(&b, "pc_id", None, None, None));
        if !members.contains(&pc) {
            return bad("That character is not in this party");
        }
        if level != "full" {
            let owner: Option<i64> = c.db.query_row("SELECT owner_user_id FROM player_characters WHERE id = ?1", [pc], |r| r.get(0)).ok().flatten();
            if owner != Some(c.p.user_id) {
                return Some(Some(detail(StatusCode::FORBIDDEN, "You can only do that for your own character.")));
            }
        }
        Some(None)
    };
    match b.get("action").and_then(|v| v.as_str()) {
        Some("add") => {
            match b.get("name") {
                Some(Value::String(n)) if !strip(n).is_empty() => {}
                _ => return bad("Item name is required"),
            }
            match b.get("notes") {
                None | Some(Value::String(_)) => {}
                _ => return bad("notes must be text"),
            }
            int_or!(loot_int_r(&b, "qty", Some(json!(1)), Some(1), Some(LOOT_QTY_MAX)));
        }
        Some("remove") => return index_ok(),
        Some("claim" | "unclaim" | "give") => {
            if let Some(r) = index_ok()? {
                return Some(Some(r));
            }
            return member_ok();
        }
        _ => return bad("action must be add, remove, claim, unclaim or give"),
    }
    Some(None)
}

fn party_loot(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = loot_refusal(c, ids[0])? {
        return Some(r);
    }
    let b = c.json()?;
    let (p, level) = party_for_write(c, ids[0])?;
    if level == "none" {
        return None;
    }
    let mut loot = load_loot(&p)?;
    let members = int_list(p.get("member_pc_ids_json"))?;
    let index = |loot: &[Map<String, Value>]| -> Result<usize, Response<Body>> {
        match b.get("lid") {
            Some(Value::Null) | None => {
                let gone = crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid loot item");
                match loot_int_r(&b, "index", Some(json!(-1)), None, None) {
                    Ok(i) if (0..loot.len() as i64).contains(&i) => Ok(i as usize),
                    Ok(_) => Err(gone),
                    Err(r) => Err(r.unwrap_or(gone)),
                }
            }
            Some(lid) => loot.iter().position(|it| it.get("lid") == Some(lid)).ok_or_else(|| {
                crate::ai_more::detail(StatusCode::CONFLICT, "That loot item no longer exists \u{2014} it was removed or given away. Refresh the page.")
            }),
        }
    };
    match b.get("action").and_then(|v| v.as_str()) {
        Some("add") => {
            let name = match b.get("name") {
                Some(Value::String(t)) if !strip(t).is_empty() => t.clone(),
                _ => return Some(detail400("Item name is required")),
            };
            let notes = match b.get("notes") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(t)) => t.clone(),
                Some(_) => return Some(detail400("notes must be text")),
            };
            let qty = match loot_int_r(&b, "qty", Some(json!(1)), Some(1), Some(LOOT_QTY_MAX)) {
                Ok(q) => q,
                Err(r) => return r,
            };
            let lid = format!("{:08x}", rand::random::<u32>());
            let mut m = Map::new();
            m.insert("lid".into(), json!(lid));
            m.insert("name".into(), json!(take_chars(&strip(&name), LOOT_NAME_MAX)));
            m.insert("qty".into(), json!(qty));
            m.insert("notes".into(), json!(take_chars(&strip(&notes), LOOT_NOTES_MAX)));
            m.insert("claimed_by".into(), json!([]));
            loot.push(m);
        }
        Some("remove") => {
            let i = index(&loot).ok()?;
            loot.remove(i);
        }
        Some(a @ ("claim" | "unclaim")) => {
            let i = index(&loot).ok()?;
            let pc = match loot_int_r(&b, "pc_id", None, None, None) {
                Ok(v) => v,
                Err(r) => return r,
            };
            if !members.contains(&pc) {
                return Some(detail400("That character is not in this party"));
            }
            if level != "full" {
                let owner: Option<i64> = c.db.query_row("SELECT owner_user_id FROM player_characters WHERE id = ?1", [pc], |r| r.get(0)).ok().flatten();
                if owner != Some(c.p.user_id) {
                    return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "You can only do that for your own character."));
                }
            }
            let claimed = loot[i].get_mut("claimed_by")?.as_array_mut()?;
            let at = claimed.iter().position(|x| x.as_i64() == Some(pc));
            match (a, at) {
                ("claim", None) => claimed.push(json!(pc)),
                ("unclaim", Some(k)) => {
                    claimed.remove(k);
                }
                _ => {}
            }
        }
        Some("give") => {
            let i = index(&loot).ok()?;
            let pc_id = match loot_int_r(&b, "pc_id", None, None, None) {
                Ok(v) => v,
                Err(r) => return r,
            };
            if !members.contains(&pc_id) {
                return Some(detail400("That character is not in this party"));
            }
            if level != "full" {
                let owner: Option<i64> = c.db.query_row("SELECT owner_user_id FROM player_characters WHERE id = ?1", [pc_id], |r| r.get(0)).ok().flatten();
                if owner != Some(c.p.user_id) {
                    return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "You can only do that for your own character."));
                }
            }
            let have = loot[i].get("qty")?.as_i64()?;
            let n = match loot_int_r(&b, "qty", Some(json!(have)), Some(1), Some(LOOT_QTY_MAX)) {
                Ok(n) => n,
                Err(r) => return r,
            };
            let bad = |m: String| Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m));
            if n > have {
                return bad(format!("Only {have} available"));
            }
            let native = match row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", pc_id) {
                Some(pc) => Some((pc_maxima(&c.db, &pc)?.4, pc)),
                None => None,
            };
            let Some((true, pc)) = native else {
                return bad("Custom-sheet characters keep their inventory in the sheet's own fields \u{2014} add it there instead.".into());
            };
            let name = loot[i].get("name")?.as_str()?.to_string();
            let notes = loot[i].get("notes").cloned().unwrap_or(json!(""));
            let raw = pc.get("equipment_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
            let mut gear = match serde_json::from_str::<Value>(raw).ok()? {
                Value::Array(a) => a,
                _ => vec![],
            };
            let mut hit = None;
            for (k, g) in gear.iter().enumerate() {
                let Some(m) = g.as_object() else { continue };
                let gname = match m.get("name") {
                    None => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => py_str_val(v)?, // str() of another value: Python's
                };
                if strip(&gname).to_lowercase() == name.to_lowercase() {
                    hit = Some(k);
                    break;
                }
            }
            match hit {
                Some(k) => {
                    let m = gear[k].as_object_mut()?;
                    // int(match.get("qty") or 0) + n; a TypeError / ValueError is n
                    let q = match m.get("qty") {
                        None | Some(Value::Null) | Some(Value::Bool(false)) => Some(0),
                        Some(Value::Bool(true)) => Some(1),
                        Some(Value::Number(x)) if x.is_i64() => x.as_i64(),
                        Some(Value::Number(x)) => match x.as_f64() {
                            Some(f) if f.is_finite() && f.abs() < 1e15 => Some(f.trunc() as i64),
                            _ => return None,
                        },
                        Some(Value::String(s)) if s.is_empty() => Some(0), // "" or 0
                        Some(Value::String(s)) => {
                            // int(text): ASCII digits with an optional sign and padding; underscores and other digits are Python's
                            let t = s.trim_matches(|ch: char| ch.is_ascii_whitespace());
                            let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
                            if !s.is_ascii() || s.contains('_') {
                                return None;
                            }
                            if !digits.is_empty() && digits.len() < 16 && digits.bytes().all(|b| b.is_ascii_digit()) { t.parse::<i64>().ok() } else { None }
                        }
                        Some(_) => None,
                    };
                    m.insert("qty".into(), json!(q.map_or(n, |q| q + n)));
                }
                None => gear.push(json!({"name": name, "qty": n, "weight": 0, "equipped": false, "notes": notes})),
            }
            orm::update(&c.db, "player_characters", pc_id, &[("equipment_json", s(&nd_render::py_dumps(&Value::Array(gear))))])?;
            if n == have {
                loot.remove(i);
            } else {
                loot[i].insert("qty".into(), json!(have - n));
            }
        }
        _ => return Some(detail400("action must be add, remove, claim, unclaim or give")),
    }
    let list = Value::Array(loot.into_iter().map(Value::Object).collect());
    orm::update(&c.db, "parties", ids[0], &[("loot_json", s(&nd_render::py_dumps(&list)))])?;
    orm::touch(&c.db, p.get("world_id")?.as_i64()?)?;
    json_response(&json!({"loot": list}))
}

// ── characters (app/routers/characters.py, app/pc_stats.py, app/char_extras.py) ──

/// The character by id, when it is of the active world and the viewer may manage it (`_can_manage_character`: the GM or its owner)
fn managed_pc(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id)?;
    if pc.get("world_id")?.as_i64() != c.world_id() {
        return None;
    }
    (c.p.is_gm || pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id)).then_some(pc)
}

pub(crate) fn col_int(m: &Map<String, Value>, k: &str) -> i64 {
    m.get(k).and_then(|v| v.as_i64()).unwrap_or(0)
}

/// `stat_values(pc)`; None for stats Python reads its own way (text values, unhashable ids, JSON serde does not take)
pub(crate) fn stat_values(pc: &Map<String, Value>) -> Option<Vec<(String, i64)>> {
    let raw = pc.get("stats_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let stats = match serde_json::from_str::<Value>(raw) {
        Ok(v) => v,
        Err(_) if crate::config::python_free() => Value::Null, // hand-made text: no stats rather than a failed page
        Err(_) => return None,
    };
    let mut out: Vec<(String, i64)> = vec![];
    for s in stats.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
        let Some(o) = s.as_object() else { continue };
        let id = match o.get("id") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => continue,
            Some(Value::String(x)) if x.is_empty() => continue,
            Some(Value::String(x)) => x.clone(),
            Some(Value::Number(n)) if n.as_f64() == Some(0.0) => continue,
            Some(Value::Number(n)) => format!("\u{0}#{n}"), // a number id: never a stat name
            _ => return None,
        };
        // int(float(value or 0)); float()'s TypeError / ValueError is 0, int() of an infinity or NaN Python's error
        let v = if py_truthy(o.get("value")) {
            match py_float(o.get("value")).ok()? {
                None => 0,
                Some(f) if f.is_finite() && f.abs() < 9e15 => f.trunc() as i64,
                Some(f) if f.is_nan() => 0,
                Some(_) => return None,
            }
        } else {
            0
        };
        out.retain(|(k, _)| *k != id);
        out.push((id, v));
    }
    Some(out)
}

/// `pc_digest_line(pc, tpl, detail=..., viewer_is_gm=...)`: the character as one system-aware line for an AI prompt (None: a value this
/// port would print differently - a float, odd JSON - so the request is Python's)
pub(crate) fn pc_digest_line(db: &Connection, pc: &Map<String, Value>, detail: bool, viewer_is_gm: bool) -> Option<String> {
    pc_digest_inner(db, pc, detail, viewer_is_gm, &mut None)
}

/// (native, system label, identity) of `pc_digest(pc)`: what `_format_pc_line` reads
pub(crate) fn pc_digest_parts(db: &Connection, pc: &Map<String, Value>) -> Option<(bool, String, String)> {
    let mut parts = None;
    pc_digest_inner(db, pc, false, true, &mut parts)?;
    parts
}

fn pc_digest_inner(db: &Connection, pc: &Map<String, Value>, detail: bool, viewer_is_gm: bool, parts: &mut Option<(bool, String, String)>) -> Option<String> {
    let text = |v: Option<&Value>| -> Option<String> {
        match v {
            None | Some(Value::Null) => Some(String::new()),
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
            Some(Value::Bool(b)) => Some(if *b { "True".into() } else { "False".into() }),
            _ => None,
        }
    };
    let (hp, shock, pp, mp, native) = pc_maxima(db, pc)?;
    let tpl = crate::sheets::pc_template(db, pc)?;
    let cf = crate::sheets::custom_fields(pc)?;
    let (mut vital, mut resources, mut key_fields, mut identity): (Option<(String, String, String)>, Vec<(String, String, String)>, Vec<(String, String)>, String) =
        (None, vec![], vec![], String::new());
    let col = |k: &str| -> Option<String> { match pc.get(k) { v if !py_truthy(v) => Some("0".into()), v => text(v) } };
    if native {
        if hp != 0 {
            vital = Some(("HP".into(), col("current_hp")?, hp.to_string()));
        }
        if shock != 0 {
            resources.push(("Shock".into(), col("shock_current")?, shock.to_string()));
        }
        if pp != 0 {
            resources.push(("PP".into(), col("pp_current")?, pp.to_string()));
            resources.push(("MP".into(), col("mp_current")?, mp.to_string()));
        }
        identity = [text(pc.get("race"))?, text(pc.get("char_class"))?].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
        if py_truthy(pc.get("level")) {
            identity = format!("{identity}, level {}", text(pc.get("level"))?).trim_matches(|c| c == ',' || c == ' ').to_string();
        }
    } else if let Some(t) = tpl.as_ref() {
        let track = |v: &Value| -> Option<(String, String, String)> { Some((v["label"].as_str()?.to_string(), text(v.get("current"))?, text(v.get("max"))?)) };
        let v = t.hp_track(&cf)?;
        if let Some(v) = &v {
            vital = Some(track(v)?);
        }
        for r in t.tracks(&cf, false)? {
            if v.as_ref().is_none_or(|v| v["id"] != r["id"]) {
                resources.push(track(&r)?);
            }
        }
        let groups = roster_field_groups(t)?;
        for (title, group) in groups {
            for f in group {
                let ty = f.get("type").and_then(|v| v.as_str());
                if ty == Some("resource") {
                    continue;
                }
                let value = field_value_text(f, &cf)?;
                if value.is_empty() {
                    continue;
                }
                if title == "Identity" && identity.is_empty() {
                    identity = value;
                } else {
                    let label = match f.get("label") { v if py_truthy(v) => v.cloned(), _ => f.get("id").cloned() };
                    let short = match label { Some(Value::String(l)) if !l.is_empty() => sheet_short_label(&l)?, _ => String::new() };
                    key_fields.push((short, value));
                }
            }
        }
    }
    let system = if native || tpl.is_none() { "Neon & Dragons".to_string() } else {
        match tpl.as_ref()?.row.get("name") { v if py_truthy(v) => text(v)?, _ => "a custom system".into() }
    };
    let conditions = match serde_json::from_str::<Value>(pc.get("conditions_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(v) => clean_conditions(&v)?,
        Err(_) => vec![],
    };
    *parts = Some((native, system.clone(), identity.clone()));
    let mut who = if native { vec![] } else { vec![system] };
    if !identity.is_empty() {
        who.push(identity);
    }
    if py_truthy(pc.get("player_name")) {
        who.push(format!("played by {}", text(pc.get("player_name"))?));
    }
    let mut line = text(pc.get("name"))?;
    if !who.is_empty() {
        line.push_str(&format!(" ({})", who.join(", ")));
    }
    let state: Vec<String> = vital.iter().chain(resources.iter()).map(|(l, c, m)| format!("{l} {c}/{m}")).collect();
    if !state.is_empty() {
        line.push_str(&format!(" — {}", state.join(", ")));
    }
    if !conditions.is_empty() {
        line.push_str(&format!("; conditions: {}", conditions.join(", ")));
    }
    if detail {
        if !key_fields.is_empty() {
            line.push_str(&format!(". {}", key_fields.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join("; ")));
        }
        let mut story = text(pc.get("backstory"))?;
        if !story.is_empty() && !viewer_is_gm {
            story = nd_perm::gmonly::strip_gm_only(&story, None, nd_render::now_minute())?;
        }
        if story.chars().any(|ch| ('\x1c'..='\x1f').contains(&ch)) {
            return None; // str.split() also splits there
        }
        let story = story.split_whitespace().collect::<Vec<_>>().join(" ");
        if !story.is_empty() {
            let n = story.chars().count();
            let head: String = story.chars().take(320).collect();
            line.push_str(&format!(". Backstory: {}{}", head.trim_end(), if n > 320 { "…" } else { "" }));
        }
    }
    Some(line)
}

/// `_pc_to_markdown(pc, db)`: the character as the .md export (and the sheet review's prompt) writes it; None for stored JSON this port
/// would read differently
pub(crate) fn pc_markdown(db: &Connection, pc: &Map<String, Value>) -> Option<String> {
    let py = |v: &Value| match v { Value::String(s) => s.clone(), other => crate::ai::py_repr(other) };
    let col = |k: &str| pc.get(k).cloned().unwrap_or(Value::Null);
    let text = |k: &str| match pc.get(k) { Some(Value::String(s)) => s.clone(), _ => String::new() };
    let load = |k: &str, d: &str| -> Option<Value> {
        let raw = pc.get(k).and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or(d);
        serde_json::from_str::<Value>(raw).ok()
    };
    let (_, _, _, _, native) = pc_maxima(db, pc)?;
    let tpl: Option<Map<String, Value>> = pc.get("sheet_template_id").and_then(|v| v.as_i64()).filter(|t| *t != 0)
        .and_then(|t| db.query_row("SELECT * FROM sheet_templates WHERE id = ?1", [t], |r| crate::layout::row_map(r)).ok());
    let cf = match load("custom_fields_json", "{}")? { Value::Object(o) => o, _ => return None };
    let is_custom = tpl.as_ref().and_then(|t| t.get("sheet_mode")).and_then(|v| v.as_str()) == Some("custom");
    let mut lines = vec![format!("# {}", { let n = text("name"); if n.is_empty() { "Character".to_string() } else { n } })];
    let mut subtitle = [text("race"), text("char_class")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
    if py_truthy(pc.get("level")) && native {
        subtitle = format!("{subtitle} — Level {}", py(&col("level"))).trim_matches(|c| c == ' ' || c == '—').to_string();
    }
    if !subtitle.is_empty() {
        lines.push(format!("*{subtitle}*"));
    }
    lines.push(String::new());
    let mut sections: Vec<(String, Vec<(String, String)>)> = vec![];
    let lvl = |k: &str| if py_truthy(pc.get(k)) && !is_custom { py(&col(k)) } else { String::new() };
    let basics: Vec<(String, String)> = [("System", tpl.as_ref().and_then(|t| t.get("name")).map(py).unwrap_or_default()), ("Player", text("player_name")),
        ("Race", text("race")), ("Class", text("char_class")), ("Level", lvl("level")), ("XP", lvl("xp"))]
        .into_iter().filter(|(_, v)| !v.is_empty()).map(|(l, v)| (l.to_string(), v)).collect();
    if !basics.is_empty() {
        sections.push(("Basics".into(), basics));
    }
    let conds = match load("conditions_json", "[]") { Some(v) => clean_conditions(&v)?, None => vec![] };
    if !conds.is_empty() {
        sections.push(("Conditions".into(), vec![("Active".into(), conds.join(", "))]));
    }
    let fnum = |v: Option<&Value>, d: f64| -> f64 { match v { Some(Value::Number(n)) => n.as_f64().unwrap_or(d), Some(Value::String(s)) => s.trim().parse().unwrap_or(d), Some(Value::Bool(b)) => *b as i64 as f64, _ => d } };
    if !is_custom {
        let list = |k: &str| -> Option<Vec<Value>> { match load(k, "[]")? { Value::Array(a) => Some(a), _ => None } };
        let (stats, currency, equipment, feats) = (list("stats_json")?, list("currency_json")?, list("equipment_json")?, list("feats_json")?);
        let sv = |id: &str| stats.iter().filter(|s| s.get("id").and_then(|v| v.as_str()) == Some(id)).last().map_or(0, |s| fnum(s.get("value"), 0.0).trunc() as i64);
        let phys = sv("str") + sv("dex") + sv("bod") + sv("per");
        let ment = sv("wil") + sv("int") + sv("cha") + sv("itu");
        let n = |k: &str| pc.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
        let hp_max = if n("max_hp") > 0 { n("max_hp") } else { phys + 10 };
        let shock_max = if n("shock_max") > 0 { n("shock_max") } else { ment };
        let mut resources = vec![("HP".to_string(), format!("{}/{hp_max}", py(&col("current_hp"))))];
        if shock_max != 0 {
            resources.push(("Shock".into(), format!("{}/{shock_max}", n("shock_current"))));
        }
        if n("pp_current") != 0 || n("mp_current") != 0 {
            resources.push(("PP".into(), n("pp_current").to_string()));
            resources.push(("MP".into(), n("mp_current").to_string()));
        }
        if py_truthy(pc.get("armor_class")) { resources.push(("Armor Class".into(), py(&col("armor_class")))); }
        if py_truthy(pc.get("speed")) { resources.push(("Speed".into(), py(&col("speed")))); }
        sections.push(("Resources".into(), resources));
        let get_or = |o: &Value, k: &str, d: Value| o.get(k).cloned().unwrap_or(d);
        let first = |o: &Value, ks: &[&str]| ks.iter().filter_map(|k| o.get(*k)).find(|v| py_truthy(Some(v))).map(py).unwrap_or_default();
        let stat_lines: Vec<(String, String)> = stats.iter().filter(|s| s.is_object() && py_truthy(s.get("id")))
            .map(|s| (first(s, &["label", "id"]), py(&get_or(s, "value", json!(""))))).collect();
        if !stat_lines.is_empty() { sections.push(("Ability Scores".into(), stat_lines)); }
        let cur: Vec<(String, String)> = currency.iter().filter(|c| c.is_object()).map(|c| (first(c, &["label", "abbr"]), py(&get_or(c, "value", json!(0))))).collect();
        if !cur.is_empty() { sections.push(("Currency".into(), cur)); }
        let eq: Vec<(String, String)> = equipment.iter().filter(|e| e.is_object()).map(|e| {
            let notes = get_or(e, "notes", json!(""));
            let tail = if py_truthy(Some(&notes)) { format!(" — {}", py(&notes)) } else { String::new() };
            (py(&get_or(e, "name", json!(""))), format!("x{}{tail}", py(&get_or(e, "qty", json!(1)))))
        }).collect();
        if !eq.is_empty() { sections.push(("Equipment".into(), eq)); }
        let ft: Vec<(String, String)> = feats.iter().filter(|f| f.is_object()).map(|f| (py(&get_or(f, "name", json!(""))), first(f, &["notes", "description"]))).collect();
        if !ft.is_empty() { sections.push(("Feats".into(), ft)); }
    }
    if let Some(t) = &tpl {
        let fields = match serde_json::from_str::<Value>(t.get("fields_json").and_then(|v| v.as_str()).filter(|x| !x.is_empty()).unwrap_or("[]")).ok()? { Value::Array(a) => a, _ => return None };
        let mut groups: Vec<(String, Vec<Value>)> = vec![];
        for f in fields {
            let sec = match f.get("section") { v if py_truthy(v) => py(v?), _ => "Custom".into() };
            match groups.iter_mut().find(|g| g.0 == sec) { Some(g) => g.1.push(f), None => groups.push((sec, vec![f])) }
        }
        for (sec, fs) in groups {
            let mut pairs = vec![];
            for f in fs {
                let fid = f.get("id").cloned().unwrap_or(Value::Null);
                let fid_s = fid.as_str().unwrap_or("").to_string();
                let label = match f.get("label") { v if py_truthy(v) => py(v?), _ => if py_truthy(Some(&fid)) { py(&fid) } else { String::new() } };
                match f.get("type").and_then(|t| t.as_str()) {
                    Some("list") => {
                        let Some(Value::Array(items)) = cf.get(&fid_s) else { continue };
                        let subs = f.get("item_fields").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                        for (i, item) in items.iter().enumerate() {
                            let Value::Object(item) = item else { continue };
                            let parts: Vec<String> = subs.iter().filter_map(|sf| {
                                let sid = sf.get("id").and_then(|v| v.as_str())?;
                                let v = item.get(sid).filter(|v| py_truthy(Some(v)))?;
                                let sl = match sf.get("label") { x if py_truthy(x) => py(x?), _ => sid.to_string() };
                                Some(format!("{sl}: {}", py(v)))
                            }).collect();
                            pairs.push((format!("{label} #{}", i + 1), parts.join("; ")));
                        }
                    }
                    Some("resource") => {
                        let dv = match f.get("default_value") { v if py_truthy(v) => v?.as_str()?.to_string(), _ => "0/0".into() };
                        let half = |s: &str| -> Value { match crate::edits::sheet_num_text_pub(s).ok().flatten() { Some(n) => json!(n), None => json!(0) } };
                        let dcur = half(dv.split('/').next().unwrap_or(""));
                        let dmax = if dv.contains('/') { half(dv.split('/').nth(1).unwrap_or("")) } else { json!(0) };
                        let cur = cf.get(&format!("{fid_s}_current")).cloned().unwrap_or(dcur);
                        let mx = cf.get(&format!("{fid_s}_max")).cloned().unwrap_or(dmax);
                        if !strip(&py(&cur)).is_empty() || !strip(&py(&mx)).is_empty() {
                            let short = sheet_short_label(&label)?;
                            pairs.push((if short.is_empty() { label.clone() } else { short }, format!("{} / {}", py(&cur), py(&mx))));
                        }
                    }
                    _ => {
                        let v = cf.get(&fid_s).cloned().unwrap_or_else(|| f.get("default_value").cloned().unwrap_or(json!("")));
                        if v.is_null() || v == json!("") {
                            continue;
                        }
                        pairs.push((label, py(&v)));
                    }
                }
            }
            if !pairs.is_empty() {
                sections.push((sec, pairs));
            }
        }
    }
    let personality: Vec<(String, String)> = [("Personality Traits", "personality_traits"), ("Ideals", "ideals"), ("Bonds", "bonds"), ("Flaws", "flaws")]
        .iter().filter(|(_, k)| py_truthy(pc.get(*k))).map(|(l, k)| (l.to_string(), py(&col(k)))).collect();
    if !personality.is_empty() {
        sections.push(("Personality".into(), personality));
    }
    for (name, pairs) in sections {
        lines.push(format!("## {name}"));
        for (l, v) in pairs {
            lines.push(format!("- **{l}:** {v}"));
        }
        lines.push(String::new());
    }
    for (h, k) in [("Backstory", "backstory"), ("Notes", "notes")] {
        if py_truthy(pc.get(k)) {
            lines.push(format!("## {h}"));
            lines.push(strip(&text(k)));
            lines.push(String::new());
        }
    }
    Some(format!("{}\n", strip(&lines.join("\n"))))
}

/// `pc_maxima(pc)["native"]`
pub(crate) fn pc_native(db: &Connection, pc: &Map<String, Value>) -> Option<bool> {
    pc_maxima(db, pc).map(|m| m.4)
}

/// `pc_maxima(pc)`: (hp, shock, pp, mp, native)
pub(crate) fn pc_maxima(db: &Connection, pc: &Map<String, Value>) -> Option<(i64, i64, i64, i64, bool)> {
    let stats = stat_values(pc)?;
    let tpl = pc.get("sheet_template_id").and_then(|v| v.as_i64()).filter(|t| *t != 0);
    let mut native = !stats.is_empty() || tpl.is_none();
    if native {
        if let Some(t) = tpl {
            let mode: Option<String> = db.query_row("SELECT sheet_mode FROM sheet_templates WHERE id = ?1", [t], |r| r.get(0)).ok().flatten();
            native = mode.as_deref() != Some("custom");
        }
    }
    let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
    let (phys, ment) = if native {
        (get("str") + get("dex") + get("bod") + get("per"), get("wil") + get("int") + get("cha") + get("itu"))
    } else {
        (0, 0)
    };
    let (hp, shock) = (col_int(pc, "max_hp"), col_int(pc, "shock_max"));
    Some((if hp > 0 { hp } else if native { phys + 10 } else { 0 }, if shock > 0 { shock } else { ment }, phys, ment, native))
}

/// `int_field(body, key)` for a JSON int (floats, numeric text and bools are int()'s: Python's)
/// body_int for the quick-edit routes: int_field's coercion, its 400s answered (see body_int_py)
macro_rules! body_int {
    ($b:expr, $k:expr) => {
        match body_int_py(&$b, $k) {
            Ok(v) => v,
            Err(Some(m)) => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m)),
            Err(None) => return None,
        }
    };
}

/// What Python's int() does with a string: Ok — the value; Invalid — Python raises
/// (a 400 "must be a whole number"); Forward — Python accepts it but this parser
/// cannot do it exactly (Unicode digits, a value beyond i64): decline.
enum PyIntStr {
    Ok(i64),
    Invalid,
    Forward,
}

/// Python's int() on a string: surrounding Unicode whitespace stripped (str.isspace, so \x1c-\x1f too),
/// an optional sign, digits with underscores BETWEEN digits, nothing else. Non-ASCII digits
/// (Python reads Unicode decimals) and overflow are Forward.
fn py_int_str(s: &str) -> PyIntStr {
    let t: String = s.trim_matches(|c: char| crate::markup::py_space(c)).to_string();
    let rest = t.strip_prefix('+').or_else(|| t.strip_prefix('-')).unwrap_or(&t);
    let neg = t.starts_with('-');
    let b = rest.as_bytes();
    if b.is_empty() {
        return PyIntStr::Invalid;
    }
    for (i, &ch) in b.iter().enumerate() {
        if ch == b'_' {
            let prev_digit = i > 0 && b[i - 1].is_ascii_digit();
            let next_digit = i + 1 < b.len() && b[i + 1].is_ascii_digit();
            if !prev_digit || !next_digit {
                return PyIntStr::Invalid;
            }
        } else if !ch.is_ascii_digit() {
            return PyIntStr::Forward;
        }
    }
    let digits: String = rest.chars().filter(|c| *c != '_').collect();
    match digits.parse::<i64>() {
        Ok(v) => PyIntStr::Ok(if neg { -v } else { v }),
        Err(_) => PyIntStr::Forward,
    }
}

/// int_field (app/pc_stats.py): the quick-edit routes' `int(body[key], default 0)` with the bool check.
/// Ok: the value. Err(Some(msg)): Python's 400 {"detail": msg}. Err(None): a value this parser cannot do
/// exactly (a float beyond i64, Unicode digits) — decline, Python answers.
fn body_int_py(b: &Map<String, Value>, key: &str) -> Result<i64, Option<String>> {
    match b.get(key) {
        None => Ok(0),
        Some(Value::Bool(_)) => Err(Some(format!("{key} must be a number"))),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite() && f.abs() < 9.2e18) {
                Ok(f.trunc() as i64)
            } else {
                Err(None)
            }
        }
        Some(Value::String(sv)) => match py_int_str(sv) {
            PyIntStr::Ok(v) => Ok(v),
            PyIntStr::Invalid => Err(Some(format!("{key} must be a whole number"))),
            PyIntStr::Forward => Err(None),
        },
        Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => Err(Some(format!("{key} must be a whole number"))),
    }
}

/// `char_extras.log` (with `actor_name` of the viewer), keeping the newest 200 per character
fn char_log(c: &Ctx, pc: &Map<String, Value>, kind: &str, text: &str, undo: &Value) -> Option<()> {
    let (name, email): (Option<String>, Option<String>) =
        c.db.query_row("SELECT display_name, email FROM users WHERE id = ?1", [c.p.user_id], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    let actor = [name, email].into_iter().flatten().find(|v| !v.is_empty()).unwrap_or_else(|| "Someone".into());
    let pc_id = pc.get("id")?.as_i64()?;
    orm::insert(
        &c.db,
        "character_log",
        &[
            ("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)),
            ("character_id", Sql::Integer(pc_id)),
            ("actor", s(&take_chars(&actor, 120))),
            ("kind", s(&take_chars(kind, 24))),
            ("text", s(&take_chars(text, 300))),
            ("undo_json", s(&nd_render::py_dumps(undo))),
        ],
    )?;
    c.db.execute(
        "DELETE FROM character_log WHERE id IN (SELECT id FROM character_log WHERE character_id = ?1 ORDER BY id DESC LIMIT -1 OFFSET 200)",
        [pc_id],
    )
    .ok()?;
    Some(())
}

/// `_log_num`: a numeric change, with its undo
fn log_num(c: &Ctx, pc: &Map<String, Value>, op: &str, label: &str, before: i64, after: i64) -> Option<()> {
    if before != after {
        char_log(c, pc, op, &format!("{label} {before} \u{2192} {after}"), &json!({"op": op, "value": before}))?;
    }
    Some(())
}

/// `POST /api/characters/{}/roll` (app/routers/characters.py `character_roll`): the sheet's two dice
/// engines — a N&D Stat + d10 (+ PP / MP boost) check, or the template system's success pool with a
/// spent track. Random numbers differ per side, so the parity test compares shapes and totals'
/// derivation, not the dice (as with /api/dice/roll).
fn pc_roll(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let wid = pc.get("world_id")?.as_i64()?;
    let world = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", wid)?;
    let kind = match b.get("kind") {
        None | Some(Value::Null) => "stat",
        Some(Value::String(k)) => k.as_str(),
        Some(_) => "other",
    };
    if kind == "stat" {
        let (.., native) = pc_maxima(&c.db, &pc)?;
        if !native {
            return Some(detail400("This character's system rolls a dice pool, not Stat + d10"));
        }
        let stat = match b.get("stat") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(t)) => t.clone(),
            Some(Value::Bool(x)) => {
                if *x { "True".into() } else { "False".into() }
            }
            Some(Value::Number(n)) => py_num_repr(n)?,
            Some(_) => return None,
        }
        .to_lowercase();
        let pool = match stat.as_str() {
            "str" | "dex" | "bod" | "per" => "pp",
            "wil" | "int" | "cha" | "itu" => "mp",
            _ => return Some(detail400("Unknown stat")),
        };
        let stats = stat_values(&pc)?;
        let value = stats.iter().find(|(id, _)| *id == stat).map_or(0, |(_, v)| *v);
        let boost = body_int!(b, "boost").clamp(0, 2);
        let mode = match b.get("mode") {
            Some(Value::String(m)) if m == "adv" || m == "dis" => m.as_str(),
            _ => "normal",
        };
        let col = format!("{pool}_current");
        let have = col_int(&pc, &col);
        if boost > have {
            return Some(detail400(&format!("Not enough {} to spend {boost}", pool.to_uppercase())));
        }
        use rand::Rng;
        let mut rng = rand::thread_rng();
        let n = if mode == "normal" { 1 } else { 2 };
        let rolls: Vec<i64> = (0..n).map(|_| rng.gen_range(1..=10)).collect();
        let die = if mode == "adv" { *rolls.iter().max()? } else if mode == "dis" { *rolls.iter().min()? } else { rolls[0] };
        let total = value + die + boost;
        let (crit, fail) = (die == 10, die == 1);
        let label_stat = match stat.as_str() {
            "str" => "Strength", "dex" => "Dexterity", "bod" => "Body", "per" => "Perception",
            "wil" => "Willpower", "int" => "Intellect", "cha" => "Charisma", _ => "Intuition",
        };
        if boost > 0 {
            orm::update(&c.db, "player_characters", ids[0], &[(&col, Sql::Integer(have - boost))])?;
            char_log(c, &pc, "resource", &format!("{} {} \u{2192} {} (boosted a {} roll)", pool.to_uppercase(), have, have - boost, label_stat),
                &json!({"op": pool, "value": have}))?;
        }
        let term = if mode == "adv" { "2d10 keep higher" } else if mode == "dis" { "2d10 keep lower" } else { "1d10" };
        let mut parts = vec![
            json!({"term": term, "rolls": rolls, "sum": die}),
            json!({"term": format!("+{value} {}", stat.to_uppercase()), "sum": value}),
        ];
        if boost > 0 {
            parts.push(json!({"term": format!("+{boost} {}", pool.to_uppercase()), "sum": boost}));
        }
        let parts = Value::Array(parts);
        let notation = format!("{}+{value}{}", if mode == "adv" { "2d10kh1" } else if mode == "dis" { "2d10kl1" } else { "1d10" }, if boost > 0 { format!("+{boost}") } else { String::new() });
        let (logged, shared) = save_roll(c, &world, &notation, &parts, total, &format!("{label_stat} check \u{2014} {}", pc.get("name").and_then(|v| v.as_str()).unwrap_or("")))?;
        let (.., pp_max, mp_max, _) = pc_maxima(&c.db, &pc)?;
        let spent = if boost > 0 {
            json!({"pool": pool, "amount": boost, "current": have - boost, "max": if pool == "pp" { pp_max } else { mp_max }})
        } else {
            Value::Null
        };
        orm::touch(&c.db, wid)?;
        return json_response(&json!({"kind": "stat", "total": total, "die": die, "rolls": rolls, "mode": mode, "crit": crit,
            "fail": fail, "shared": shared, "notation": notation, "roll": logged, "spent": spent}));
    }
    if kind != "pool" {
        return Some(detail400("kind must be stat or pool"));
    }
    let tpl = crate::sheets::pc_template(&c.db, &pc).flatten();
    let dice_spec = match &tpl {
        Some(t) => match t.spec.get("dice") {
            Some(Value::Object(d)) if d.get("pools").and_then(|p| p.as_array()).is_some_and(|p| !p.is_empty()) => d.clone(),
            _ => return Some(detail400("This system has no dice-pool rules")),
        },
        None => return Some(detail400("This system has no dice-pool rules")),
    };
    let cf = crate::sheets::custom_fields(&pc)?;
    // pool_dice: the first pool with this id, its dice or its override's when the character's field matches
    let pool_id = match b.get("pool") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => t.clone(),
        Some(Value::Number(n)) => py_num_repr(n)?,
        Some(Value::Bool(x)) => {
            if *x { "True".into() } else { "False".into() }
        }
        Some(_) => return None,
    };
    let pools = dice_spec.get("pools")?.as_array()?;
    let pool = pools.iter().filter_map(|p| p.as_object()).find(|p| p.get("id").and_then(|v| v.as_str()) == Some(pool_id.as_str()))?;
    let mut base = match pool.get("dice") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 1,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    }
    .max(1);
    if let Some(Value::Object(ov)) = pool.get("override") {
        let field = ov.get("field").and_then(|v| v.as_str()).unwrap_or("");
        let have = match cf.get(field) {
            None => String::new(),
            Some(v) => py_str_val(v)?,
        };
        let want = match ov.get("equals") {
            None => String::new(),
            Some(Value::String(t)) => t.clone(),
            Some(Value::Number(n)) => py_num_repr(n)?,
            Some(Value::Bool(x)) => {
                if *x { "True".into() } else { "False".into() }
            }
            Some(_) => return None,
        };
        let head = have.split(" (").next().unwrap_or("");
        if nd_render::text::py_strip(head).to_lowercase() == want.to_lowercase() {
            base = match ov.get("dice") {
                None | Some(Value::Null) | Some(Value::Bool(false)) => base,
                Some(Value::Number(n)) => n.as_i64()?,
                _ => return None,
            }
            .max(1);
        }
    }
    let label = pool.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let spend_spec = dice_spec.get("spend").filter(|v| !v.is_null());
    let spend = if spend_spec.is_some() { body_int!(b, "spend").clamp(0, 10) } else { 0 };
    let m0d = body_int!(b, "mod").clamp(-3, 3);
    let need = body_int!(b, "need").clamp(0, 6);
    let mut before = Map::new();
    let mut after = Map::new();
    let mut cf_new = cf.clone();
    if spend > 0 {
        let fid = spend_spec?.get("field").and_then(|v| v.as_str())?.to_string();
        let t = tpl.as_ref()?;
        let tracks = t.tracks(&cf, false)?;
        let have = match tracks.iter().find(|tr| tr.get("id").and_then(|v| v.as_str()) == Some(fid.as_str())) {
            None => 0,
            Some(tr) => match tr.get("current") {
                Some(Value::Number(n)) => n.as_f64()?.trunc() as i64,
                Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(v) => v, _ => return None },
                _ => return None,
            },
        };
        let slabel = spend_spec?.get("label").and_then(|v| v.as_str())?.to_string();
        if spend > have {
            return Some(detail400(&format!("Not enough {slabel} to spend {spend}")));
        }
        let cur_key = format!("{fid}_current");
        before.insert(cur_key.clone(), cf.get(&cur_key).cloned().unwrap_or(json!(have)));
        cf_new.insert(cur_key.clone(), json!(have - spend));
        after.insert(cur_key.clone(), json!(have - spend));
        if let Some(tally) = spend_spec?.get("tally").and_then(|v| v.as_str()) {
            let tally = tally.to_string();
            let spent_before = match cf.get(&tally) {
                None => 0,
                Some(v) => py_num_i(v, 0)?,
            };
            before.insert(tally.clone(), cf.get(&tally).cloned().unwrap_or(json!(spent_before)));
            cf_new.insert(tally.clone(), json!(spent_before + spend));
            after.insert(tally.clone(), json!(spent_before + spend));
            let into = spend_spec?.get("into").and_then(|v| v.as_str()).map(str::to_string);
            let every = match spend_spec?.get("every") {
                None | Some(Value::Null) | Some(Value::Bool(false)) => 0,
                Some(Value::Number(n)) => n.as_f64()?.trunc() as i64,
                Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(v) => v, _ => return None },
                Some(_) => return None,
            };
            if let (Some(into), ev) = (into, every.max(0)) {
                if ev > 0 {
                    let fld = t.fields.iter().find(|f| f.get("id").and_then(|v| v.as_str()) == Some(into.as_str()))?.clone();
                    // top = max([int(_num(o, 0)) for o in options or []] or [3])
                    let mut nums: Vec<i64> = fld.get("options").and_then(|o| o.as_array()).map(|a| a.iter().map(|o| py_num_i(o, 0)).collect::<Option<Vec<_>>>()).unwrap_or(None).unwrap_or_default();
                    let top = nums.pop().map(|m| nums.into_iter().chain([m]).max()).unwrap_or(Some(3)).unwrap_or(3);
                    // cur = int(_num(cf.get(into), _num(fld.default_value, 0)))
                    let default = py_num_i(fld.get("default_value").unwrap_or(&Value::Null), 0)?;
                    let cur = match cf.get(&into) {
                        None => default,
                        Some(v) => py_num_i(v, default)?,
                    };
                    let want = top.min(cur.max((spent_before + spend).div_euclid(ev)));
                    if want != cur {
                        before.insert(into.clone(), cf.get(&into).cloned().unwrap_or(json!(cur.to_string())));
                        cf_new.insert(into.clone(), json!(want.to_string()));
                        after.insert(into.clone(), json!(want.to_string()));
                    }
                }
            }
        }
    }
    let per = match spend_spec {
        Some(sp) => match sp.get("per") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => 1,
            Some(Value::Number(n)) => n.as_f64()?.trunc() as i64,
            Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(v) => v, _ => return None },
            Some(_) => return None,
        },
        None => 0,
    };
    let dice_n = (base + spend * per + m0d).clamp(1, 20);
    let threshold = match dice_spec.get("threshold") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 6,
        Some(Value::Number(n)) => n.as_f64()?.trunc() as i64,
        Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(v) => v, _ => return None },
        Some(_) => return None,
    };
    let explode = match dice_spec.get("explode") {
        None => true,
        Some(v) => py_truthy(Some(v)),
    };
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let mut dice_out: Vec<Value> = vec![];
    let mut extra = 0i64;
    let mut pending = dice_n;
    while pending > 0 {
        pending -= 1;
        let v: i64 = rng.gen_range(1..=10);
        let extra_die = dice_out.len() as i64 >= dice_n;
        dice_out.push(json!({"v": v, "ok": v >= threshold, "extra": extra_die}));
        if explode && v == 10 && extra < 40 {
            extra += 1;
            pending += 1;
        }
    }
    let successes = dice_out.iter().filter(|d| d.get("ok").and_then(|o| o.as_bool()).unwrap_or(false)).count() as i64;
    let ok = if need > 0 { json!(successes >= need) } else { Value::Null };
    if !before.is_empty() {
        orm::update(&c.db, "player_characters", ids[0], &[("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf_new))))])?;
        char_log(c, &pc, "resource", &format!("{} \u{2212}{spend} (dice pool)", spend_spec?.get("label").and_then(|v| v.as_str()).unwrap_or("")),
            &json!({"op": "cf", "values": before}))?;
    }
    let parts = json!([{"term": if explode { format!("{dice_n}d10 pool (6+ succeeds, 10 explodes)") } else { format!("{dice_n}d10 pool") },
        "rolls": dice_out.iter().map(|d| d.get("v").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(), "sum": successes}]);
    let notation = format!("{dice_n}d10 \u{00b7} {threshold}+ \u{00b7} {successes} success{}", if successes != 1 { "es" } else { "" });
    let (logged, shared) = save_roll(c, &world, &notation, &parts, successes, &format!("{label} \u{2014} {}", pc.get("name").and_then(|v| v.as_str()).unwrap_or("")))?;
    orm::touch(&c.db, wid)?;
    json_response(&json!({"kind": "pool", "dice": dice_out, "n": dice_n, "base": base, "spend": spend, "mod": m0d, "successes": successes,
        "need": need, "ok": ok, "shared": shared, "roll": logged, "fields": after, "label": label,
        "spend_label": spend_spec.and_then(|sp| sp.get("label").cloned()).unwrap_or(json!(""))}))
}

/// Python's str() of a JSON number (int: bare; float: repr) - None when the repr would differ
fn py_num_repr(n: &serde_json::Number) -> Option<String> {
    if let Some(i) = n.as_i64() {
        return Some(i.to_string());
    }
    let f = n.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
        Some(format!("{}", f as i64))
    } else {
        None
    }
}

/// Python's str() of a JSON value as pool_dice / the override read use it
fn py_str_val(v: &Value) -> Option<String> {
    match v {
        Value::Null => Some("None".into()),
        Value::String(t) => Some(t.clone()),
        Value::Bool(x) => Some(if *x { "True".into() } else { "False".into() }),
        Value::Number(n) => py_num_repr(n),
        _ => None,
    }
}

/// `int(_num(v, default))` — float() failing reads the default; a value this
/// float() port cannot do exactly (underscores, inf) is None: decline
fn py_num_i(v: &Value, default: i64) -> Option<i64> {
    match py_float(Some(v)) {
        Err(_) => None,
        Ok(None) => Some(default),
        Ok(Some(f)) if f.is_finite() && f.abs() < 9e15 => Some(f.trunc() as i64),
        Ok(Some(_)) => None,
    }
}

fn detail400(msg: &str) -> Response<Body> {
    crate::ai_more::detail(StatusCode::BAD_REQUEST, msg.to_string())
}

/// `_roll_log` + dice._save_roll: into the shared dice log when this viewer may read the dice
/// section; (the roll's response dict or None, shared?)
fn save_roll(c: &Ctx, world: &Map<String, Value>, notation: &str, breakdown: &Value, total: i64, label: &str) -> Option<(Value, bool)> {
    if !crate::pages::section_ok(&c.p, Some(world), "dice")? {
        return Some((Value::Null, false));
    }
    let wid = world.get("id")?.as_i64()?;
    let notation: String = notation.trim().chars().take(120).collect();
    // Python's ch.isprintable(): not a control and not a separator (a plain space stays)
    let label: String = label.chars().filter(|ch: &char| *ch == ' ' || (!ch.is_control() && !ch.is_whitespace())).collect::<String>().trim().to_string();
    let label: String = label.chars().take(80).collect();
    let user_name: Option<String> = c.db.query_row("SELECT display_name FROM users WHERE id = ?1", [c.p.user_id], |r| r.get(0)).ok()?;
    let user_name = user_name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into());
    let (stored, iso) = crate::writes::timestamps(std::time::SystemTime::now());
    c.db.execute("INSERT INTO main.dice_rolls (world_id, user_id, user_name, notation, label, breakdown, total, created_at, group_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        rusqlite::params![wid, c.p.user_id, user_name, notation, label, nd_render::py_dumps(breakdown), total, stored, crate::grp::new_row_group(&c.db, Some(wid))]).ok()?;
    let roll_id = c.db.last_insert_rowid();
    orm::signal(&c.db, wid, "dice")?;
    Some((json!({"id": roll_id, "user_name": user_name, "notation": notation, "label": label, "breakdown": breakdown,
        "total": total, "created_at": format!("{iso}Z")}), true))
}

fn pc_hp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let action = b.get("action").cloned().unwrap_or(json!("set"));
    let val = body_int!(b, "value");
    let before = col_int(&pc, "current_hp");
    let (max_hp, ..) = pc_maxima(&c.db, &pc)?;
    let temp = col_int(&pc, "temp_hp");
    let mut set: Vec<(&str, Sql)> = vec![];
    let mut after = pc.clone();
    let cur = match action.as_str() {
        Some("delta") => (before + val).min(max_hp + temp).max(0),
        Some("temp") => {
            set.push(("temp_hp", Sql::Integer(val.max(0))));
            after.insert("temp_hp".into(), json!(val.max(0)));
            before
        }
        Some("max") => {
            set.push(("max_hp", Sql::Integer(val.max(0))));
            after.insert("max_hp".into(), json!(val.max(0)));
            let (new_max, ..) = pc_maxima(&c.db, &after)?;
            if new_max != 0 { before.min(new_max) } else { before }
        }
        _ => val.min(max_hp + temp).max(0),
    };
    if action.as_str() != Some("temp") {
        set.push(("current_hp", Sql::Integer(cur)));
        after.insert("current_hp".into(), json!(cur));
    }
    orm::update(&c.db, "player_characters", ids[0], &set)?;
    log_num(c, &pc, "hp", "HP", before, cur)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let (max_after, ..) = pc_maxima(&c.db, &after)?;
    let field = |k: &str| after.get(k).cloned().unwrap_or(Value::Null);
    let or0 = |k: &str| if after.get(k).is_none_or(|v| v.is_null()) { json!(0) } else { field(k) };
    json_response(&json!({
        "current_hp": field("current_hp"),
        "max_hp": max_after,
        "temp_hp": or0("temp_hp"),
        "death_success": or0("death_saves_success"),
        "death_failure": or0("death_saves_failure"),
        "secondary_current": field("secondary_resource_current"),
    }))
}

/// The Shock / PP / MP steppers: (column, log op, label, which maximum, whether "rest" restores half)
fn pc_pool(c: &mut Ctx, id: i64, col: &str, op: &str, label: &str, which: usize, rest: bool, max_key: &str) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, id, true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, id)?;
    let action = b.get("action").cloned().unwrap_or(json!("set"));
    let val = body_int!(b, "value");
    let before = col_int(&pc, col);
    let m = pc_maxima(&c.db, &pc)?;
    let max = [m.0, m.1, m.2, m.3][which];
    let cur = match action.as_str() {
        Some("delta") => (before + val).min(max).max(0),
        Some("set") => val.min(max).max(0),
        Some("rest") if rest => (before + max.div_euclid(2)).min(max),
        _ => before,
    };
    orm::update(&c.db, "player_characters", id, &[(col, Sql::Integer(cur))])?;
    log_num(c, &pc, op, label, before, cur)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let mut out = Map::new();
    out.insert(col.into(), json!(cur));
    out.insert(max_key.into(), json!(max));
    json_response(&Value::Object(out))
}

fn pc_shock(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    pc_pool(c, ids[0], "shock_current", "shock", "Shock", 1, false, "shock_max")
}

fn pc_pp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    pc_pool(c, ids[0], "pp_current", "pp", "PP", 2, true, "pp_max")
}

fn pc_mp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    pc_pool(c, ids[0], "mp_current", "mp", "MP", 3, true, "mp_max")
}

/// XP_THRESHOLDS[level] for a level in 1..=19
pub(crate) fn xp_threshold(level: i64) -> i64 {
    XP_THRESHOLDS[level.clamp(0, 19) as usize]
}

const XP_THRESHOLDS: [i64; 20] = [0, 300, 900, 2700, 6500, 14000, 23000, 34000, 48000, 64000, 85000, 100000, 120000, 140000, 165000, 195000, 225000, 265000,
                                  305000, 355000];

fn pc_xp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let delta = body_int!(b, "delta");
    let level = pc.get("level")?.as_i64().filter(|l| *l >= 1)?;
    let before = col_int(&pc, "xp");
    let xp = (before + delta).max(0);
    orm::update(&c.db, "player_characters", ids[0], &[("xp", Sql::Integer(xp))])?;
    log_num(c, &pc, "xp", "XP", before, xp)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let lvl = level.min(20) as usize;
    let lo = XP_THRESHOLDS[lvl - 1];
    let hi = (lvl < 20).then(|| XP_THRESHOLDS[lvl]);
    let pct = match hi {
        Some(h) if h > lo => ((xp - lo).max(0) * 100 / (h - lo)).min(100),
        _ => 100,
    };
    json_response(&json!({"xp": xp, "xp_lo": lo, "xp_hi": hi, "xp_pct": pct}))
}

/// `clean_condition` for ASCII text (str.isprintable() beyond ASCII: Python's); None = Python's, Some("") = nothing usable
/// Python's str.isprintable(): everything but Cc, Cf, Cs, Co, Cn, Zl, Zp and Zs (a plain space IS
/// printable). The separator / format blocks are tabled; an unassigned codepoint (Cn, undetectable
/// without Unicode tables) passes — Python would drop it, and only a name made of those diverges.
pub(crate) fn py_printable(c: char) -> bool {
    if c.is_ascii() {
        return (' '..='~').contains(&c);
    }
    let u = c as u32;
    !(matches!(u,
        0x0080..=0x009F | 0x00A0 | 0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x08E2
        | 0x1680 | 0x180E | 0x2000..=0x200F | 0x2028..=0x202F | 0x205F..=0x206F | 0x3000
        | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F
    ))
}

fn clean_condition(v: &Value) -> Option<String> {
    let Value::String(raw) = v else { return Some(String::new()) };
    let text: String = raw.chars().filter(|ch| py_printable(*ch)).collect();
    let joined = nd_render::text::py_split_join(&text);
    let cut: String = joined.chars().take(40).collect();
    Some(cut.trim_matches(|ch: char| crate::markup::py_space(ch)).to_string())
}

pub(crate) fn clean_conditions(seq: &Value) -> Option<Vec<String>> {
    let (mut out, mut seen): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for raw in seq.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
        let cnd = clean_condition(raw)?;
        if !cnd.is_empty() && !seen.contains(&cnd.to_lowercase()) {
            seen.push(cnd.to_lowercase());
            out.push(cnd);
        }
    }
    out.truncate(12);
    Some(out)
}

fn pc_conditions(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let raw = pc.get("conditions_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let current = match serde_json::from_str::<Value>(raw) {
        Ok(v) => clean_conditions(&v)?,
        Err(_) => return None, // json.loads' own idea of bad JSON: Python's
    };
    let action = b.get("action").cloned().unwrap_or(json!("toggle"));
    let new = match action.as_str() {
        Some("set") => {
            let Some(list) = b.get("conditions").filter(|v| v.is_array()) else {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "conditions must be a list"));
            };
            clean_conditions(list)?
        }
        Some(a @ ("add" | "remove" | "toggle")) => {
            let name = clean_condition(b.get("name").unwrap_or(&Value::Null))?;
            if name.is_empty() {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "name is required"));
            }
            let has = current.iter().any(|x| x.eq_ignore_ascii_case(&name));
            if a == "remove" || (a == "toggle" && has) {
                current.iter().filter(|x| !x.eq_ignore_ascii_case(&name)).cloned().collect()
            } else if has {
                current.clone()
            } else if current.len() >= 12 {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "A character can have at most 12 conditions"));
            } else {
                current.iter().cloned().chain([name]).collect()
            }
        }
        _ => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "action must be add, remove, toggle or set")),
    };
    if new != current {
        let gained = new.iter().filter(|x| !current.contains(x)).map(|x| format!("+{x}"));
        let lost = current.iter().filter(|x| !new.contains(x)).map(|x| format!("\u{2212}{x}"));
        let text = gained.chain(lost).collect::<Vec<_>>().join(", ");
        char_log(c, &pc, "condition", &text, &json!({"op": "conditions", "value": current}))?;
    }
    orm::update(&c.db, "player_characters", ids[0], &[("conditions_json", s(&nd_render::py_dumps(&json!(new))))])?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"conditions": new}))
}

/// `raw` without the whitespace outside string literals, with every non-ASCII char written as the lowercase `\uXXXX` (surrogate pairs) that
/// `ensure_ascii` writes: the form two spellings of the same JSON share
fn json_skeleton(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let (mut in_str, mut esc) = (false, false);
    for ch in raw.chars() {
        if in_str {
            if esc {
                esc = false;
                out.push(ch);
            } else if ch == '\\' {
                esc = true;
                out.push(ch);
            } else {
                if ch == '"' {
                    in_str = false;
                }
                if (ch as u32) > 0x7f {
                    let mut b = [0u16; 2];
                    for u in ch.encode_utf16(&mut b) {
                        out.push_str(&format!("\\u{:04x}", u));
                    }
                } else {
                    out.push(ch);
                }
            }
        } else if ch == '"' {
            in_str = true;
            out.push(ch);
        } else if !matches!(ch, ' ' | '\t' | '\n' | '\r') {
            out.push(ch);
        }
    }
    out
}

/// A stored JSON column whose text Python's json.dumps would write again unchanged but for spacing and `\u` escaping (a browser posts it
/// compact; Python re-dumps whole columns on every write, so spacing never reaches a result). Numbers that serde would change (1.0, 1E5,
/// huge ints) still decline: those are Python's
fn canonical_json(raw: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(raw).ok()?;
    (json_skeleton(&nd_render::py_dumps(&v)) == json_skeleton(raw)).then_some(v)
}

fn pc_currency(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let raw = pc.get("currency_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let mut coins = if raw == "[]" { json!([]) } else { canonical_json(raw)? };
    // str(body.get("abbr") or "").strip().lower(): falsy values (null, false, 0, "", []) all become ""
    let key = match b.get("abbr") {
        None => String::new(),
        Some(v) if !py_truthy(Some(v)) => String::new(),
        Some(v) => match py_str_val(v) {
            Some(t) => strip(&t).to_lowercase(),
            None => return None,
        },
    };
    let text_of = |m: &Map<String, Value>, k: &str| -> Option<String> {
        match m.get(k) {
            None => Some(String::new()),
            Some(v) => py_str_val(v),
        }
    };
    let mut hit = None;
    for (i, coin) in coins.as_array()?.iter().enumerate() {
        let Some(m) = coin.as_object() else { continue };
        let (ab, lb) = (text_of(m, "abbr")?, text_of(m, "label")?);
        if !key.is_empty() && (ab.to_ascii_lowercase() == key || lb.to_ascii_lowercase() == key) {
            hit = Some((i, ab, lb));
            break;
        }
    }
    let Some((i, ab, lb)) = hit else {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No such currency on this character"));
    };
    let coin = coins.as_array_mut()?.get_mut(i)?.as_object_mut()?;
    let before = py_num_i(coin.get("value").unwrap_or(&Value::Null), 0)?;
    let val = body_int!(b, "value");
    let after = if b.get("action").and_then(|v| v.as_str()) == Some("delta") { (before + val).max(0) } else { val.max(0) };
    coin.insert("value".into(), json!(after));
    orm::update(&c.db, "player_characters", ids[0], &[("currency_json", s(&nd_render::py_dumps(&coins)))])?;
    let name = if !ab.is_empty() { ab.clone() } else { lb.clone() };
    if after != before {
        let label = if name.is_empty() { "coins".to_string() } else { name.clone() };
        let undo_abbr = if name.is_empty() { Value::Null } else { json!(name) };
        char_log(c, &pc, "currency", &format!("{label} {before} \u{2192} {after}"), &json!({"op": "currency", "abbr": undo_abbr, "value": before}))?;
    }
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"abbr": if name.is_empty() { Value::Null } else { json!(name) }, "value": after}))
}

/// `gi(k, d)`: `int(data.get(k) or d)` (an int() Python reads its own way - signs, spaces, other digits - is Python's)
fn form_int(f: &Form, k: &str, d: i64) -> Option<i64> {
    match f.get(k).filter(|v| !v.is_empty()) {
        None => Some(d),
        Some(v) => py_int(v),
    }
}

/// `gs(k, d)`: `str(data.get(k) or d).strip()`
fn form_text(f: &Form, k: &str, d: &str) -> String {
    strip(f.get(k).filter(|v| !v.is_empty()).unwrap_or(d))
}

/// `_apply_form(pc, data, partial)`: the columns to write (`cur` = the stored row, empty for a new character)
pub fn apply_pc_form_pub(db: &Connection, f: &Form, cur: &Map<String, Value>, partial: bool) -> Option<Vec<(&'static str, Sql)>> {
    apply_pc_form(db, f, cur, partial)
}

fn apply_pc_form(db: &Connection, f: &Form, cur: &Map<String, Value>, partial: bool) -> Option<Vec<(&'static str, Sql)>> {
    let has = |k: &str| !partial || f.has(k);
    let text_col = |k: &str| cur.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut cols: Vec<(&'static str, Sql)> = vec![];
    let mut name = text_col("name");
    for k in ["name", "player_name", "race", "char_class", "backstory", "notes"] {
        if has(k) {
            let v = form_text(f, k, "");
            if k == "name" {
                name = v;
            } else {
                cols.push((k, s(&v)));
            }
        }
    }
    cols.push(("name", s(if name.is_empty() { "Unnamed" } else { &name })));
    cols.push(("race_id", s(&form_text(f, "race_id", &text_col("race_id")))));
    cols.push(("profession_id", s(&form_text(f, "profession_id", &text_col("profession_id")))));
    if has("level") {
        cols.push(("level", Sql::Integer(form_int(f, "level", 1)?.clamp(1, 20))));
    }
    if has("xp") {
        cols.push(("xp", Sql::Integer(form_int(f, "xp", 0)?.max(0))));
    }
    let mut max_hp = col_int(cur, "max_hp");
    if has("max_hp") {
        max_hp = form_int(f, "max_hp", 0)?.max(0);
        cols.push(("max_hp", Sql::Integer(max_hp)));
    }
    let hp_given = has("current_hp") && !strip(f.get("current_hp").unwrap_or("")).is_empty();
    if hp_given {
        cols.push(("current_hp", Sql::Integer(form_int(f, "current_hp", max_hp)?)));
    }
    for k in ["shock_max", "shock_current", "pp_current", "mp_current"] {
        if has(k) {
            cols.push((k, Sql::Integer(form_int(f, k, 0)?.max(0))));
        }
    }
    for k in ["minor_edge", "major_edge"] {
        if has(k) {
            cols.push((k, s(&form_text(f, k, ""))));
        }
    }
    cols.push(("minor_edge_count", Sql::Integer(form_int(f, "minor_edge_count", col_int(cur, "minor_edge_count"))?.max(0))));
    cols.push(("major_edge_count", Sql::Integer(form_int(f, "major_edge_count", col_int(cur, "major_edge_count"))?.max(0))));
    let mut tpl = cur.get("sheet_template_id").and_then(|v| v.as_i64());
    if has("sheet_template_id") {
        tpl = match f.get("sheet_template_id").unwrap_or("") {
            "" => None,
            v if v.bytes().all(|b| b.is_ascii_digit()) && v.len() <= 15 => Some(v.parse().ok()?),
            v if v.is_ascii() => None,
            _ => return None, // str.isdigit() beyond ASCII: Python's
        };
        cols.push(("sheet_template_id", tpl.map_or(Sql::Null, Sql::Integer)));
    }
    for (k, empty) in [("custom_fields_json", "{}"), ("app_extra_json", "{}"), ("stats_json", "[]"), ("skills_json", "[]"), ("currency_json", "[]"),
                       ("equipment_json", "[]"), ("feats_json", "[]"), ("attacks_json", "[]"), ("cyberware_json", "[]"), ("conditions_json", "[]")] {
        if has(k) {
            let raw = f.get(k).filter(|v| !v.is_empty()).unwrap_or(empty);
            // json.loads decides: what it reads (bare NaN / Infinity included) is stored verbatim,
            // what it raises on becomes the default — never a decline
            if serde_json::from_str::<Value>(raw).is_err() {
                let python_ok = {
                    let stripped = raw.replace("NaN", "null").replace("Infinity", "null");
                    serde_json::from_str::<Value>(stripped.as_str()).is_ok()
                };
                if !python_ok {
                    cols.push((k, s(empty)));
                    continue;
                }
            }
            cols.push((k, s(raw)));
        }
    }
    if !partial && !hp_given {
        // pc_maxima of the new, unsaved character: its template relationship is not loaded yet, so a custom sheet counts as native here
        let mut m = Map::new();
        for (k, v) in &cols {
            if let Sql::Text(x) = v {
                m.insert(k.to_string(), json!(x));
            } else if let Sql::Integer(x) = v {
                m.insert(k.to_string(), json!(x));
            }
        }
        let stats = stat_values(&m)?;
        let native = !stats.is_empty() || tpl.filter(|t| *t != 0).is_none();
        let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
        let phys = if native { get("str") + get("dex") + get("bod") + get("per") } else { 0 };
        let _ = db;
        cols.push(("current_hp", Sql::Integer(if max_hp > 0 { max_hp } else if native { phys + 10 } else { 0 })));
    }
    cols.push(("updated_at", s(&orm::now_stamp())));
    Some(cols)
}

fn pc_new(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "portrait")?;
    let world = c.world_id()?;
    let mut owner = Sql::Null;
    if !c.p.is_gm {
        let owned: i64 = c.db.query_row("SELECT COUNT(*) FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2", [world, c.p.user_id], |r| r.get(0)).ok()?;
        let limit = c.p.world.as_ref()?.get("max_characters_per_player").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1).max(1);
        if owned >= limit {
            return None; // the limit's 400: Python's
        }
        owner = Sql::Integer(c.p.user_id);
    }
    let mut cols = apply_pc_form(&c.db, &f, &Map::new(), false)?;
    cols.push(("world_id", Sql::Integer(world)));
    cols.push(("owner_user_id", owner));
    if let Some(p) = &pick {
        if let Some(url) = save_picture(c, p, "portraits", true)? {
            cols.push(("portrait_url", s(&url)));
        }
    }
    let id = orm::insert(&c.db, "player_characters", &cols)?;
    redirect(&format!("/characters/{id}"))
}

fn pc_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "portrait")?;
    let pc = managed_pc(c, ids[0])?;
    let mut cols = apply_pc_form(&c.db, &f, &pc, true)?;
    if let Some(p) = &pick {
        if let Some(url) = save_picture(c, p, "portraits", true)? {
            cols.push(("portrait_url", s(&url)));
        }
    }
    orm::update(&c.db, "player_characters", ids[0], &cols)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    redirect(&format!("/characters/{}", ids[0]))
}

fn pc_owner(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0]) else {
        return Some(crate::idpages::refusal(404));
    };
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let world = pc.get("world_id")?.as_i64()?;
    let raw = opt(&f, "owner_user_id", "");
    if !raw.is_ascii() {
        return None;
    }
    let want = strip(raw);
    let mut cols: Vec<(&str, Sql)> = vec![];
    if want.is_empty() {
        cols.push(("owner_user_id", Sql::Null));
    } else {
        if !want.bytes().all(|b| b.is_ascii_digit()) {
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid player"));
        }
        let uid = py_int(&want).filter(|_| want.len() < 16)?; // beyond SQLite's integers Python's query raises (its 500)
        let Ok(target) = c.db.query_row::<(i64, Option<String>, Option<String>), _, _>("SELECT id, display_name, email FROM users WHERE id = ?1 AND is_gm = 0", [uid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))) else {
            return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Player not found"));
        };
        let member: i64 = c.db.query_row("SELECT COUNT(*) FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [world, uid], |r| r.get(0)).ok()?;
        if member == 0 {
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "That player isn't invited to this world"));
        }
        let others: Vec<String> = {
            let mut st = c.db.prepare_cached("SELECT name FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2 AND id != ?3 ORDER BY id").ok()?;
            let rows = st.query_map([world, uid, ids[0]], |r| r.get::<_, Option<String>>(0)).ok()?;
            let mut names = vec![];
            for r in rows {
                match r.ok()? { Some(n) => names.push(n), None => return None }
            }
            names
        };
        let limit = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", world)?.get("max_characters_per_player").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1).max(1);
        if others.len() as i64 >= limit {
            let who = match target.1.clone().filter(|v| !v.is_empty()) { Some(n) => n, None => target.2.clone()? };
            if limit <= 1 {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("{who} already owns \"{}\" in this world \u{2014} unassign that one first.", others[0])));
            }
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("{who} already owns {} characters in this world \u{2014} the limit is {limit}. Unassign one first, or raise the limit in the world's settings.", others.len())));
        }
        cols.push(("owner_user_id", Sql::Integer(target.0)));
        if pc.get("player_name").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
            // `target.display_name or target.email`
            let who = match target.1.filter(|v| !v.is_empty()) {
                Some(n) => Some(n),
                None => target.2,
            };
            cols.push(("player_name", who.map_or(Sql::Null, |w| s(&w))));
        }
    }
    orm::update(&c.db, "player_characters", ids[0], &cols)?;
    redirect(&format!("/characters/{}", ids[0]))
}

fn pc_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = managed_pc(c, ids[0])?;
    let world = pc.get("world_id")?.as_i64()?;
    drop_pc(c, ids[0], world)?;
    orm::touch(&c.db, world)?;
    redirect("/characters")
}

/// What character_delete and retire-to-NPC both do to the character: sheets unlinked, journal / prefs / log / shares / companions /
/// keepsakes dropped, `detach_pc` (party members, loot claims, calendar events), the row deleted
fn drop_pc(c: &Ctx, id: i64, world: i64) -> Option<()> {
    // detach_pc first, read-only, so anything it would rewrite that serde cannot (non-canonical JSON) sends the whole request to Python
    let mut party_writes: Vec<(i64, Vec<(&str, Sql)>)> = vec![];
    let mut stmt = c.db.prepare_cached("SELECT id, member_pc_ids_json, loot_json FROM parties WHERE world_id = ?1").ok()?;
    let parties: Vec<(i64, Option<String>, Option<String>)> =
        stmt.query_map([world], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.collect::<Result<_, _>>().ok()?;
    drop(stmt);
    for (pid, members, loot) in parties {
        let mut set: Vec<(&str, Sql)> = vec![];
        let members = members.filter(|m| !m.is_empty()).unwrap_or_else(|| "[]".into());
        let ids_in: Vec<i64> = match serde_json::from_str::<Value>(&members) {
            Ok(Value::Array(a)) => {
                if a.iter().any(|x| x.is_f64() || x.is_boolean()) {
                    return None; // isinstance(x, int) of bools / 1.0: Python's
                }
                a.iter().filter_map(|x| x.as_i64()).collect()
            }
            Ok(_) => vec![],
            Err(_) => return None,
        };
        if ids_in.contains(&id) {
            set.push(("member_pc_ids_json", s(&ints_json(&ids_in.into_iter().filter(|x| *x != id).collect::<Vec<_>>()))));
        }
        let loot = loot.filter(|l| !l.is_empty()).unwrap_or_else(|| "[]".into());
        if let Ok(mut lv) = serde_json::from_str::<Value>(&loot) {
            let mut changed = false;
            if let Value::Array(items) = &mut lv {
                for it in items.iter_mut() {
                    let Some(m) = it.as_object_mut() else { continue };
                    let claimed = match m.get("claimed_by") {
                        None | Some(Value::Null) => continue,
                        Some(Value::Array(a)) if !a.iter().any(|x| x.is_boolean()) => a.clone(),
                        _ => return None,
                    };
                    if claimed.iter().any(|x| x.as_i64() == Some(id) || x.as_f64() == Some(id as f64)) {
                        m.insert("claimed_by".into(), Value::Array(claimed.into_iter().filter(|x| x.as_f64() != Some(id as f64)).collect()));
                        changed = true;
                    }
                }
            }
            if changed {
                canonical_json(&loot)?;
                set.push(("loot_json", s(&nd_render::py_dumps(&lv))));
            }
        } else {
            return None; // bad JSON is no loot to Python, but serde also refuses some JSON json.loads takes: Python's
        }
        if !set.is_empty() {
            party_writes.push((pid, set));
        }
    }
    orm::bulk_update(&c.db, "character_sheets", &[("player_character_id", Sql::Null)], "player_character_id = ?", &[Sql::Integer(id)])?;
    for table in ["character_journal_entries", "character_prefs", "character_log", "character_shares", "character_companions", "character_keepsakes"] {
        c.db.execute(&format!("DELETE FROM {table} WHERE character_id = ?1"), [id]).ok()?;
    }
    for (pid, set) in party_writes {
        orm::update(&c.db, "parties", pid, &set)?;
    }
    orm::bulk_update(&c.db, "calendar_events", &[("character_id", Sql::Null)], "character_id = ?", &[Sql::Integer(id)])?;
    c.db.execute("DELETE FROM main.player_characters WHERE id = ?1", [id]).ok()?;
    Some(())
}

fn pc_level_up(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let id = _ids[0];
    let pc = managed_pc(c, id)?;
    let level = pc.get("level")?.as_i64()?;
    let (.., native) = pc_maxima(&c.db, &pc)?;
    // _levelup_ready: every False is the same 400 (a level outside 1..19 whose index Python reads
    // its own way is still Python's — only 1..20 is answered here)
    if (1..20).contains(&level) && (!native || col_int(&pc, "xp") < XP_THRESHOLDS[level as usize]) {
        return Some(detail400(&format!("Not enough XP to reach level {} yet.", level + 1)));
    }
    if level >= 20 {
        return Some(detail400(&format!("Not enough XP to reach level {} yet.", level + 1)));
    }
    orm::update(&c.db, "player_characters", id, &[("level", Sql::Integer(level + 1))])?;
    log_num(c, &pc, "level", "Level", level, level + 1)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"level": level + 1, "name": pc.get("name").cloned().unwrap_or(Value::Null)}))
}

/// `str(item.get(k, ""))`: a missing key is "", anything present goes through Python's str() —
/// null is "None", numbers their spelling, containers their repr
fn item_text(item: &Map<String, Value>, k: &str) -> Option<String> {
    match item.get(k) {
        None => Some(String::new()),
        Some(v) => py_str_val(v).or_else(|| match v {
            Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(v)),
            _ => None,
        }),
    }
}

/// A character's JSON list column (`json.loads(col or "[]")`), when it is canonical `json.dumps` output (or empty)
fn pc_list(pc: &Map<String, Value>, k: &str) -> Option<Vec<Value>> {
    let raw = pc.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match canonical_json(raw)? {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

/// A JSON list index Python's `isinstance(index, int)` accepts (bools are ints there: Python's)
/// Python's `index = body.get("index")`: isinstance(index, int) — a bool counts as 0/1, a float or
/// text does not — then the range check; every failure is the same 400 {"detail": "Invalid index"}
fn list_index(b: &Map<String, Value>, len: usize) -> Result<usize, Response<Body>> {
    let bad = crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid index");
    let i = match b.get("index") {
        Some(Value::Bool(x)) => *x as i64,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64().unwrap(),
        _ => return Err(bad),
    };
    if (0..len as i64).contains(&i) {
        Ok(i as usize)
    } else {
        Err(bad)
    }
}

fn pc_feats(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], false) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let mut feats = pc_list(&pc, "feats_json")?;
    if let Some(r) = list_refusal(&b, &feats, "Feat name is required", false)? {
        return Some(r);
    }
    match b.get("action").cloned().unwrap_or(json!("add")).as_str() {
        Some("add") => {
            let item = match b.get("item") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(o)) => o.clone(),
                _ => return None,
            };
            let name = strip(&item_text(&item, "name")?);
            if name.is_empty() {
                return None;
            }
            let mut e = Map::new();
            e.insert("name".into(), json!(name));
            for k in ["type", "rank", "notes"] {
                e.insert(k.into(), json!(item_text(&item, k)?));
            }
            if let Some(v) = item.get("id").filter(|v| !v.is_null()) {
                e.insert("id".into(), v.clone());
            }
            feats.push(Value::Object(e));
        }
        Some("remove") => {
            let i = match list_index(&b, feats.len()) { Ok(i) => i, Err(r) => return Some(r) };
            feats.remove(i);
        }
        _ => return Some(detail400("Unknown action")),
    }
    let list = Value::Array(feats);
    orm::update(&c.db, "player_characters", ids[0], &[("feats_json", s(&nd_render::py_dumps(&list)))])?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"feats": list}))
}

/// A Python number that remembers whether it is an int or a float (they print differently)
#[derive(Clone, Copy)]
enum PyNum {
    I(i64),
    F(f64),
}

impl PyNum {
    fn f(self) -> f64 {
        match self {
            PyNum::I(i) => i as f64,
            PyNum::F(f) => f,
        }
    }
    fn json(self) -> Value {
        match self {
            PyNum::I(i) => json!(i),
            PyNum::F(f) => json!(f),
        }
    }
    fn mul(self, o: PyNum) -> PyNum {
        match (self, o) {
            (PyNum::I(a), PyNum::I(b)) => PyNum::I(a * b),
            _ => PyNum::F(self.f() * o.f()),
        }
    }
    fn add(self, o: PyNum) -> PyNum {
        match (self, o) {
            (PyNum::I(a), PyNum::I(b)) => PyNum::I(a + b),
            _ => PyNum::F(self.f() + o.f()),
        }
    }
}

/// `_num(v, default)` = float(v), or the default whenever float() raises (None, a bool is 1.0/0.0,
/// numeric text, a list / dict); None only for what this float() cannot do exactly (underscore /
/// non-ASCII text, and infinities parse the same so they pass through)
fn py_num(v: Option<&Value>, default: PyNum) -> Option<PyNum> {
    match v {
        None | Some(Value::Null) => Some(default),
        Some(Value::Number(n)) => Some(PyNum::F(n.as_f64()?)),
        Some(Value::Bool(x)) => Some(PyNum::F(if *x { 1.0 } else { 0.0 })),
        Some(Value::String(t)) => match py_float(Some(&Value::String(t.clone()))) {
            Err(_) => None,
            Ok(None) => Some(default),
            Ok(Some(f)) => Some(PyNum::F(f)),
        },
        Some(Value::Array(_)) | Some(Value::Object(_)) => Some(default),
    }
}

/// `char_extras.carry_info(db, pc)` for the equipment list `equipment`
pub(crate) fn carry_info(db: &Connection, pc: &Map<String, Value>, equipment: &[Value]) -> Option<Value> {
    // used += float(weight or 0) * float(1 if qty is None else qty); an item float() refuses is skipped
    let mut used = 0.0f64;
    for it in equipment {
        let Some(m) = it.as_object() else { continue };
        let w = if py_truthy(m.get("weight")) { py_float(m.get("weight")).ok()? } else { Some(0.0) };
        let q = match m.get("qty") {
            None | Some(Value::Null) => Some(1.0),
            v => py_float(v).ok()?,
        };
        if let (Some(w), Some(q)) = (w, q) {
            used += w * q;
        }
    }
    // {str(id): float(value or 0)}: one value float() refuses empties the whole table
    let raw = pc.get("stats_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let mut stats: Vec<(String, f64)> = vec![];
    match serde_json::from_str::<Value>(raw).or_else(|e| if crate::config::python_free() { Ok(Value::Null) } else { Err(e) }).ok()? {
        Value::Array(a) => {
            for x in a {
                let Some(o) = x.as_object() else { continue };
                let v = if py_truthy(o.get("value")) { py_float(o.get("value")).ok()? } else { Some(0.0) };
                let Some(v) = v else {
                    stats.clear();
                    break;
                };
                let Some(id) = o.get("id").and_then(|v| v.as_str()).map(str::to_string) else { continue }; // str() of another id is never "str" / "bod"
                stats.retain(|(k, _)| *k != id);
                stats.push((id, v));
            }
        }
        _ if crate::config::python_free() => {}
        _ => return None,
    }
    let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0.0, |(_, v)| *v);
    if !used.is_finite() || !(5.0 * (get("str") + get("bod"))).is_finite() {
        return None;
    }
    let auto = (5.0 * (get("str") + get("bod"))).trunc() as i64;
    let custom = pc_prefs(db, pc.get("id")?.as_i64()?)?.get("carry_limit").cloned();
    let custom = match custom {
        Some(Value::Bool(_)) => return None,
        Some(Value::Number(n)) if n.as_f64()? > 0.0 => Some(n.as_f64()?.trunc() as i64),
        _ => None,
    };
    let limit = custom.unwrap_or(auto);
    let rounded = py_round(used, 1)?;
    Some(json!({"used": rounded, "limit": limit, "default": custom.is_none(), "over": limit > 0 && used > limit as f64}))
}

/// `char_extras.prefs(db, pc_id)` (a stored value serde would read differently from json.loads: Python's)
pub(crate) fn pc_prefs(db: &Connection, pc_id: i64) -> Option<Map<String, Value>> {
    let raw: Option<Option<String>> = db.query_row("SELECT prefs_json FROM character_prefs WHERE character_id = ?1 LIMIT 1", [pc_id], |r| r.get(0)).ok();
    let raw = raw.flatten().filter(|s| !s.is_empty()).unwrap_or_else(|| "{}".into());
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(o)) => Some(o),
        Ok(_) => Some(Map::new()),
        Err(_) => None,
    }
}

/// Python's 400s for a body json.loads cannot read ("Invalid JSON body") or that is not an object; Some(None) when it is an object,
/// None for a body serde cannot read that Python might (NaN, lone surrogates, a BOM, numbers out of range, deep nesting)
fn json_body_refusal(body: &[u8]) -> Option<Option<Response<Body>>> {
    json_body_refusal_as(body, "Invalid JSON body", "JSON body must be an object")
}

/// `json_body_refusal` with a route's own two messages
fn json_body_refusal_as(body: &[u8], invalid: &str, not_object: &str) -> Option<Option<Response<Body>>> {
    json_parse_refusal(body, invalid, Some(not_object))
}

/// The 400 for a body json.loads cannot read; with `not_object` also for a body that is not an object (None = any JSON will do)
fn json_parse_refusal(body: &[u8], invalid: &str, not_object: Option<&str>) -> Option<Option<Response<Body>>> {
    let detail = crate::ai_more::detail;
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(_)) => Some(None),
        Ok(_) => Some(not_object.map(|m| detail(StatusCode::BAD_REQUEST, m))),
        Err(e) => {
            // json.loads(bytes) reads UTF-16 / 32 by a BOM or NUL bytes up front; anything else is UTF-8, and bytes that are not is its error
            let head = &body[..body.len().min(4)];
            let other_encoding = head.contains(&0) || [&b"\xef\xbb\xbf"[..], b"\xff\xfe", b"\xfe\xff"].iter().any(|b| body.starts_with(b));
            let Ok(text) = std::str::from_utf8(body) else {
                return if other_encoding { None } else { Some(Some(detail(StatusCode::BAD_REQUEST, invalid))) };
            };
            let why = e.to_string();
            if why.contains("out of range") || why.contains("recursion limit") {
                return None;
            }
            if text.contains("NaN") || text.contains("Infinity") || text.contains("\\u") || text.starts_with('\u{feff}') {
                return None;
            }
            Some(Some(detail(StatusCode::BAD_REQUEST, invalid)))
        }
    }
}

/// Python's refusals that come before a character quick-edit reads anything else: (when `body_first`, `_json_dict_raw`'s bad body,) no
/// such character (404), not the GM or its owner (403; Python does not check the world). None when it goes on - or for a body
/// serde cannot read that Python might (NaN, lone surrogates, other encodings), which the handler then declines.
fn pc_gate(c: &Ctx, id: i64, body_first: bool) -> Option<Response<Body>> {
    let detail = crate::ai_more::detail;
    if body_first {
        if let Some(r) = json_body_refusal(c.body)? {
            return Some(r);
        }
    }
    let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id) else {
        return Some(detail(StatusCode::NOT_FOUND, "Not Found"));
    };
    if !(c.p.is_gm || pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id)) {
        return Some(detail(StatusCode::FORBIDDEN, "Forbidden"));
    }
    None
}

/// Python's refusal for a bad `index` (missing, not an int, out of range, or not an object when `need_obj`); None to decline on a
/// bool, which Python takes as an int
/// True when Python's index check would refuse: isinstance(index, int) — a bool counts as 0/1 —
/// in range, and (for qty / weight) pointing at a dict. Every failure is the same 400.
fn bad_index(b: &Map<String, Value>, list: &[Value], need_obj: bool) -> Option<bool> {
    let i = match b.get("index") {
        Some(Value::Bool(x)) => *x as i64,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return Some(true),
    };
    Some(!(0..list.len() as i64).contains(&i) || (need_obj && !list[i as usize].is_object()))
}

/// The 400s of the equipment / feats lists (`name_msg` for an empty name to add; `qty` and `weight` only when `qty_actions`); Some(None)
/// when it goes on, None to decline
fn list_refusal(b: &Map<String, Value>, list: &[Value], name_msg: &str, qty_actions: bool) -> Option<Option<Response<Body>>> {
    let refuse = |m: &str| Some(Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m)));
    match b.get("action").cloned().unwrap_or(json!("add")).as_str() {
        Some("add") => {
            let empty = match b.get("item") {
                None | Some(Value::Null) => true,
                Some(Value::Object(o)) => match o.get("name") {
                    None => true,
                    Some(Value::String(s)) => strip(s).is_empty(),
                    _ => false,
                },
                Some(v) if !py_truthy(Some(v)) => true,
                _ => return None, // a truthy non-object: Python fails on it
            };
            if empty {
                return refuse(name_msg);
            }
        }
        Some("remove") => if bad_index(b, list, false)? { return refuse("Invalid index") },
        Some("qty" | "weight") if qty_actions => if bad_index(b, list, true)? { return refuse("Invalid index") },
        _ => return refuse("Unknown action"),
    }
    Some(None)
}

fn pc_equipment(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], false) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    if let Some(r) = list_refusal(&b, &pc_list(&pc, "equipment_json")?, "Item name is required", true)? {
        return Some(r);
    }
    let before = pc.get("equipment_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]").to_string();
    let mut eq = pc_list(&pc, "equipment_json")?;
    let action = b.get("action").cloned().unwrap_or(json!("add"));
    let mut added_name = None;
    match action.as_str() {
        Some("add") => {
            let item = match b.get("item") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(o)) if o.is_empty() => Map::new(),
                Some(Value::Object(o)) => o.clone(),
                _ => return None,
            };
            let raw_name = item_text(&item, "name")?;
            let name = strip(&raw_name);
            if name.is_empty() {
                return None;
            }
            let qty = py_num(item.get("qty"), PyNum::I(1))?;
            let qty = match qty {
                PyNum::I(i) => i,
                PyNum::F(f) if f.is_finite() && f.abs() < 1e15 => f.trunc() as i64,
                _ => return None,
            };
            let mut e = Map::new();
            e.insert("name".into(), json!(name));
            e.insert("qty".into(), json!(qty));
            e.insert("weight".into(), py_num(item.get("weight"), PyNum::I(0))?.json());
            e.insert("equipped".into(), json!(py_truthy(item.get("equipped"))));
            e.insert("notes".into(), json!(item_text(&item, "notes")?));
            for k in ["id", "category", "cost"] {
                if let Some(v) = item.get(k).filter(|v| !v.is_null()) {
                    e.insert(k.into(), v.clone());
                }
            }
            eq.push(Value::Object(e));
            added_name = Some(raw_name);
        }
        Some("remove") => {
            let i = match list_index(&b, eq.len()) { Ok(i) => i, Err(r) => return Some(r) };
            eq.remove(i);
        }
        Some(a @ ("qty" | "weight")) => {
            let i = match list_index(&b, eq.len()) { Ok(i) => i, Err(r) => return Some(r) };
            let it = match eq.get_mut(i).and_then(|v| v.as_object_mut()) {
                Some(m) => m,
                None => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid index")),
            };
            if a == "qty" {
                let q = match py_num(it.get("qty"), PyNum::I(1))? {
                    PyNum::I(v) => v,
                    PyNum::F(f) if f.is_finite() && f.abs() < 1e15 => f.trunc() as i64,
                    _ => return None,
                };
                let delta = body_int!(b, "delta");
                it.insert("qty".into(), json!((q + delta).min(9999).max(0)));
            } else {
                // max(0, min(9999, float)): the int bound itself when it wins or ties (min / max return their first argument then)
                let v = match py_num(b.get("value"), PyNum::I(0))? {
                    PyNum::I(_) => PyNum::I(0),
                    PyNum::F(f) => {
                        let m = if f >= 9999.0 { PyNum::I(9999) } else { PyNum::F(f) };
                        if m.f() <= 0.0 && !(m.f() > 0.0) { PyNum::I(0) } else { m }
                    }
                };
                it.insert("weight".into(), v.json());
            }
        }
        _ => return Some(detail400("Unknown action")),
    }
    let list = Value::Array(eq.clone());
    let after = nd_render::py_dumps(&list);
    orm::update(&c.db, "player_characters", ids[0], &[("equipment_json", s(&after))])?;
    if after != before {
        let what = match action.as_str() {
            Some("add") => format!("added {}", added_name.unwrap_or_default()),
            Some("remove") => "removed an item".into(),
            _ => "changed a quantity / weight".into(),
        };
        let undo = if before.chars().count() <= 20000 { json!({"op": "equipment", "value": before}) } else { json!({}) };
        char_log(c, &pc, "equipment", &format!("Equipment: {what}"), &undo)?;
    }
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let mut total = PyNum::I(0);
    for it in &eq {
        if let Some(m) = it.as_object() {
            total = total.add(py_num(m.get("weight"), PyNum::I(0))?.mul(py_num(m.get("qty"), PyNum::I(1))?));
        }
    }
    let carry = carry_info(&c.db, &pc, &eq)?;
    json_response(&json!({"equipment": list, "total_weight": total.json(), "carry": carry}))
}

fn pc_carry_limit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let val = body_int!(b, "value").clamp(0, 99999);
    let existing: Option<i64> = c.db.query_row("SELECT id FROM character_prefs WHERE character_id = ?1 LIMIT 1", [ids[0]], |r| r.get(0)).ok();
    let mut data = if existing.is_some() { pc_prefs(&c.db, ids[0])? } else { Map::new() };
    if val == 0 {
        data.remove("carry_limit");
    } else {
        data.insert("carry_limit".into(), json!(val));
    }
    let text = nd_render::py_dumps(&Value::Object(data));
    match existing {
        Some(pid) => {
            orm::update(&c.db, "character_prefs", pid, &[("prefs_json", s(&text))])?;
        }
        None => {
            orm::insert(&c.db, "character_prefs", &[("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)), ("character_id", Sql::Integer(ids[0])),
                                                    ("prefs_json", s(&text))])?;
        }
    }
    let eq = pc_list(&pc, "equipment_json")?;
    json_response(&json!({"carry": carry_info(&c.db, &pc, &eq)?}))
}

/// Python's `bool(v)` for a JSON value
pub fn py_strip_pub(t: &str) -> String {
    strip(t)
}

pub fn py_truthy_pub(v: Option<&Value>) -> bool {
    py_truthy(v)
}

fn py_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `_pc_to_npc_markdown(pc)`
fn pc_npc_markdown(db: &Connection, pc: &Map<String, Value>) -> Option<String> {
    let txt = |k: &str| pc.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut parts: Vec<String> = vec![];
    let level = pc.get("level").and_then(|v| v.as_i64()).unwrap_or(0);
    let lvl = if level != 0 && pc_maxima(db, pc)?.4 { format!("Level {level}") } else { String::new() };
    let class_line = [txt("char_class"), txt("race"), lvl].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    if !class_line.is_empty() {
        parts.push(format!("*{class_line}*"));
    }
    let tagline = [txt("background"), txt("alignment")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    if !tagline.is_empty() {
        parts.push(tagline);
    }
    let appearance = [("Age", "age"), ("Height", "height"), ("Weight", "weight_app"), ("Eyes", "eyes"), ("Skin", "skin"), ("Hair", "hair")]
        .iter()
        .filter_map(|(label, k)| {
            let v = match pc.get(*k) {
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.to_string(),
                _ => return None,
            };
            Some(format!("{label}: {v}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    for (heading, text) in [("Appearance", appearance), ("Personality", txt("personality_traits")), ("Ideals", txt("ideals")), ("Bonds", txt("bonds")),
                            ("Flaws", txt("flaws")), ("Backstory", txt("backstory")), ("Notes", txt("notes"))] {
        if !text.is_empty() {
            parts.extend([String::new(), format!("## {heading}"), String::new(), text]);
        }
    }
    Some(strip(&parts.join("\n")))
}

fn pc_retire(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?;
    let world = pc.get("world_id")?.as_i64()?;
    if Some(world) != c.world_id() {
        return None;
    }
    let player = pc.get("player_name").and_then(|v| v.as_str()).unwrap_or("");
    let portrait = pc.get("portrait_url").and_then(|v| v.as_str()).unwrap_or("");
    let eid = orm::insert(
        &c.db,
        "entities",
        &[
            ("world_id", Sql::Integer(world)),
            ("kind", s("character")),
            ("name", pc.get("name").and_then(|v| v.as_str()).map_or(Sql::Null, s)),
            ("summary", if player.is_empty() { Sql::Null } else { s(&format!("Formerly played by {player}.")) }),
            ("body", s(&pc_npc_markdown(&c.db, &pc)?)),
            ("image_url", if portrait.is_empty() { Sql::Null } else { s(portrait) }),
            ("visible_to_players", Sql::Integer(1)),
        ],
    )?;
    drop_pc(c, ids[0], world)?;
    orm::touch(&c.db, world)?;
    redirect(&format!("/entity/{eid}"))
}

fn pc_portrait_from_url(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let job_id = b.get("job_id")?.as_i64()?;
    let url = strip(b.get("url")?.as_str()?);
    let pc = managed_pc(c, ids[0])?;
    let job = row(&c.db, "SELECT * FROM image_jobs WHERE id = ?1", job_id)?;
    if job.get("world_id") != pc.get("world_id") || !(c.p.is_gm || job.get("created_by_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id)) {
        return None;
    }
    let raw = job.get("result_urls_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let Ok(Value::Array(urls)) = serde_json::from_str::<Value>(raw) else { return None };
    if !urls.iter().any(|u| u.as_str() == Some(url.as_str())) {
        return None;
    }
    orm::update(&c.db, "player_characters", ids[0], &[("portrait_url", s(&url))])?;
    json_response(&json!({"ok": true}))
}

/// `_apply_sync_json(pc, data)`: the columns to write (`cur` = the stored row, empty for a new character)
fn apply_pc_sync(b: &Map<String, Value>, cur: &Map<String, Value>) -> Option<Vec<(&'static str, Sql)>> {
    // gi: int(data.get(k, d)) for a JSON int (floats, text and bools are int()'s: Python's); None / missing = the default
    let gi = |k: &str, d: i64| -> Option<i64> {
        match b.get(k) {
            None | Some(Value::Null) => Some(d),
            Some(Value::Number(n)) => n.as_i64(),
            _ => None,
        }
    };
    let gs = |k: &str, d: &str| -> Option<String> {
        match b.get(k) {
            None | Some(Value::Null) => Some(strip(d)),
            Some(Value::String(v)) => Some(strip(v)),
            _ => None,
        }
    };
    let text_col = |k: &str| cur.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let int_col = |k: &str| cur.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0);
    let mut cols: Vec<(&'static str, Sql)> = vec![];
    for k in ["name", "player_name", "race", "char_class", "backstory", "notes"] {
        let v = gs(k, "")?;
        cols.push((k, s(if k == "name" && v.is_empty() { "Unnamed" } else { &v })));
    }
    cols.push(("race_id", s(&gs("race_id", &text_col("race_id"))?)));
    cols.push(("profession_id", s(&gs("profession_id", &text_col("profession_id"))?)));
    // the scalar loop has just set pc.level / pc.xp to str() text ("" when absent), so `pc.level or 1` / `pc.xp or 0` are 1 / 0 here
    cols.push(("level", Sql::Integer(gi("level", 1)?.clamp(1, 20))));
    cols.push(("xp", Sql::Integer(gi("xp", 0)?.max(0))));
    let max_hp = gi("max_hp", 0)?.max(0);
    cols.push(("max_hp", Sql::Integer(max_hp)));
    cols.push(("current_hp", Sql::Integer(gi("current_hp", max_hp)?)));
    for k in ["shock_max", "shock_current", "pp_current", "mp_current"] {
        cols.push((k, Sql::Integer(gi(k, 0)?.max(0))));
    }
    cols.push(("minor_edge", s(&gs("minor_edge", "")?)));
    cols.push(("major_edge", s(&gs("major_edge", "")?)));
    cols.push(("minor_edge_count", Sql::Integer(gi("minor_edge_count", int_col("minor_edge_count").unwrap_or(0))?.max(0))));
    cols.push(("major_edge_count", Sql::Integer(gi("major_edge_count", int_col("major_edge_count").unwrap_or(0))?.max(0))));
    cols.push((
        "sheet_template_id",
        match b.get("sheet_template_id") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => Sql::Null,
            Some(Value::Number(n)) if n.as_i64() == Some(0) => Sql::Null,
            Some(Value::Number(n)) => Sql::Integer(n.as_i64()?),
            Some(Value::String(v)) if v.is_empty() => Sql::Null,
            _ => return None,
        },
    ));
    for k in ["custom_fields_json", "app_extra_json"] {
        let v = b.get(k).filter(|v| v.is_object()).cloned().unwrap_or(json!({}));
        cols.push((k, s(&nd_render::py_dumps(&v))));
    }
    for k in ["stats_json", "skills_json", "currency_json", "equipment_json", "feats_json", "attacks_json", "cyberware_json", "conditions_json"] {
        let v = b.get(k).filter(|v| v.is_array()).cloned().unwrap_or(json!([]));
        cols.push((k, s(&nd_render::py_dumps(&v))));
    }
    cols.push(("updated_at", s(&orm::now_stamp())));
    Some(cols)
}

/// `_pc_to_sync_dict(pc)` of the stored row
pub(crate) fn pc_sync_dict(pc: &Map<String, Value>) -> Option<Value> {
    let txt = |k: &str| json!(pc.get(k).and_then(|v| v.as_str()).unwrap_or(""));
    let num = |k: &str| json!(pc.get(k).and_then(|v| v.as_i64()).unwrap_or(0));
    let mut d = Map::new();
    d.insert("id".into(), pc.get("id")?.clone());
    d.insert("world_id".into(), pc.get("world_id")?.clone());
    d.insert("updated_at".into(), py_isoformat_pub(pc.get("updated_at")));
    d.insert("portrait_url".into(), txt("portrait_url"));
    d.insert("sheet_template_id".into(), pc.get("sheet_template_id").cloned().unwrap_or(Value::Null));
    for k in ["name", "player_name", "race", "char_class", "backstory", "notes"] {
        d.insert(k.into(), txt(k));
    }
    d.insert("level".into(), json!(pc.get("level").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1)));
    d.insert("xp".into(), num("xp"));
    d.insert("race_id".into(), txt("race_id"));
    d.insert("profession_id".into(), txt("profession_id"));
    for k in ["max_hp", "current_hp", "shock_max", "shock_current", "pp_current", "mp_current", "minor_edge_count", "major_edge_count"] {
        d.insert(k.into(), num(k));
    }
    d.insert("minor_edge".into(), txt("minor_edge"));
    d.insert("major_edge".into(), txt("major_edge"));
    for (k, empty) in [("custom_fields_json", "{}"), ("app_extra_json", "{}"), ("stats_json", "[]"), ("skills_json", "[]"), ("currency_json", "[]"),
                       ("equipment_json", "[]"), ("feats_json", "[]"), ("attacks_json", "[]"), ("cyberware_json", "[]"), ("conditions_json", "[]")] {
        let raw = pc.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or(empty);
        d.insert(k.into(), serde_json::from_str(raw).ok()?);
    }
    Some(Value::Object(d))
}

/// `PUT /api/characters/<id>/sync`
fn pc_sync_put(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let cols = apply_pc_sync(&b, &pc)?;
    orm::update(&c.db, "player_characters", ids[0], &cols)?;
    json_response(&pc_sync_dict(&row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?)?)
}

fn pc_sync_create(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    if Some(ids[0]) != c.world_id() {
        return None; // another world's access check: Python's
    }
    if !c.p.is_gm {
        let owned: i64 = c.db.query_row("SELECT COUNT(*) FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2", [ids[0], c.p.user_id], |r| r.get(0)).ok()?;
        let limit = c.p.world.as_ref()?.get("max_characters_per_player").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1).max(1);
        if owned >= limit {
            return None;
        }
    }
    let mut cols = apply_pc_sync(&b, &Map::new())?;
    cols.push(("world_id", Sql::Integer(ids[0])));
    cols.push(("owner_user_id", Sql::Integer(c.p.user_id)));
    let id = orm::insert(&c.db, "player_characters", &cols)?;
    json_response(&pc_sync_dict(&row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id)?)?)
}

// ── sessions, continued ──────────────────────────────────────────────────────

fn session_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = editable_session(c, ids[0])?;
    // pictures uploaded for the session go with it (delete_own_pictures: files, thumbnails, display copies): Python's
    let media = gs.get("recap_media_json").and_then(|v| v.as_str()).unwrap_or("");
    if !media.is_empty() {
        match serde_json::from_str::<Value>(media) {
            Ok(Value::Array(items)) => {
                if items.iter().any(|it| it.get("kind").and_then(|k| k.as_str()) == Some("image") && py_truthy(it.get("own"))) {
                    return None;
                }
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    let id = ids[0];
    orm::bulk_update(&c.db, "combat_sessions", &[("game_session_id", Sql::Null)], "game_session_id = ?", &[Sql::Integer(id)])?;
    orm::bulk_update(&c.db, "facts", &[("game_session_id", Sql::Null)], "game_session_id = ?", &[Sql::Integer(id)])?;
    c.db.execute("DELETE FROM main.game_sessions WHERE id = ?1", [id]).ok()?;
    // the raw-recording archive, <DB_PATH dir>/uploads/live/<id> (shutil.rmtree(..., ignore_errors=True))
    let live = uploads_root(c)?.join("live").join(id.to_string());
    c.removals.push(live);
    redirect("/sessions")
}

fn session_recap_publish(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    editable_session(c, ids[0])?;
    let text = f.get("player_summary").unwrap_or("").to_string();
    let published = !opt(&f, "publish", "").is_empty() && !strip(&text).is_empty();
    orm::update(&c.db, "game_sessions", ids[0], &[("player_summary", s(&text)), ("player_summary_published", Sql::Integer(published as i64))])?;
    redirect(&format!("/sessions/{}", ids[0]))
}

fn session_live_clear(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    editable_session(c, ids[0])?;
    orm::update(&c.db, "game_sessions", ids[0], &[("live_transcript", s("")), ("live_transcript_segments_json", s(""))])?;
    json_response(&json!({"transcript": ""}))
}

/// A stored JSON list column as `json.loads(col or "[]")` reads it (canonical text only, else Python's)
fn stored_list(m: &Map<String, Value>, k: &str) -> Option<Vec<Value>> {
    let raw = m.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match canonical_json(raw)? {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

fn session_loot(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let gs = editable_session(c, ids[0])?;
    let mut loot = stored_list(&gs, "loot_json")?;
    let action = b.get("action");
    if action.and_then(|v| v.as_str()) == Some("add") {
        let qty = match b.get("qty") {
            None => 1,
            Some(v) if !py_truthy(Some(v)) => 1,
            Some(Value::Number(n)) => n.as_i64()?,
            _ => return None, // int() of text / floats: Python's
        };
        let mut item = Map::new();
        item.insert("name".into(), b.get("name").cloned().unwrap_or(json!("Item")));
        item.insert("qty".into(), json!(qty));
        item.insert("notes".into(), b.get("notes").cloned().unwrap_or(json!("")));
        loot.push(Value::Object(item));
        let list = Value::Array(loot);
        orm::update(&c.db, "game_sessions", ids[0], &[("loot_json", s(&nd_render::py_dumps(&list)))])?;
        return json_response(&json!({"loot": list}));
    }
    let idx = match b.get("index") {
        None => -1,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    if !(0..loot.len() as i64).contains(&idx) {
        return None;
    }
    let item = loot.remove(idx as usize);
    let list = Value::Array(loot);
    orm::update(&c.db, "game_sessions", ids[0], &[("loot_json", s(&nd_render::py_dumps(&list)))])?;
    if action.and_then(|v| v.as_str()) == Some("transfer") {
        if let Some(pid) = gs.get("party_id").and_then(|v| v.as_i64()) {
            if let Some(party) = row(&c.db, "SELECT * FROM parties WHERE id = ?1", pid) {
                let mut pl = stored_list(&party, "loot_json")?;
                pl.push(item);
                orm::update(&c.db, "parties", pid, &[("loot_json", s(&nd_render::py_dumps(&Value::Array(pl))))])?;
            }
        }
    }
    json_response(&json!({"loot": list}))
}

fn session_xp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let gs = editable_session(c, ids[0])?;
    let delta = match b.get("delta") {
        None => 0,
        Some(Value::Number(n)) => n.as_i64().filter(|v| v.abs() < 1 << 40)?,
        _ => return None,
    };
    let party = gs.get("party_id").and_then(|v| v.as_i64()).and_then(|pid| row(&c.db, "SELECT * FROM parties WHERE id = ?1", pid));
    let given = b.get("pc_ids").cloned().unwrap_or(Value::Null);
    let pc_ids: Vec<i64> = if py_truthy(Some(&given)) {
        given.as_array()?.iter().map(|v| v.as_i64()).collect::<Option<_>>()?
    } else if let Some(p) = &party {
        stored_list(p, "member_pc_ids_json")?.iter().map(|v| v.as_i64()).collect::<Option<_>>()?
    } else {
        vec![]
    };
    let mut pcs: Vec<Map<String, Value>> = vec![];
    let mut seen: Vec<i64> = vec![];
    let mut sorted = pc_ids.clone();
    sorted.sort();
    for id in sorted {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        if let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id) {
            pcs.push(pc);
        }
    }
    let (mut updated, mut awarded) = (vec![], Map::new());
    for pc in &pcs {
        let xp = pc.get("xp")?.as_i64()?; // a NULL xp is Python's TypeError
        let tpl = pc.get("sheet_template_id").and_then(|v| v.as_i64()).filter(|t| *t != 0);
        if tpl.is_some() && !pc_maxima(&c.db, pc)?.4 {
            return None; // a custom system's own XP fields (apply_xp_award): Python's
        }
        orm::update(&c.db, "player_characters", pc.get("id")?.as_i64()?, &[("xp", Sql::Integer((xp + delta).max(0)))])?;
        let name = pc.get("name").cloned().unwrap_or(Value::Null);
        updated.push(name.clone());
        match name {
            Value::String(n) => {
                awarded.insert(n, json!(delta));
            }
            _ => return None, // a None name as a dict key: Python's
        }
    }
    let total = col_int(&gs, "xp_awarded") + delta;
    orm::update(&c.db, "game_sessions", ids[0], &[("xp_awarded", Sql::Integer(total))])?;
    if let (Some(p), false) = (&party, awarded.is_empty()) {
        let mut ledger = stored_list(p, "xp_json")?;
        let now = orm::now_stamp();
        ledger.push(json!({"ts": now[..19].replacen(' ', "T", 1), "amount": delta, "session_id": ids[0], "awarded": Value::Object(awarded)}));
        let keep = ledger.split_off(ledger.len().saturating_sub(100));
        orm::update(&c.db, "parties", p.get("id")?.as_i64()?, &[("xp_json", s(&nd_render::py_dumps(&Value::Array(keep))))])?;
    }
    orm::touch(&c.db, gs.get("world_id")?.as_i64()?)?;
    json_response(&json!({"updated": updated, "xp_awarded": total}))
}

// ── calendar settings (app/routers/calendar.py calendar_config_save, app/calendar_config.py) ──

/// Why a Python cleaner would stop: ValueError, TypeError, or a value this port does not read the way Python would (that request is Python's)
#[derive(Debug, Clone, Copy, PartialEq)]
enum PyErr {
    Value,
    Type,
    Unsure,
}

/// Python's `int(text)` for ASCII text (whitespace, a sign, digits with single underscores); Err(Value) for what int() refuses
fn py_int_text(s: &str) -> Result<i64, PyErr> {
    if !s.is_ascii() {
        return Err(PyErr::Unsure);
    }
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b' || ('\x1c'..='\x1f').contains(&c));
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    let ok = !body.is_empty() && !body.starts_with('_') && !body.ends_with('_') && !body.contains("__") && body.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    if !ok {
        return Err(PyErr::Value);
    }
    let digits: String = body.chars().filter(|c| *c != '_').collect();
    if digits.len() > 17 {
        return Err(PyErr::Unsure);
    }
    let n: i64 = digits.parse().map_err(|_| PyErr::Unsure)?;
    Ok(if t.starts_with('-') { -n } else { n })
}

/// Python's `int(v)` for a JSON value
fn py_int_value(v: &Value) -> Result<i64, PyErr> {
    match v {
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Ok(i),
            None => {
                let f = n.as_f64().ok_or(PyErr::Unsure)?;
                if f.is_finite() && f.abs() < 1e17 { Ok(f.trunc() as i64) } else { Err(PyErr::Unsure) }
            }
        },
        Value::String(s) => py_int_text(s),
        _ => Err(PyErr::Type),
    }
}

/// `int(m.get(k) or default)`
fn py_int_or(v: Option<&Value>, default: i64) -> Result<i64, PyErr> {
    match v {
        Some(x) if py_truthy(Some(x)) => py_int_value(x),
        _ => Ok(default),
    }
}

/// `str(m.get(k) or default)` for text (str() of other truthy values: Python's)
fn py_str_or(v: Option<&Value>, default: &str) -> Result<String, PyErr> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(x) if py_truthy(Some(x)) => Err(PyErr::Unsure),
        _ => Ok(default.to_string()),
    }
}

/// `clean_color`
fn clean_color(v: Option<&Value>) -> Result<String, PyErr> {
    let text = strip(&py_str_or(v, "")?);
    let b = text.as_bytes();
    let hex = (b.len() == 4 || b.len() == 7) && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit());
    Ok(if hex { text } else { String::new() })
}

fn clean_months(raw: &Value) -> Result<Vec<Value>, PyErr> {
    let list = raw.as_array().ok_or(PyErr::Value)?;
    let mut out = vec![];
    for (i, m) in list.iter().take(60).enumerate() {
        let m = m.as_object().ok_or(PyErr::Value)?;
        let name = take_chars(&strip(&py_str_or(m.get("name"), "")?), 40);
        let mut e = Map::new();
        e.insert("name".into(), json!(if name.is_empty() { format!("Month {}", i + 1) } else { name }));
        e.insert("days".into(), json!(py_int_or(m.get("days"), 1)?.clamp(1, 1000)));
        let season = take_chars(&strip(&py_str_or(m.get("season"), "")?), 40);
        if !season.is_empty() {
            e.insert("season".into(), json!(season));
        }
        let color = clean_color(m.get("color"))?;
        if !color.is_empty() {
            e.insert("color".into(), json!(color));
        }
        out.push(Value::Object(e));
    }
    Ok(out)
}

fn clean_moons(raw: &Value) -> Result<Vec<Value>, PyErr> {
    let list = raw.as_array().ok_or(PyErr::Value)?;
    let mut out = vec![];
    for m in list.iter().take(8) {
        let m = m.as_object().ok_or(PyErr::Type)?; // m.get on a non-dict: AttributeError (the form path skips the moons)
        let name = take_chars(&strip(&py_str_or(m.get("name"), "Moon")?), 64);
        out.push(json!({
            "name": if name.is_empty() { "Moon".to_string() } else { name },
            "cycle_days": py_int_or(m.get("cycle_days"), 29)?.max(1),
            "offset": py_int_or(m.get("offset"), 0)?,
            "color": take_chars(&py_str_or(m.get("color"), "#cccccc")?, 16),
            "dark_color": crate::calendar::clean_color(m.get("dark_color").and_then(|v| v.as_str()).unwrap_or("")),
        }));
    }
    Ok(out)
}

/// `month_index(value, months)` against the month names
fn month_index(v: Option<&Value>, names: &[String]) -> Result<Option<usize>, PyErr> {
    let n = names.len() as i64;
    match v {
        Some(Value::Bool(_)) => Ok(None),
        Some(Value::Number(x)) if x.is_i64() => {
            let i = x.as_i64().unwrap_or(-1);
            Ok((0..n).contains(&i).then_some(i as usize))
        }
        Some(Value::Number(x)) if x.as_f64() == Some(0.0) => Ok(None),
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let text = strip(s);
            if text.is_empty() {
                return Ok(None);
            }
            if !text.is_ascii() {
                return Err(PyErr::Unsure);
            }
            if text.bytes().all(|b| b.is_ascii_digit()) {
                let i = py_int_text(&text)?;
                return Ok((0..n).contains(&i).then_some(i as usize));
            }
            for (i, name) in names.iter().enumerate() {
                if !name.is_ascii() {
                    return Err(PyErr::Unsure);
                }
                if strip(name).eq_ignore_ascii_case(&text) {
                    return Ok(Some(i));
                }
            }
            Ok(None)
        }
        _ => Err(PyErr::Unsure),
    }
}

fn clean_holidays(raw: &Value, months: &[(String, i64)]) -> Result<Vec<Value>, PyErr> {
    let list = raw.as_array().ok_or(PyErr::Value)?;
    let names: Vec<String> = months.iter().map(|m| m.0.clone()).collect();
    let mut out: Vec<(usize, i64, Value)> = vec![];
    for h in list.iter().take(100) {
        let Some(h) = h.as_object() else { continue };
        let name = take_chars(&strip(&py_str_or(h.get("name"), "")?), 60);
        let idx = month_index(h.get("month"), &names)?;
        let (false, Some(idx)) = (name.is_empty(), idx) else { continue };
        let day = py_int_or(h.get("day"), 1)?.min(months[idx].1).max(1);
        let mut e = Map::new();
        e.insert("name".into(), json!(name));
        e.insert("month".into(), json!(idx));
        e.insert("day".into(), json!(day));
        let notes = take_chars(&strip(&py_str_or(h.get("notes"), "")?), 200);
        if !notes.is_empty() {
            e.insert("notes".into(), json!(notes));
        }
        let color = clean_color(h.get("color"))?;
        if !color.is_empty() {
            e.insert("color".into(), json!(color));
        }
        out.push((idx, day, Value::Object(e)));
    }
    out.sort_by_key(|(m, d, _)| (*m, *d));
    Ok(out.into_iter().map(|(_, _, v)| v).collect())
}

/// `clean_weekday_names(raw, days_per_week)`
fn clean_weekday_names(raw: &Value, dpw: i64) -> Result<Vec<String>, PyErr> {
    let parts: Vec<String> = match raw {
        Value::String(s) => s.split([',', ';', '\n']).map(str::to_string).collect(),
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).ok_or(PyErr::Unsure)).collect::<Result<_, _>>()?,
        _ => return Err(PyErr::Value),
    };
    let mut names: Vec<String> = parts.iter().map(|p| take_chars(&strip(p), 24)).collect();
    if names.iter().all(|n| n.is_empty()) {
        return Ok(vec![]);
    }
    names.truncate(dpw as usize);
    while (names.len() as i64) < dpw {
        names.push(String::new());
    }
    Ok(names.into_iter().enumerate().map(|(i, n)| if n.is_empty() { format!("Day {}", i + 1) } else { n }).collect())
}

/// `clean_calendar_config(raw)` for a model's draft: every part cleaned, an unusable part dropped (None: Python's AttributeError, a 500 -
/// a moon that is not an object). Values the cleaners read with str() are turned into Python's str() of them first.
pub(crate) fn clean_calendar_config(raw: &Map<String, Value>) -> Option<Value> {
    let py_s = |v: &Value| -> Value {
        match v {
            Value::String(_) => v.clone(),
            other if !py_truthy(Some(other)) => other.clone(),
            other => json!(crate::ai::py_repr(other)),
        }
    };
    let text_keys = |list: Option<&Value>, keys: &[&str]| -> Option<Value> {
        let Some(Value::Array(a)) = list else { return list.cloned() };
        Some(Value::Array(a.iter().map(|m| match m {
            Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), if keys.contains(&k.as_str()) { py_s(v) } else { v.clone() })).collect()),
            other => other.clone(),
        }).collect()))
    };
    if let Some(Value::Array(moons)) = raw.get("moons") {
        if moons.iter().take(8).any(|m| !m.is_object()) {
            return None;
        }
    }
    let dpw = clean_days_per_week(raw.get("days_per_week")).unwrap_or(7);
    let months_raw = text_keys(raw.get("months"), &["name", "season", "color"]).unwrap_or(Value::Null);
    let months = match clean_months(&months_raw) { Ok(m) if !m.is_empty() => m, _ => DEFAULT_MONTH_NAMES_AI.iter().map(|n| json!({"name": n, "days": 30})).collect() };
    let or_list = |v: Option<&Value>| match v { Some(x) if py_truthy(Some(x)) => x.clone(), _ => json!([]) };
    let weekdays = match or_list(raw.get("weekday_names")) {
        Value::Array(a) => Value::Array(a.iter().map(|x| match x { Value::String(_) => x.clone(), other => json!(crate::ai::py_repr(other)) }).collect()),
        other => other,
    };
    let weekday_names = clean_weekday_names(&weekdays, dpw).unwrap_or_default();
    let moons = clean_moons(&text_keys(Some(&or_list(raw.get("moons"))), &["name", "color"]).unwrap_or(json!([]))).unwrap_or_default();
    let month_pairs: Vec<(String, i64)> = months.iter().map(|m| (m["name"].as_str().unwrap_or("").to_string(), m["days"].as_i64().unwrap_or(1))).collect();
    let holidays_raw = text_keys(Some(&or_list(raw.get("holidays"))), &["name", "notes", "color"]).unwrap_or(json!([]));
    let holidays_raw = match holidays_raw {
        Value::Array(a) => Value::Array(a.into_iter().map(|h| match h {
            Value::Object(mut o) => {
                if let Some(m) = o.get("month").cloned() {
                    if !matches!(m, Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null) {
                        o.insert("month".into(), py_s(&m));
                    }
                }
                Value::Object(o)
            }
            other => other,
        }).collect()),
        other => other,
    };
    let holidays = clean_holidays(&holidays_raw, &month_pairs).unwrap_or_default();
    let text = |k: &str| match raw.get(k) { Some(v) if py_truthy(Some(v)) => match v { Value::String(s) => s.clone(), other => crate::ai::py_repr(other) }, _ => String::new() };
    let era = take_chars(&strip(&text("era_name")), 64);
    let year_format = take_chars(&strip(&text("year_format")), 40);
    Some(json!({
        "era_name": if era.is_empty() { "Year".to_string() } else { era },
        "year_format": if year_format.contains("{year}") { year_format } else { "Year {year}".to_string() },
        "days_per_week": dpw,
        "weekday_names": weekday_names,
        "months": months,
        "moons": moons,
        "holidays": holidays,
    }))
}

const DEFAULT_MONTH_NAMES_AI: [&str; 12] =
    ["Frostwake", "Thawmoon", "Greentide", "Sunhigh", "Longlight", "Harvestfall", "Amberfall", "Duskmere", "Stormtide", "Coldreach", "Deepwinter", "Yearsend"];

/// `clean_days_per_week(value)`
fn clean_days_per_week(v: Option<&Value>) -> Result<i64, PyErr> {
    match v.map(py_int_value) {
        None | Some(Err(PyErr::Value)) | Some(Err(PyErr::Type)) => Ok(7),
        Some(Err(e)) => Err(e),
        Some(Ok(n)) => Ok(n.clamp(1, 60)),
    }
}

/// The months of a config as `_months_of` gives them: (name, days); None for months this port cannot read
fn config_months(config: &Map<String, Value>) -> Option<Vec<(String, i64)>> {
    match config.get("months") {
        Some(Value::Array(a)) if !a.is_empty() => a
            .iter()
            .map(|m| Some((m.get("name")?.as_str()?.to_string(), m.get("days")?.as_i64()?)))
            .collect(),
        Some(v) if py_truthy(Some(v)) => None,
        _ => Some(
            ["Frostwake", "Thawmoon", "Greentide", "Sunhigh", "Longlight", "Harvestfall", "Amberfall", "Duskmere", "Stormtide", "Coldreach", "Deepwinter",
             "Yearsend"]
                .iter()
                .map(|n| (n.to_string(), 30))
                .collect(),
        ),
    }
}

/// `json.loads(str(form.get(k, "[]") or "[]"))` - None when serde refuses text json.loads might take (Python's)
fn form_json(f: &Form, k: &str) -> Option<Value> {
    let raw = f.get(k).filter(|v| !v.is_empty()).unwrap_or("[]");
    serde_json::from_str(raw).ok()
}

fn calendar_config_save(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let (config, _, _) = crate::calendar::for_write(&c.db, wid)?;
    let mut config = config.as_object()?.clone();
    let era = take_chars(&strip(f.get("era_name").unwrap_or("")), 64);
    config.insert("era_name".into(), json!(if era.is_empty() { "Year".to_string() } else { era }));
    let cur = match f.get("current_day") {
        None => 1,
        Some(v) => match py_int_text(v) {
            Ok(n) => n,
            Err(PyErr::Value) => 1,
            Err(_) => return None,
        },
    };
    config.insert("current_day".into(), json!(cur.max(1)));
    let dpw = clean_days_per_week(f.get("days_per_week").map(|v| json!(v)).as_ref()).ok()?;
    config.insert("days_per_week".into(), json!(dpw));
    // each part on its own: one that fails is skipped (`except Exception: pass`), the stored part kept
    match clean_months(&form_json(&f, "months_json")?) {
        Ok(m) if !m.is_empty() => {
            config.insert("months".into(), Value::Array(m));
        }
        Ok(_) | Err(PyErr::Value) | Err(PyErr::Type) => {}
        Err(PyErr::Unsure) => return None,
    }
    match clean_moons(&form_json(&f, "moons_json")?) {
        Ok(m) => {
            config.insert("moons".into(), Value::Array(m));
        }
        Err(PyErr::Unsure) => return None,
        Err(_) => {}
    }
    let months = config_months(&config)?;
    if f.has("holidays_json") {
        match clean_holidays(&form_json(&f, "holidays_json")?, &months) {
            Ok(h) => {
                config.insert("holidays".into(), Value::Array(h));
            }
            Err(PyErr::Unsure) => return None,
            Err(_) => {}
        }
    }
    if f.has("year_format") {
        let yf = take_chars(&strip(f.get("year_format").unwrap_or("")), 40);
        config.insert("year_format".into(), json!(if yf.contains("{year}") { yf } else { "Year {year}".to_string() }));
    }
    let names = if f.has("weekday_names") {
        json!(f.get("weekday_names").unwrap_or(""))
    } else {
        config.get("weekday_names").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!([]))
    };
    let wn = match clean_weekday_names(&names, dpw) {
        Ok(n) => n,
        Err(PyErr::Value) => {
            // weekday_names_of(config): the stored names fitted to the stored days_per_week, [] when they do not clean
            let stored = config.get("weekday_names").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!([]));
            match clean_weekday_names(&stored, clean_days_per_week(config.get("days_per_week")).ok()?) {
                Ok(n) => n,
                Err(PyErr::Value) => vec![],
                Err(_) => return None,
            }
        }
        Err(_) => return None,
    };
    config.insert("weekday_names".into(), json!(wn));
    let stored_h = config.get("holidays").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!([]));
    let h = match clean_holidays(&stored_h, &months) {
        Ok(h) => h,
        Err(PyErr::Value) => vec![],
        Err(_) => return None, // a TypeError here is Python's 500
    };
    config.insert("holidays".into(), Value::Array(h));
    let days: Vec<i64> = config_months(&config)?.iter().map(|m| m.1).collect();
    let cur = config.get("current_day")?.as_i64()?;
    config.insert("current_day".into(), json!(crate::calendar::clamp_day(&days, cur)));
    save_calendar(&c.db, wid, &Value::Object(config))?;
    redirect("/calendar?saved=1")
}

/// `<DB_PATH dir>/uploads`, where every stored upload lives (Python's UPLOADS_DIR)
fn uploads_root(c: &Ctx) -> Option<std::path::PathBuf> {
    Some(std::path::Path::new(&c.cfg.db_path).parent()?.join("uploads"))
}

/// Delete (after the commit) the file behind an `/uploads/...` url when it resolves inside the uploads folder and is a file
/// (`_delete_icon_file` & co.)
fn remove_upload(c: &mut Ctx, url: &str) {
    let (Some(rel), Some(root)) = (url.strip_prefix("/uploads/"), uploads_root(c).and_then(|r| r.canonicalize().ok())) else { return };
    if let Ok(path) = root.join(rel).canonicalize() {
        if path.starts_with(&root) && path.is_file() {
            c.removals.push(path);
        }
    }
}

fn calendar_icon_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let icon = row(&c.db, "SELECT * FROM calendar_day_icons WHERE id = ?1", ids[0])?;
    if icon.get("world_id")?.as_i64() != Some(wid) {
        return None;
    }
    c.db.execute("DELETE FROM calendar_day_icons WHERE id = ?1", [ids[0]]).ok()?;
    if let Some(url) = icon.get("image_url").and_then(|v| v.as_str()) {
        remove_upload(c, url);
    }
    json_response(&json!({"ok": true}))
}

/// `_ai._normalized_fact_key`: the fact's text lower-cased (any script), whitespace folded, trailing . ! ? dropped
fn fact_key(content: &str) -> Option<String> {
    let low = strip(content).to_lowercase();
    let collapsed: String = {
        let mut out = String::new();
        let mut ws = false;
        for ch in low.chars() {
            if ch.is_ascii_whitespace() || ch == '\x0b' || ('\x1c'..='\x1f').contains(&ch) {
                if !ws {
                    out.push(' ');
                }
                ws = true;
            } else {
                out.push(ch);
                ws = false;
            }
        }
        out
    };
    Some(collapsed.trim_end_matches(['.', '!', '?']).to_string())
}

/// `_normalize_tags_field` for a JSON value
fn json_tags(v: Option<&Value>) -> Option<Sql> {
    Some(match v {
        Some(Value::Array(a)) => {
            let parts: Vec<String> = a.iter().map(|x| x.as_str().map(strip)).collect::<Option<Vec<_>>>()?.into_iter().filter(|x| !x.is_empty()).collect();
            if parts.is_empty() { Sql::Null } else { s(&parts.join(", ")) }
        }
        Some(Value::String(x)) => {
            let x = strip(x);
            if x.is_empty() { Sql::Null } else { s(&x) }
        }
        _ => Sql::Null,
    })
}

/// `_create_facts_from_items`: the drafted facts written (a repeat of an existing fact is skipped); (created, skipped duplicates)
fn create_facts_from_items(c: &Ctx, wid: i64, session: &Sql, items: &[Value]) -> Option<(i64, i64)> {
    let mut seen: Vec<String> = vec![];
    let mut stmt = c.db.prepare_cached("SELECT content FROM facts WHERE world_id = ?1").ok()?;
    let existing: Vec<Option<String>> = stmt.query_map([wid], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    drop(stmt);
    for e in existing {
        seen.push(fact_key(&e?)?);
    }
    let (mut created, mut skipped) = (0, 0);
    for it in items {
        let Some(m) = it.as_object() else { continue };
        let content = match m.get("content") {
            None => String::new(),
            Some(Value::String(x)) => strip(x),
            _ => return None, // str() of other values: Python's
        };
        if content.is_empty() {
            continue;
        }
        let key = fact_key(&content)?;
        if seen.contains(&key) {
            skipped += 1;
            continue;
        }
        seen.push(key);
        let visible = m.get("visible_to_players").map_or(true, |v| py_truthy(Some(v)));
        orm::insert(
            &c.db,
            "facts",
            &[
                ("world_id", Sql::Integer(wid)),
                ("game_session_id", session.clone()),
                ("content", s(&content)),
                ("visible_to_players", Sql::Integer(visible as i64)),
                ("tags", json_tags(m.get("tags"))?),
                ("author_id", Sql::Integer(c.p.user_id)),
                ("updated_at", s(&orm::now_stamp())),
            ],
        )?;
        created += 1;
    }
    Some((created, skipped))
}

/// `POST /api/facts/from-job/<id>` (app/routers/facts.py): confirm (or dismiss) the facts a recording job drafted; the job's pending draft is cleared either way
fn facts_from_job(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let job = row(&c.db, "SELECT * FROM audio_jobs WHERE id = ?1", ids[0]);
    let Some(job) = job else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Not Found")) };
    let wid = c.world_id()?;
    if job.get("world_id")?.as_i64() != Some(wid) {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Not Found"));
    }
    if !c.can_edit_section("facts")? {
        return None;
    }
    let b = c.json()?;
    let Some(Value::Array(items)) = b.get("facts") else {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "\"facts\" must be a list (possibly empty, to dismiss)"));
    };
    let session = match job.get("game_session_id").and_then(|v| v.as_i64()) { Some(g) => Sql::Integer(g), None => Sql::Null };
    let (created, skipped) = create_facts_from_items(c, wid, &session, items)?;
    orm::update(&c.db, "audio_jobs", ids[0], &[("pending_facts_json", s("[]"))])?;
    json_response(&json!({"created": created, "skipped_duplicates": skipped}))
}

fn facts_bulk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("facts")? {
        return None;
    }
    let items = b.get("facts")?.as_array().filter(|a| !a.is_empty())?.clone();
    let session = match b.get("game_session_id") {
        Some(v) if py_truthy(Some(v)) => Sql::Integer(py_int_value(v).ok()?),
        _ => Sql::Null,
    };
    let (created, skipped) = create_facts_from_items(c, wid, &session, &items)?;
    // job_id: `str(job_id).isdigit()` - an int or digit text
    let job = match b.get("job_id") {
        Some(v) if py_truthy(Some(v)) => match v {
            Value::Number(n) => n.as_i64().filter(|i| *i >= 0),
            Value::String(x) if !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()) && x.len() < 16 => x.parse().ok(),
            Value::String(x) if !x.is_ascii() => return None,
            Value::Bool(_) | Value::String(_) => None,
            _ => return None,
        },
        _ => None,
    };
    if let Some(jid) = job {
        if let Some(j) = row(&c.db, "SELECT * FROM audio_jobs WHERE id = ?1", jid) {
            if j.get("purpose").and_then(|v| v.as_str()) == Some("facts_parse") && j.get("world_id").and_then(|v| v.as_i64()) == Some(wid) {
                orm::update(&c.db, "audio_jobs", jid, &[("draft_consumed", Sql::Integer(1))])?;
            }
        }
    }
    json_response(&json!({"created": created, "skipped_duplicates": skipped}))
}

fn tables_import(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if content_type(c.headers) != "multipart/form-data" {
        return None;
    }
    let (f, files) = parse_multipart(c.headers, c.body)?;
    let wid = c.world_id()?;
    if !c.can_edit_section("tables")? || f.has("file") {
        return None;
    }
    // form.get("file"): the last part named "file"
    let file = files.iter().rev().find(|p| p.name == "file")?;
    let text = std::str::from_utf8(&file.data).ok().filter(|t| !t.starts_with('\u{feff}'))?; // json.loads(bytes) also reads UTF-16/32 and BOMs: Python's
    let Value::Array(items) = serde_json::from_str::<Value>(text).ok()? else { return None };
    let owner = if content_editor(c) { Sql::Null } else { Sql::Integer(c.p.user_id) };
    // every slug from the tables stored before the import (Python adds them all, then commits): two alike in one file are Python's
    let mut rows = vec![];
    let mut slugs: Vec<String> = vec![];
    for it in &items {
        let m = it.as_object()?;
        let name = match m.get("name") {
            None => String::new(),
            Some(Value::String(x)) => strip(x),
            _ => return None,
        };
        let name = if name.is_empty() { "Imported Table".to_string() } else { name };
        let text_or = |k: &str, d: &str| -> Option<String> {
            match m.get(k) {
                None => Some(d.to_string()),
                Some(Value::String(x)) => Some(x.clone()),
                _ => None,
            }
        };
        let slug = table_slug(&c.db, &name)?;
        if slugs.contains(&slug) {
            return None;
        }
        slugs.push(slug.clone());
        let entries = nd_render::py_dumps(m.get("entries").unwrap_or(&json!([])));
        rows.push((name, slug, text_or("category", "general")?, text_or("description", "")?, entries));
    }
    for (name, slug, cat, desc, entries) in rows {
        orm::insert(
            &c.db,
            "random_tables",
            &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("slug", s(&slug)), ("category", s(&cat)), ("description", s(&desc)),
              ("is_builtin", Sql::Integer(0)), ("entries_json", s(&entries)), ("created_by_user_id", owner.clone())],
        )?;
    }
    redirect("/tables")
}

fn quests_apply(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let wid = c.world_id()?;
    if !c.p.is_gm {
        return None;
    }
    const STATUSES: [&str; 4] = ["active", "complete", "failed", "secret"];
    const CATEGORIES: [&str; 3] = ["main", "side", "personal"];
    // `(body.get(k) or [])[:12]`: falsy or missing is empty; a string iterates its CHARACTERS (all
    // skipped — nothing is a dict), a dict its keys (likewise); a number / bool is a TypeError (a
    // 500: Python's — decline)
    let list = |k: &str| -> Option<Vec<Value>> {
        match b.get(k) {
            Some(Value::Array(a)) => Some(a.clone()),
            Some(Value::String(_)) | Some(Value::Object(_)) => Some(vec![]),
            Some(Value::Number(_)) | Some(Value::Bool(_)) => None,
            _ => Some(vec![]),
        }
    };
    // str(v or ""): a falsy value is "", a truthy one str()'d (numbers their spelling, containers
    // their repr, True "True")
    let text = |m: &Map<String, Value>, k: &str| -> Option<String> {
        let v = match m.get(k) {
            Some(v) if py_truthy(Some(v)) => v.clone(),
            _ => return Some(String::new()),
        };
        match py_str_val(&v) {
            Some(t) => Some(t),
            None => match v {
                Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(&v)),
                _ => None,
            },
        }
    };
    let pick = |v: Option<&Value>, from: &[&str], d: &str| -> String {
        v.and_then(|x| x.as_str()).filter(|x| from.contains(x)).unwrap_or(d).to_string()
    };
    // updates first (the unit of work flushes UPDATEs before INSERTs), then the new quests
    let mut updated = 0;
    for u in list("quest_updates")?.iter().take(24) {
        let Some(u) = u.as_object() else { continue };
        // isinstance(quest_id, int): a bool is 1/0 (True == 1 in the dict lookup); anything else skipped
        let qid = match u.get("quest_id") {
            Some(Value::Bool(x)) => *x as i64,
            Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
            _ => continue,
        };
        let Some(q) = row(&c.db, "SELECT * FROM quests WHERE id = ?1", qid) else { continue };
        if q.get("world_id")?.as_i64() != Some(wid) {
            continue;
        }
        let mut set: Vec<(&str, Sql)> = vec![];
        if let Some(st) = u.get("status").and_then(|v| v.as_str()).filter(|x| STATUSES.contains(x)) {
            set.push(("status", s(st)));
        }
        let note = strip(&text(u, "note")?);
        if !note.is_empty() {
            set.push(("summary", s(&take_chars(&note, 512))));
        }
        orm::update(&c.db, "quests", qid, &set)?;
        updated += 1;
    }
    let mut parties: Vec<i64> = vec![];
    let mut stmt = c.db.prepare_cached("SELECT id FROM parties WHERE world_id = ?1").ok()?;
    for r in stmt.query_map([wid], |r| r.get(0)).ok()? {
        parties.push(r.ok()?);
    }
    drop(stmt);
    let mut created = 0;
    for n in list("new_quests")?.iter().take(12) {
        let Some(n) = n.as_object() else { continue };
        let title = strip(&text(n, "title")?);
        if title.is_empty() {
            continue;
        }
        // isinstance(party_id, bool) is excluded FIRST, then isinstance(int), then it must be a
        // party of this world — a bool lands on None either way
        let party = match n.get("assigned_party_id") {
            Some(Value::Number(n)) => n.as_i64().filter(|p| parties.contains(p)),
            _ => None,
        };
        orm::insert(
            &c.db,
            "quests",
            &[
                ("world_id", Sql::Integer(wid)),
                ("title", s(&take_chars(&title, 256))),
                ("assigned_party_id", party.map_or(Sql::Null, Sql::Integer)),
                ("status", s(&pick(n.get("status"), &STATUSES, "active"))),
                ("category", s(&pick(n.get("category"), &CATEGORIES, "side"))),
                ("summary", s(&take_chars(&strip(&text(n, "summary")?), 512))),
                ("body", s(&text(n, "body")?)),
                ("visible_to_players", Sql::Integer(n.get("visible_to_players").map_or(true, |v| py_truthy(Some(v))) as i64)),
                ("created_by_user_id", Sql::Integer(c.p.user_id)),
            ],
        )?;
        created += 1;
    }
    orm::touch(&c.db, wid)?;
    json_response(&json!({"created": created, "updated": updated}))
}

// ── media libraries: audio, video, pages (app/routers/audio.py, video.py, pages.py) ──

/// One media library's tables and rules
struct Lib {
    section: &'static str,
    base: &'static str,
    albums: &'static str,
    items: &'static str,
    /// the item's columns holding files it owns (deleted with it)
    files: &'static [&'static str],
    /// an entity can be attached (audio, video)
    entity: bool,
    /// the "now playing" broadcast follows its clips (audio)
    now_playing: bool,
    /// items can be character-sheet templates, and those in use cannot be deleted (pages)
    sheets: bool,
}

const AUDIO: Lib = Lib { section: "audio", base: "/audio", albums: "audio_albums", items: "audio_clips", files: &["file_url"], entity: true, now_playing: true, sheets: false };
const VIDEO: Lib =
    Lib { section: "video", base: "/video", albums: "video_albums", items: "video_clips", files: &["file_url", "poster_url"], entity: true, now_playing: false, sheets: false };
const PAGES: Lib = Lib { section: "pages", base: "/pages", albums: "page_albums", items: "page_docs", files: &["file_url"], entity: false, now_playing: false, sheets: true };

fn audio_album_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_new(c, &AUDIO, ids)
}
fn audio_album_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_rename(c, &AUDIO, ids)
}
fn audio_album_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_delete(c, &AUDIO, ids)
}
fn audio_item_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_edit(c, &AUDIO, ids)
}
fn audio_item_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_delete(c, &AUDIO, ids)
}
fn audio_bulk_organize(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    lib_bulk_organize(c, &AUDIO)
}
fn video_album_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_new(c, &VIDEO, ids)
}
fn video_album_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_rename(c, &VIDEO, ids)
}
fn video_album_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_delete(c, &VIDEO, ids)
}
fn video_item_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_edit(c, &VIDEO, ids)
}
fn video_item_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_delete(c, &VIDEO, ids)
}
fn video_bulk_organize(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    lib_bulk_organize(c, &VIDEO)
}
fn pages_album_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_new(c, &PAGES, ids)
}
fn pages_album_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_rename(c, &PAGES, ids)
}
fn pages_album_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_delete(c, &PAGES, ids)
}
fn pages_item_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_edit(c, &PAGES, ids)
}
fn pages_item_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_delete(c, &PAGES, ids)
}

/// `require_can_edit` + the library's `_require_edit_section`: the active world's id
fn lib_editor(c: &Ctx, lib: &Lib) -> Option<i64> {
    let wid = c.world_id()?;
    (content_editor(c) && c.can_edit_section(lib.section)?).then_some(wid)
}

/// `str(value).strip()` that is digits (`isdigit()`): Ok(Some(n)); Ok(None) when it is not; Err for text whose isdigit() is Python's
fn digit_field(v: &str) -> Result<Option<i64>, ()> {
    let v = strip(v);
    if !v.is_ascii() {
        return Err(());
    }
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    if v.len() > 15 {
        return Err(());
    }
    Ok(v.parse().ok())
}

/// `_album_or_404`: the album id, when it is one of the world's (a 404 is Python's)
fn lib_album(c: &Ctx, lib: &Lib, wid: i64, id: i64) -> Option<Map<String, Value>> {
    let a = row(&c.db, &format!("SELECT * FROM {} WHERE id = ?1", lib.albums), id)?;
    (a.get("world_id")?.as_i64() == Some(wid)).then_some(a)
}

fn lib_album_new(c: &mut Ctx, lib: &Lib, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 120);
    let name = if name.is_empty() { "Untitled Album".to_string() } else { name };
    let count: i64 = c.db.query_row(&format!("SELECT COUNT(*) FROM {} WHERE world_id = ?1", lib.albums), [wid], |r| r.get(0)).ok()?;
    if count >= 100 {
        return None;
    }
    let parent = match digit_field(f.get("parent_id").unwrap_or("")).ok()? {
        Some(pid) => Sql::Integer(lib_album(c, lib, wid, pid)?.get("id")?.as_i64()?),
        None => Sql::Null,
    };
    let id = orm::insert(&c.db, lib.albums, &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("parent_id", parent)])?;
    redirect(&format!("{}/albums/{id}", lib.base))
}

fn lib_album_rename(c: &mut Ctx, lib: &Lib, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    lib_album(c, lib, wid, ids[0])?;
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 120);
    if !name.is_empty() {
        orm::update(&c.db, lib.albums, ids[0], &[("name", s(&name))])?;
    }
    redirect(&format!("{}/albums/{}", lib.base, ids[0]))
}

/// The files an item owns (`_delete_clip_file` / `_delete_doc_file`)
fn lib_item_files(lib: &Lib, item: &Map<String, Value>) -> Vec<String> {
    lib.files.iter().filter_map(|k| item.get(*k).and_then(|v| v.as_str()).map(str::to_string)).collect()
}

/// `_sheets_referencing_count(db, doc_ids)`
fn sheets_using(c: &Ctx, doc_ids: &[i64]) -> Option<i64> {
    let mut n = 0;
    for id in doc_ids {
        n += c.db.query_row("SELECT COUNT(*) FROM character_sheets WHERE template_id = ?1", [id], |r| r.get::<_, i64>(0)).ok()?;
    }
    Some(n)
}

fn lib_album_delete(c: &mut Ctx, lib: &Lib, ids: &[i64]) -> Option<Response<Body>> {
    let wid = lib_editor(c, lib)?;
    let album = lib_album(c, lib, wid, ids[0])?;
    // the album and everything nested under it (media_albums.descendant_albums)
    let mut all = vec![ids[0]];
    let mut frontier = vec![ids[0]];
    while !frontier.is_empty() {
        let mut next = vec![];
        for pid in &frontier {
            let mut stmt = c.db.prepare_cached(&format!("SELECT id FROM {} WHERE parent_id = ?1", lib.albums)).ok()?;
            for r in stmt.query_map([pid], |r| r.get::<_, i64>(0)).ok()? {
                next.push(r.ok()?);
            }
        }
        all.extend(next.iter().copied());
        frontier = next;
    }
    let mut items = vec![];
    for aid in &all {
        let mut stmt = c.db.prepare_cached(&format!("SELECT * FROM {} WHERE album_id = ?1", lib.items)).ok()?;
        let rows: Vec<Map<String, Value>> = stmt.query_map([aid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        items.extend(rows);
    }
    let item_ids: Vec<i64> = items.iter().filter_map(|i| i.get("id").and_then(|v| v.as_i64())).collect();
    if lib.sheets && sheets_using(c, &item_ids)? > 0 {
        return None; // the 400: Python's
    }
    let mut files = vec![];
    for it in &items {
        files.extend(lib_item_files(lib, it));
        c.db.execute(&format!("DELETE FROM {} WHERE id = ?1", lib.items), [it.get("id")?.as_i64()?]).ok()?;
    }
    for aid in &all {
        c.db.execute(&format!("DELETE FROM {} WHERE id = ?1", lib.albums), [aid]).ok()?;
    }
    for f in files {
        remove_upload(c, &f);
    }
    match album.get("parent_id").and_then(|v| v.as_i64()) {
        Some(p) if p != 0 => redirect(&format!("{}/albums/{p}", lib.base)),
        _ => redirect(lib.base),
    }
}

/// `_clip_or_404` / `_doc_or_404`
fn lib_item(c: &Ctx, lib: &Lib, wid: i64, id: i64) -> Option<Map<String, Value>> {
    let it = row(&c.db, &format!("SELECT * FROM {} WHERE id = ?1", lib.items), id)?;
    (it.get("world_id")?.as_i64() == Some(wid)).then_some(it)
}

/// The world's now-playing broadcast is this item's file
fn now_playing_is(c: &Ctx, wid: i64, item: &Map<String, Value>) -> Option<bool> {
    let w = row(&c.db, "SELECT now_playing_url FROM worlds WHERE id = ?1", wid)?;
    Some(w.get("now_playing_url").filter(|v| !v.is_null()) == item.get("file_url"))
}

fn lib_item_edit(c: &mut Ctx, lib: &Lib, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    let item = lib_item(c, lib, wid, ids[0])?;
    let mut set: Vec<(&str, Sql)> = vec![];
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 256);
    if !name.is_empty() {
        set.push(("name", s(&name)));
    }
    set.push(("description", s(&take_chars(&strip(f.get("description").unwrap_or("")), 512))));
    let visible = flag_param(&f, "visible_to_players");
    set.push(("visible_to_players", Sql::Integer(visible)));
    if lib.sheets {
        set.push(("is_character_sheet_template", Sql::Integer(flag_param(&f, "is_character_sheet_template"))));
        set.push(("is_setting_intro", Sql::Integer(flag_param(&f, "is_setting_intro"))));
    }
    if lib.entity {
        let ent = match digit_field(f.get("entity_id").unwrap_or("")).ok()? {
            Some(eid) => {
                let w: Option<i64> = c.db.query_row("SELECT world_id FROM entities WHERE id = ?1", [eid], |r| r.get(0)).ok().flatten();
                if w == Some(wid) { Sql::Integer(eid) } else { Sql::Null }
            }
            None => Sql::Null,
        };
        set.push(("entity_id", ent));
    }
    if lib.now_playing && visible == 0 && now_playing_is(c, wid, &item)? {
        if !crate::config::python_free() {
            return None; // hiding the clip players are hearing stops the broadcast and clears Python's in-memory spotlight cache: Python's
        }
        clear_now_playing(c, wid)?;
    }
    let album = match digit_field(f.get("album_id").unwrap_or("")).ok()? {
        Some(aid) => Some(lib_album(c, lib, wid, aid)?.get("id")?.as_i64()?),
        None => None,
    };
    set.push(("album_id", album.map_or(Sql::Null, Sql::Integer)));
    orm::update(&c.db, lib.items, ids[0], &set)?;
    match album {
        Some(a) => redirect(&format!("{}/albums/{a}", lib.base)),
        None => redirect(lib.base),
    }
}

/// Organize several prevalidated clips in one request. Missing ids and ids from another world are ignored.
fn lib_bulk_organize(c: &mut Ctx, lib: &Lib) -> Option<Response<Body>> {
    let body = c.json()?;
    let Some(wid) = lib_editor(c, lib) else {
        return Some(crate::idpages::refusal(403));
    };
    let ids = json_ids(body.get("ids"))?;
    if ids.is_empty() {
        return Some(bad400("Select at least one clip."));
    }
    if ids.len() > 500 {
        return Some(bad400("Select at most 500 clips at once."));
    }
    let album = match body.get("album_id") {
        None => None,
        Some(Value::Null) => Some(Sql::Null),
        Some(Value::Number(n)) => {
            let id = n.as_i64()?;
            if lib_album(c, lib, wid, id).is_none() {
                return Some(bad400("That album does not belong to this world."));
            }
            Some(Sql::Integer(id))
        }
        _ => return Some(bad400("album_id must be a clip album id or null.")),
    };
    let visibility = match body.get("visible_to_players") {
        None => None,
        Some(Value::Bool(v)) => Some(if *v { 1 } else { 0 }),
        _ => return Some(bad400("visible_to_players must be true or false.")),
    };
    if album.is_none() && visibility.is_none() {
        return Some(bad400("Choose an album or visibility change."));
    }
    let mut hit = Vec::new();
    let mut stop_broadcast = false;
    for id in ids {
        if hit.contains(&id) {
            continue;
        }
        let Some(item) = lib_item(c, lib, wid, id) else {
            continue;
        };
        if lib.now_playing && visibility == Some(0) {
            let current = c.db.query_row(
                "SELECT now_playing_url FROM worlds WHERE id = ?1",
                [wid],
                |r| r.get::<_, Option<String>>(0),
            ).ok();
            if current.flatten() == item.get("file_url").and_then(|v| v.as_str()).map(str::to_string) {
                stop_broadcast = true;
            }
        }
        hit.push(id);
    }
    if stop_broadcast && !crate::config::python_free() {
        return None;
    }
    for id in &hit {
        let mut set = Vec::new();
        if let Some(ref value) = album {
            set.push(("album_id", value.clone()));
        }
        if let Some(value) = visibility {
            set.push(("visible_to_players", Sql::Integer(value)));
        }
        orm::update(&c.db, lib.items, *id, &set)?;
    }
    if stop_broadcast {
        clear_now_playing(c, wid)?;
    }
    json_response(&json!({"updated": hit.len()}))
}

/// `_clear_now_playing(world)`: the broadcast of a clip to the players stops (the version moves on so open pages notice)
fn clear_now_playing(c: &mut Ctx, wid: i64) -> Option<()> {
    let version: i64 = c.db.query_row("SELECT COALESCE(now_playing_version, 0) FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
    orm::update(&c.db, "worlds", wid, &[("now_playing_url", Sql::Null), ("now_playing_label", Sql::Null), ("now_playing_loop", Sql::Integer(0)), ("now_playing_version", Sql::Integer(version + 1))])?;
    Some(())
}

/// `POST /audio/<id>/play-for-players`: the clip starts playing on every player's screen (only a clip the players can see)
fn audio_play_for_players(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if !crate::config::python_free() {
        return None; // next to Python its in-memory spotlight cache must be cleared too
    }
    let f = c.form()?;
    let wid = lib_editor(c, &AUDIO)?;
    let clip = lib_item(c, &AUDIO, wid, ids[0]);
    let Some(clip) = clip else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Not Found")) };
    if !py_truthy(clip.get("visible_to_players")) {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Only a clip visible to players can be played for them"));
    }
    let version: i64 = c.db.query_row("SELECT COALESCE(now_playing_version, 0) FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
    let label = take_chars(clip.get("name").and_then(|v| v.as_str()).unwrap_or(""), 256);
    let looping = !opt(&f, "loop", "").is_empty();
    orm::update(&c.db, "worlds", wid, &[("now_playing_url", clip.get("file_url").and_then(|v| v.as_str()).map_or(Sql::Null, s)), ("now_playing_label", s(&label)),
        ("now_playing_loop", Sql::Integer(looping as i64)), ("now_playing_version", Sql::Integer(version + 1))])?;
    json_response(&json!({"ok": true}))
}

/// `POST /audio/now-playing/stop`
fn audio_now_playing_stop(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !crate::config::python_free() {
        return None;
    }
    let wid = lib_editor(c, &AUDIO)?;
    clear_now_playing(c, wid)?;
    json_response(&json!({"ok": true}))
}

/// `POST /video/settings`: the world's space-saving video conversion preferences (a GM)
fn video_settings_save(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    if !c.p.is_gm {
        return None;
    }
    let wid = lib_editor(c, &VIDEO)?;
    let positive = |k: &str| -> Option<Sql> {
        let t = strip(f.get(k).unwrap_or(""));
        if !t.is_empty() && !t.is_ascii() {
            return None; // isdigit() of other scripts: Python's
        }
        Some(match t.parse::<i64>() { Ok(n) if t.bytes().all(|b| b.is_ascii_digit()) && n > 0 => Sql::Integer(n), _ => Sql::Null })
    };
    let enabled = !opt(&f, "video_convert_enabled", "").is_empty();
    orm::update(&c.db, "worlds", wid, &[("video_convert_enabled", Sql::Integer(enabled as i64)), ("video_convert_max_height", positive("video_convert_max_height")?),
        ("video_convert_bitrate_kbps", positive("video_convert_bitrate_kbps")?)])?;
    redirect("/video")
}

/// `POST /api/backups/run` (app/routers/backups.py): a snapshot now, in ND_BACKUP_DIR (a GM)
fn backups_run(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let dir = std::env::var("ND_BACKUP_DIR").unwrap_or_default();
    if dir.trim().is_empty() {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Scheduled backups are not configured \u{2014} set ND_BACKUP_DIR"));
    }
    let keep: usize = std::env::var("ND_BACKUP_KEEP").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
    match crate::startup::backup_now(c.cfg, std::path::Path::new(dir.trim()), keep) {
        Some(path) => json_response(&json!({"name": path.file_name()?.to_string_lossy(), "size_bytes": std::fs::metadata(&path).ok()?.len()})),
        None => Some(crate::ai_more::detail(StatusCode::INTERNAL_SERVER_ERROR, "Snapshot failed: the database could not be copied")),
    }
}

fn lib_item_delete(c: &mut Ctx, lib: &Lib, ids: &[i64]) -> Option<Response<Body>> {
    let wid = lib_editor(c, lib)?;
    let item = lib_item(c, lib, wid, ids[0])?;
    if lib.sheets && sheets_using(c, &[ids[0]])? > 0 {
        return None;
    }
    if lib.now_playing && now_playing_is(c, wid, &item)? {
        if !crate::config::python_free() {
            return None; // the broadcast of this clip ends with it, and Python's in-memory spotlight cache is cleared: Python's
        }
        clear_now_playing(c, wid)?;
    }
    c.db.execute(&format!("DELETE FROM {} WHERE id = ?1", lib.items), [ids[0]]).ok()?;
    for f in lib_item_files(lib, &item) {
        remove_upload(c, &f);
    }
    match item.get("album_id").and_then(|v| v.as_i64()) {
        Some(a) if a != 0 => redirect(&format!("{}/albums/{a}", lib.base)),
        _ => redirect(lib.base),
    }
}

// ── image albums (app/routers/gallery.py) ────────────────────────────────────

/// The gallery's library: albums only (image albums hold urls, not files)
const IMAGES: Lib = Lib { section: "images", base: "/images", albums: "image_albums", items: "", files: &[], entity: false, now_playing: false, sheets: false };

/// The gallery's write check (`_require_edit_section`; no require_can_edit there)
fn images_editor(c: &Ctx) -> Option<i64> {
    let wid = c.world_id()?;
    c.can_edit_section("images")?.then_some(wid)
}

/// Every album nested under `root` (media_albums.descendant_albums)
fn album_descendants(c: &Ctx, table: &str, root: i64) -> Option<Vec<i64>> {
    let (mut all, mut frontier) = (vec![], vec![root]);
    while !frontier.is_empty() {
        let mut next = vec![];
        for pid in &frontier {
            let mut stmt = c.db.prepare_cached(&format!("SELECT id FROM {table} WHERE parent_id = ?1")).ok()?;
            for r in stmt.query_map([pid], |r| r.get::<_, i64>(0)).ok()? {
                next.push(r.ok()?);
            }
        }
        all.extend(next.iter().copied());
        frontier = next;
    }
    Some(all)
}

fn image_album_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = images_editor(c)?;
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 120);
    let name = if name.is_empty() { "Untitled Album".to_string() } else { name };
    let count: i64 = c.db.query_row("SELECT COUNT(*) FROM image_albums WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    if count >= 100 {
        return None;
    }
    let parent = match digit_field(f.get("parent_id").unwrap_or("")).ok()? {
        Some(pid) => Sql::Integer(lib_album(c, &IMAGES, wid, pid)?.get("id")?.as_i64()?),
        None => Sql::Null,
    };
    let id = orm::insert(&c.db, "image_albums", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("image_urls_json", s("[]")), ("parent_id", parent)])?;
    redirect(&format!("/images/albums/{id}"))
}

fn image_album_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = images_editor(c)?;
    lib_album(c, &IMAGES, wid, ids[0])?;
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 120);
    if !name.is_empty() {
        orm::update(&c.db, "image_albums", ids[0], &[("name", s(&name))])?;
    }
    redirect(&format!("/images/albums/{}", ids[0]))
}

fn image_album_move(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = images_editor(c)?;
    lib_album(c, &IMAGES, wid, ids[0])?;
    let raw = strip(f.get("parent_id").unwrap_or(""));
    let parent = if raw.is_empty() {
        Sql::Null
    } else {
        let pid = digit_field(&raw).ok()??; // not digits: the 400, Python's
        let np = lib_album(c, &IMAGES, wid, pid)?.get("id")?.as_i64()?;
        if np == ids[0] || album_descendants(c, "image_albums", ids[0])?.contains(&np) {
            return None;
        }
        Sql::Integer(np)
    };
    orm::update(&c.db, "image_albums", ids[0], &[("parent_id", parent)])?;
    redirect(&format!("/images/albums/{}", ids[0]))
}

fn image_album_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    lib_album(c, &IMAGES, wid, ids[0])?;
    for d in album_descendants(c, "image_albums", ids[0])? {
        c.db.execute("DELETE FROM image_albums WHERE id = ?1", [d]).ok()?;
    }
    c.db.execute("DELETE FROM image_albums WHERE id = ?1", [ids[0]]).ok()?;
    redirect("/images")
}

/// `_delete_one_image` (app/routers/gallery.py): one unused image of this world removed (its album links, its title, then the file once the request commits);
/// Ok(None) = done, Ok(Some((status, message))) = refused, Err = a case this port leaves to Python
fn delete_one_image(c: &mut Ctx, wid: i64, url: &str, discovered: &[Map<String, Value>]) -> Option<Option<(u16, String)>> {
    let entry = discovered.iter().find(|e| e.get("url").and_then(|v| v.as_str()) == Some(url));
    if let Some(en) = entry {
        let uses = en.get("uses").and_then(|u| u.as_array()).cloned().unwrap_or_default();
        if !uses.is_empty() {
            let mut places = uses.iter().take(3).map(|u| u.get("label").and_then(|l| l.as_str()).unwrap_or("").to_string()).collect::<Vec<_>>().join(", ");
            if uses.len() > 3 {
                places.push_str(&format!(", and {} more", uses.len() - 3));
            }
            return Some(Some((400, format!("Still used in {} place(s) ({places}) \u{2014} remove it there first.", uses.len()))));
        }
    }
    let albums: Vec<Map<String, Value>> = {
        let mut st = c.db.prepare_cached("SELECT * FROM image_albums WHERE world_id = ?1").ok()?;
        let r = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        r
    };
    let mut found = false;
    for album in &albums {
        let urls = album_urls(album)?;
        if urls.iter().any(|u| u.as_str() == Some(url)) {
            found = true;
            let kept: Vec<Value> = urls.into_iter().filter(|u| u.as_str() != Some(url)).collect();
            orm::update(&c.db, "image_albums", album.get("id")?.as_i64()?, &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(kept))))])?;
        }
    }
    if !found && entry.is_none() {
        return Some(Some((404, "Image not found".into())));
    }
    c.db.execute("DELETE FROM media_titles WHERE world_id = ?1 AND url = ?2", rusqlite::params![wid, url]).ok()?;
    remove_upload(c, url);
    Some(None)
}

/// `POST /images/delete`: {"url"}: one unused image gone
fn image_delete(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let b = c.json()?;
    let url = match b.get("url") {
        Some(Value::String(u)) if !u.is_empty() => u.clone(),
        _ => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Missing url")),
    };
    let discovered = crate::gallery::discover(&c.db, wid)?;
    match delete_one_image(c, wid, &url, &discovered)? {
        Some((status, msg)) => Some(crate::ai_more::detail(StatusCode::from_u16(status).ok()?, msg)),
        None => json_response(&json!({"ok": true})),
    }
}

/// `POST /images/delete-many`: {"urls": [...]}: each follows the single-image rules; the ones that cannot go are reported, never blocking the rest
fn image_delete_many(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let b = c.json()?;
    let urls: Vec<String> = match b.get("urls") {
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= 500 && a.iter().all(|u| matches!(u, Value::String(t) if !t.is_empty())) => {
            a.iter().filter_map(|u| u.as_str().map(str::to_string)).collect()
        }
        _ => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Send up to 500 image urls")),
    };
    let discovered = crate::gallery::discover(&c.db, wid)?;
    let (mut deleted, mut skipped) = (0, vec![]);
    let mut seen: Vec<&String> = vec![];
    for url in &urls {
        if seen.contains(&url) {
            continue;
        }
        seen.push(url);
        match delete_one_image(c, wid, url, &discovered)? {
            Some((_, reason)) => skipped.push(json!({"url": url, "reason": reason})),
            None => deleted += 1,
        }
    }
    json_response(&json!({"deleted": deleted, "skipped": skipped}))
}

/// `_load_urls(album)` (stored text serde would read differently: Python's)
fn album_urls(album: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = album.get("image_urls_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    Some(match canonical_json(raw)? {
        Value::Array(a) => a,
        _ => vec![],
    })
}

fn image_album_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let wid = images_editor(c)?;
    let album = lib_album(c, &IMAGES, wid, ids[0])?;
    let urls = b.get("urls")?.as_array()?.clone();
    let mut current = album_urls(&album)?;
    for u in urls {
        if u.as_str().is_some_and(|x| !x.is_empty()) && !current.contains(&u) && current.len() < 500 {
            current.push(u);
        }
    }
    let n = current.len();
    orm::update(&c.db, "image_albums", ids[0], &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(current))))])?;
    json_response(&json!({"ok": true, "count": n}))
}

fn image_album_remove(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let wid = images_editor(c)?;
    let album = lib_album(c, &IMAGES, wid, ids[0])?;
    let gone: Vec<Value> = match b.get("urls") {
        Some(Value::Array(a)) => a.clone(),
        _ => vec![b.get("url").cloned().unwrap_or(Value::Null)],
    };
    if gone.iter().any(|g| !(g.is_string() || g.is_null())) {
        return None; // set() of other values (unhashable, or == across types): Python's
    }
    let current: Vec<Value> = album_urls(&album)?.into_iter().filter(|u| !gone.contains(u)).collect();
    if current.iter().any(|u| !(u.is_string() || u.is_null())) {
        return None;
    }
    let n = current.len();
    orm::update(&c.db, "image_albums", ids[0], &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(current))))])?;
    json_response(&json!({"ok": true, "count": n}))
}

// ── session media (app/session_media.py, app/routers/session_media.py, session_audio.py) ──

/// `media_items(gs)`, when every kept item already has its uid (one that would get a fresh random uid, or a value read through
/// str(): Python's)
pub(crate) fn sm_items(gs: &Map<String, Value>) -> Option<Vec<Map<String, Value>>> {
    let raw = gs.get("recap_media_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let list = match serde_json::from_str::<Value>(raw).ok()? {
        Value::Array(a) => a,
        _ => vec![],
    };
    let (mut out, mut seen_img, mut seen_vid): (Vec<Map<String, Value>>, Vec<String>, Vec<i64>) = (vec![], vec![], vec![]);
    for it in list {
        let Value::Object(it) = it else { continue };
        let uid = || -> Option<String> {
            match it.get("uid") {
                Some(Value::String(u)) if !u.is_empty() => Some(take_chars(u, 32)),
                _ => None,
            }
        };
        match it.get("kind").and_then(|k| k.as_str()) {
            Some("image") => {
                let Some(url) = it.get("url").and_then(|u| u.as_str()).filter(|u| u.starts_with("/uploads/")) else { continue };
                if seen_img.iter().any(|s| s == url) {
                    continue;
                }
                seen_img.push(url.to_string());
                let caption = match it.get("caption") {
                    Some(Value::String(c)) => take_chars(c, 120),
                    Some(v) if py_truthy(Some(v)) => return None,
                    _ => String::new(),
                };
                let mut m = Map::new();
                m.insert("uid".into(), json!(uid()?));
                m.insert("kind".into(), json!("image"));
                m.insert("url".into(), json!(url));
                m.insert("caption".into(), json!(caption));
                m.insert("visible".into(), json!(py_truthy(it.get("visible"))));
                m.insert("own".into(), json!(py_truthy(it.get("own"))));
                out.push(m);
            }
            Some("video") => {
                let Some(cid) = it.get("clip_id").filter(|v| !v.is_boolean()).and_then(|v| v.as_i64()) else { continue };
                if seen_vid.contains(&cid) {
                    continue;
                }
                seen_vid.push(cid);
                let mut m = Map::new();
                m.insert("uid".into(), json!(uid()?));
                m.insert("kind".into(), json!("video"));
                m.insert("clip_id".into(), json!(cid));
                out.push(m);
            }
            _ => {}
        }
    }
    out.truncate(50);
    Some(out)
}

/// `recap_clip_ids(gs)`
pub(crate) fn sm_clip_ids(gs: &Map<String, Value>) -> Option<Vec<i64>> {
    let raw = gs.get("recap_audio_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let list = match serde_json::from_str::<Value>(raw).ok()? {
        Value::Array(a) => a,
        _ => vec![],
    };
    let mut out = vec![];
    for v in list {
        if let Some(i) = v.as_i64().filter(|_| !v.is_boolean() && !v.is_f64()) {
            if !out.contains(&i) {
                out.push(i);
            }
        }
    }
    Some(out)
}

/// `limit(db)`: Settings -> System's session media maximum (10 by default)
fn sm_limit(c: &Ctx) -> Option<i64> {
    sm_limit_db(&c.db)
}

pub(crate) fn sm_limit_db(db: &Connection) -> Option<i64> {
    let raw: Option<i64> = db.query_row("SELECT session_media_max FROM app_settings LIMIT 1", [], |r| r.get(0)).ok()?;
    Some(raw.filter(|n| *n >= 1).map_or(10, |n| n.min(50)))
}

fn sm_store_media(c: &Ctx, gs_id: i64, items: &[Map<String, Value>]) -> Option<()> {
    let list: Vec<Value> = items.iter().take(50).cloned().map(Value::Object).collect();
    orm::update(&c.db, "game_sessions", gs_id, &[("recap_media_json", s(&nd_render::py_dumps(&Value::Array(list))))])?;
    Some(())
}

fn sm_store_clips(c: &Ctx, gs_id: i64, ids: &[i64]) -> Option<()> {
    let ids: Vec<i64> = ids.iter().take(50).copied().collect();
    orm::update(&c.db, "game_sessions", gs_id, &[("recap_audio_json", s(&ints_json(&ids)))])?;
    Some(())
}

pub(crate) fn sm_audio_dict(c: &Map<String, Value>) -> Value {
    let txt = |k: &str| json!(c.get(k).and_then(|v| v.as_str()).unwrap_or(""));
    json!({"id": c.get("id"), "name": c.get("name"), "description": txt("description"), "file_url": c.get("file_url"),
           "visible_to_players": py_truthy(c.get("visible_to_players")), "transcript": txt("transcript")})
}

pub(crate) fn sm_video_dict(c: &Map<String, Value>, uid: &str) -> Value {
    let txt = |k: &str| json!(c.get(k).and_then(|v| v.as_str()).unwrap_or(""));
    json!({"id": c.get("id"), "uid": uid, "name": c.get("name"), "description": txt("description"), "file_url": c.get("file_url"),
           "poster_url": txt("poster_url"), "visible_to_players": py_truthy(c.get("visible_to_players"))})
}

/// `panel(db, gs)`: the GM's session media panel
fn sm_panel(c: &Ctx, gs_id: i64) -> Option<Response<Body>> {
    json_response(&sm_panel_value(c, gs_id)?)
}

fn sm_panel_value(c: &Ctx, gs_id: i64) -> Option<Value> {
    sm_panel_db(&c.db, gs_id)
}

/// `panel(db, gs)` from a connection
pub(crate) fn sm_panel_db(db: &Connection, gs_id: i64) -> Option<Value> {
    let gs = row(&db, "SELECT * FROM game_sessions WHERE id = ?1", gs_id)?;
    let wid = gs.get("world_id")?.as_i64()?;
    let (ids, items) = (sm_clip_ids(&gs)?, sm_items(&gs)?);
    let clip = |table: &str, id: i64| -> Option<Map<String, Value>> {
        row(&db, &format!("SELECT * FROM {table} WHERE id = ?1", table = table), id).filter(|r| r.get("world_id").and_then(|v| v.as_i64()) == Some(wid))
    };
    let clips: Vec<Value> = ids.iter().filter_map(|i| clip("audio_clips", *i)).map(|c| sm_audio_dict(&c)).collect();
    let videos: Vec<Value> = items
        .iter()
        .filter(|i| i.get("kind").and_then(|k| k.as_str()) == Some("video"))
        .filter_map(|i| Some(sm_video_dict(&clip("video_clips", i.get("clip_id")?.as_i64()?)?, i.get("uid")?.as_str()?)))
        .collect();
    let video_ids: Vec<i64> = items.iter().filter_map(|i| (i.get("kind").and_then(|k| k.as_str()) == Some("video")).then(|| i.get("clip_id")?.as_i64()).flatten()).collect();
    let lib = |table: &str| -> Option<Vec<Map<String, Value>>> {
        let mut st = db.prepare_cached(&format!("SELECT * FROM {table} WHERE world_id = ?1 ORDER BY created_at DESC LIMIT 200")).ok()?;
        let rows: Vec<Map<String, Value>> = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        Some(rows)
    };
    let library: Vec<Value> = lib("audio_clips")?
        .iter()
        .filter(|r| !r.get("id").and_then(|v| v.as_i64()).is_some_and(|i| ids.contains(&i)))
        .map(|r| json!({"id": r.get("id"), "name": r.get("name"), "visible_to_players": py_truthy(r.get("visible_to_players")), "file_url": r.get("file_url")}))
        .collect();
    let video_library: Vec<Value> = lib("video_clips")?
        .iter()
        .filter(|r| !r.get("id").and_then(|v| v.as_i64()).is_some_and(|i| video_ids.contains(&i)))
        .map(|r| {
            json!({"id": r.get("id"), "name": r.get("name"), "visible_to_players": py_truthy(r.get("visible_to_players")), "file_url": r.get("file_url"),
                   "poster_url": r.get("poster_url").and_then(|v| v.as_str()).unwrap_or("")})
        })
        .collect();
    let images: Vec<Value> = items
        .iter()
        .filter(|i| i.get("kind").and_then(|k| k.as_str()) == Some("image"))
        .map(|i| json!({"uid": i.get("uid"), "url": i.get("url"), "caption": i.get("caption"), "visible_to_players": i.get("visible"), "own": i.get("own")}))
        .collect();
    Some(json!({"clips": clips, "library": library, "videos": videos, "video_library": video_library, "images": images,
                "max": sm_limit_db(db)?, "used": ids.len() + items.len()}))
}

/// `_require_gm_edit`: the session of the active world, with sessions:edit
fn sm_session(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let wid = c.world_id()?;
    if !c.can_edit_section("sessions")? {
        return None;
    }
    let gs = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", id)?;
    (gs.get("world_id")?.as_i64() == Some(wid)).then_some(gs)
}

/// The JSON body as the media routes read it: bad JSON or a non-object is {} (`parse_json` ValueError -> {}); a body serde refuses
/// that json.loads might take is Python's
fn sm_body(c: &Ctx) -> Option<Map<String, Value>> {
    if !plain_numbers(c.body) {
        return None;
    }
    Some(match serde_json::from_slice::<Value>(c.body) {
        Ok(Value::Object(o)) => o,
        Ok(_) => Map::new(),
        Err(_) if c.body.is_empty() => Map::new(),
        Err(_) => return None,
    })
}

/// `_attach(db, gs, clip, visible)` for an audio clip of the world
fn sm_attach_audio(c: &Ctx, gs: &Map<String, Value>, clip: &Map<String, Value>, vis: Option<bool>) -> Option<()> {
    let gid = gs.get("id")?.as_i64()?;
    let mut ids = sm_clip_ids(gs)?;
    let cid = clip.get("id")?.as_i64()?;
    if !ids.contains(&cid) {
        if (ids.len() + sm_items(gs)?.len()) as i64 >= sm_limit(c)? {
            return None; // require_room's 400: Python's
        }
        ids.push(cid);
        sm_store_clips(c, gid, &ids)?;
    }
    if let Some(v) = vis {
        orm::update(&c.db, "audio_clips", cid, &[("visible_to_players", Sql::Integer(v as i64))])?;
    }
    Some(())
}

/// The world's clip by id
fn world_clip(c: &Ctx, table: &str, wid: i64, id: i64) -> Option<Map<String, Value>> {
    row(&c.db, &format!("SELECT * FROM {table} WHERE id = ?1"), id).filter(|r| r.get("world_id").and_then(|v| v.as_i64()) == Some(wid))
}

fn sm_audio_attach(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let b = sm_body(c)?;
    let cid = b.get("clip_id").filter(|v| !v.is_boolean()).and_then(|v| v.as_i64())?;
    let clip = world_clip(c, "audio_clips", gs.get("world_id")?.as_i64()?, cid)?;
    sm_attach_audio(c, &gs, &clip, b.get("visible_to_players").and_then(|v| v.as_bool()))?;
    sm_panel(c, ids[0])
}

fn sm_set_clip_visibility(c: &mut Ctx, ids: &[i64], table: &str) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let attached = if table == "audio_clips" {
        sm_clip_ids(&gs)?.contains(&ids[1])
    } else {
        sm_items(&gs)?.iter().any(|i| i.get("kind").and_then(|k| k.as_str()) == Some("video") && i.get("clip_id").and_then(|v| v.as_i64()) == Some(ids[1]))
    };
    if !attached {
        return None;
    }
    world_clip(c, table, gs.get("world_id")?.as_i64()?, ids[1])?;
    let vis = sm_body(c)?.get("visible_to_players").and_then(|v| v.as_bool())?;
    orm::update(&c.db, table, ids[1], &[("visible_to_players", Sql::Integer(vis as i64))])?;
    sm_panel(c, ids[0])
}

fn sm_audio_visibility(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    sm_set_clip_visibility(c, ids, "audio_clips")
}

fn sm_audio_item_visibility(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    sm_set_clip_visibility(c, ids, "audio_clips")
}

fn sm_video_item_visibility(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    sm_set_clip_visibility(c, ids, "video_clips")
}

fn sm_audio_remove(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let kept: Vec<i64> = sm_clip_ids(&gs)?.into_iter().filter(|i| *i != ids[1]).collect();
    sm_store_clips(c, ids[0], &kept)?;
    sm_panel(c, ids[0])
}

fn sm_video_item_remove(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let kept: Vec<Map<String, Value>> = sm_items(&gs)?
        .into_iter()
        .filter(|i| !(i.get("kind").and_then(|k| k.as_str()) == Some("video") && i.get("clip_id").and_then(|v| v.as_i64()) == Some(ids[1])))
        .collect();
    sm_store_media(c, ids[0], &kept)?;
    sm_panel(c, ids[0])
}

/// The rename body's name, whitespace collapsed (`" ".join(name.split())`)
fn sm_name(c: &Ctx) -> Option<String> {
    Some(nd_render::text::py_split_join(sm_body(c)?.get("name")?.as_str()?))
}

fn sm_rename_clip(c: &mut Ctx, ids: &[i64], table: &str) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let name = sm_name(c)?;
    if name.is_empty() {
        return None;
    }
    let attached = if table == "audio_clips" {
        sm_clip_ids(&gs)?.contains(&ids[1])
    } else {
        sm_items(&gs)?.iter().any(|i| i.get("kind").and_then(|k| k.as_str()) == Some("video") && i.get("clip_id").and_then(|v| v.as_i64()) == Some(ids[1]))
    };
    if !attached {
        return None;
    }
    world_clip(c, table, gs.get("world_id")?.as_i64()?, ids[1])?;
    orm::update(&c.db, table, ids[1], &[("name", s(&take_chars(&name, 200)))])?;
    sm_panel(c, ids[0])
}

fn sm_audio_item_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    sm_rename_clip(c, ids, "audio_clips")
}

fn sm_video_item_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    sm_rename_clip(c, ids, "video_clips")
}

/// "<session id>/<uid>" from the image routes
fn sm_image_target(c: &Ctx, key: &str) -> Option<(i64, Vec<Map<String, Value>>, usize)> {
    let (sid, uid) = key.split_once('/')?;
    let sid: i64 = sid.parse().ok()?;
    let gs = sm_session(c, sid)?;
    let items = sm_items(&gs)?;
    let at = items.iter().position(|i| i.get("kind").and_then(|k| k.as_str()) == Some("image") && i.get("uid").and_then(|u| u.as_str()) == Some(uid))?;
    Some((sid, items, at))
}

fn sm_image_visibility(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let vis = sm_body(c)?.get("visible_to_players").and_then(|v| v.as_bool())?;
    let (sid, mut items, at) = sm_image_target(c, key)?;
    items[at].insert("visible".into(), json!(vis));
    sm_store_media(c, sid, &items)?;
    sm_panel(c, sid)
}

fn sm_image_rename(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let name = sm_name(c)?;
    let (sid, mut items, at) = sm_image_target(c, key)?;
    items[at].insert("caption".into(), json!(take_chars(&name, 120)));
    sm_store_media(c, sid, &items)?;
    sm_panel(c, sid)
}

fn sm_image_remove(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (sid, mut items, at) = sm_image_target(c, key)?;
    if py_truthy(items[at].get("own")) {
        return None; // a picture uploaded for the session is deleted with its previews (imaging.derived_paths_for): Python's
    }
    items.remove(at);
    sm_store_media(c, sid, &items)?;
    sm_panel(c, sid)
}

fn sm_attach(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let wid = gs.get("world_id")?.as_i64()?;
    let b = sm_body(c)?;
    let vis = b.get("visible_to_players").and_then(|v| v.as_bool());
    match b.get("kind").and_then(|k| k.as_str()) {
        Some(kind @ ("audio" | "video")) => {
            let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
            let cid = match b.get("id") {
                None | Some(Value::Null) => {
                    let url = b.get("url")?.as_str()?;
                    let url = take_chars(&strip(url), 512);
                    c.db.query_row(&format!("SELECT id FROM {table} WHERE world_id = ?1 AND file_url = ?2 LIMIT 1"), rusqlite::params![wid, url], |r| r.get(0)).ok()?
                }
                Some(v) if !v.is_boolean() => v.as_i64()?,
                _ => return None,
            };
            let clip = world_clip(c, table, wid, cid)?;
            if kind == "audio" {
                sm_attach_audio(c, &gs, &clip, vis)?;
            } else {
                let mut items = sm_items(&gs)?;
                if !items.iter().any(|i| i.get("kind").and_then(|k| k.as_str()) == Some("video") && i.get("clip_id").and_then(|v| v.as_i64()) == Some(cid)) {
                    if (sm_clip_ids(&gs)?.len() + items.len()) as i64 >= sm_limit(c)? {
                        return None;
                    }
                    let mut m = Map::new();
                    m.insert("uid".into(), json!(format!("{:010x}", rand::random::<u64>() & 0xff_ffff_ffff)));
                    m.insert("kind".into(), json!("video"));
                    m.insert("clip_id".into(), json!(cid));
                    items.push(m);
                    sm_store_media(c, ids[0], &items)?;
                }
                if let Some(v) = vis {
                    orm::update(&c.db, "video_clips", cid, &[("visible_to_players", Sql::Integer(v as i64))])?;
                }
            }
        }
        Some("image") => {
            let url = b.get("url")?.as_str()?.to_string();
            let names = crate::gallery::all_world_image_urls(&c.db, wid)?;
            let name = names.iter().find(|e| e.get("url").and_then(|u| u.as_str()) == Some(url.as_str()))?.get("name")?.clone();
            let caption = match name {
                Value::String(n) => take_chars(&n, 120),
                _ => return None,
            };
            let mut items = sm_items(&gs)?;
            if !items.iter().any(|i| i.get("kind").and_then(|k| k.as_str()) == Some("image") && i.get("url").and_then(|u| u.as_str()) == Some(url.as_str())) {
                if (sm_clip_ids(&gs)?.len() + items.len()) as i64 >= sm_limit(c)? {
                    return None;
                }
                let mut m = Map::new();
                m.insert("uid".into(), json!(format!("{:010x}", rand::random::<u64>() & 0xff_ffff_ffff)));
                m.insert("kind".into(), json!("image"));
                m.insert("url".into(), json!(url));
                m.insert("caption".into(), json!(caption));
                m.insert("visible".into(), json!(vis.unwrap_or(false)));
                m.insert("own".into(), json!(false));
                items.push(m);
                sm_store_media(c, ids[0], &items)?;
            }
        }
        _ => return None,
    }
    sm_panel(c, ids[0])
}

// ── uploads: chunked parts, reassembly, direct uploads (app/uploads.py, audio.py, video.py, pages.py) ──

/// `effective_upload_bytes(settings.<col>, int(os.environ.get(env, default)))`
fn upload_cap(c: &Ctx, col: &str, env: &str, default: i64) -> Option<i64> {
    let saved: Option<i64> = c.db.query_row(&format!("SELECT {col} FROM app_settings LIMIT 1"), [], |r| r.get(0)).ok()?;
    match saved.filter(|v| *v > 0) {
        Some(mb) => Some(mb * 1024 * 1024),
        None => env_bytes(env, default),
    }
}

/// `int(os.environ.get(env, default))`
fn env_bytes(env: &str, default: i64) -> Option<i64> {
    match std::env::var(env) {
        Ok(v) => py_int_text(&v).ok(),
        Err(_) => Some(default),
    }
}

/// `Path(filename)`'s (stem, suffix) for a plain file name (one with a "/", or Python's own idea of other paths: None)
fn py_path_parts(filename: &str) -> Option<(String, String)> {
    if filename.contains('/') || filename.contains('\0') {
        return None;
    }
    match filename.rfind('.') {
        Some(i) if i > 0 && i < filename.len() - 1 => Some((filename[..i].to_string(), filename[i..].to_string())),
        _ => Some((filename.to_string(), String::new())),
    }
}

/// `Path(filename).suffix.lower()` (a non-ASCII suffix: Python's lower())
fn py_suffix_lower(filename: &str) -> Option<String> {
    let (_, ext) = py_path_parts(filename)?;
    ext.is_ascii().then(|| ext.to_ascii_lowercase())
}

/// `unique_upload_filename(original, ext)`: "<12 hex>-<slug><ext>", or "<32 hex><ext>" when the name has nothing to slugify
fn unique_upload_filename(original: &str, ext: &str) -> Option<String> {
    let (stem, _) = py_path_parts(original)?;
    if stem.chars().any(|ch| matches!(ch, '\u{212a}' | '\u{130}' | '\u{17f}' | '\u{1e9e}')) {
        return None; // lower() turns these into ASCII letters (Kelvin sign, dotted I, ...): Python's
    }
    let mut slug = String::new();
    let mut dash = false;
    for ch in stem.chars().flat_map(|c| c.to_lowercase()) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(60).collect();
    let hex = format!("{:032x}", rand::random::<u128>());
    Some(if slug.is_empty() { format!("{hex}{ext}") } else { format!("{}-{slug}{ext}", &hex[..12]) })
}

/// A required `int = Form(...)`: plain digits (pydantic's own reading of other text, and an empty value's 422: Python's)
fn form_int_required(f: &Form, k: &str) -> Option<i64> {
    py_int(f.get(k).filter(|v| !v.is_empty())?)
}

/// `sweep_stale_chunk_sessions(root)`: chunk folders untouched for a day go
fn sweep_chunks(root: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    let cutoff = SystemTime::now() - std::time::Duration::from_secs(24 * 60 * 60);
    for e in rd.flatten() {
        if let Ok(m) = e.metadata() {
            if m.is_dir() && m.modified().map_or(false, |t| t < cutoff) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

fn chunk_id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The one file part named `field` (more than one, or none: Python's)
fn one_file<'a>(c: &'a Ctx, field: &str) -> Option<&'a crate::uploads::FileRef> {
    let up = c.upload.as_ref()?;
    let mut it = up.files.iter().filter(|p| p.name == field);
    let first = it.next()?;
    (it.next().is_none() && !up.form.has(field)).then_some(first)
}

/// `save_upload_chunk`: one part of a large file, stashed under <uploads>/<folder>/_chunks/<upload_id>/<index>.part
fn save_chunk(c: &mut Ctx, lib: &Lib, folder: &str, cap: i64) -> Option<Response<Body>> {
    lib_editor(c, lib)?;
    save_chunk_in(c, folder, cap)
}

/// The chunk store itself, once the caller is judged allowed
fn save_chunk_in(c: &mut Ctx, folder: &str, cap: i64) -> Option<Response<Body>> {
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let index = form_int_required(&f, "chunk_index")?;
    if !chunk_id_ok(&id) || !(0..=2000).contains(&index) {
        return None;
    }
    if one_file(c, "file")?.len as i64 > cap {
        return None; // the 413: Python's
    }
    let root = uploads_root(c)?.join(folder).join("_chunks");
    let dir = root.join(&id);
    if index == 0 && !dir.exists() {
        sweep_chunks(&root);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{index:06}.part"));
    if !dest.exists() {
        c.created.push(dest.clone());
    }
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    json_response(&json!({"ok": true}))
}

fn audio_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    save_chunk(c, &AUDIO, "audio", cap)
}

fn video_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    save_chunk(c, &VIDEO, "video", cap)
}

fn pages_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = env_bytes("MAX_PAGE_UPLOAD_BYTES", 50 * 1024 * 1024)?;
    save_chunk(c, &PAGES, "pages", cap)
}

/// The parts of a chunked upload, all present, and their total size (`verify_upload_chunks_present`)
fn chunk_parts(c: &Ctx, folder: &str, id: &str, total: i64) -> Option<(std::path::PathBuf, Vec<std::path::PathBuf>, u64)> {
    if !chunk_id_ok(id) || !(1..=2001).contains(&total) {
        return None;
    }
    let dir = uploads_root(c)?.join(folder).join("_chunks").join(id);
    let parts: Vec<std::path::PathBuf> = (0..total).map(|i| dir.join(format!("{i:06}.part"))).collect();
    let mut size = 0;
    for p in &parts {
        let m = std::fs::metadata(p).ok().filter(|m| m.is_file())?; // a missing part: the 400, Python's
        size += m.len();
    }
    Some((dir, parts, size))
}

/// Concatenate the parts into `dest`
fn reassemble(parts: &[std::path::PathBuf], dest: &std::path::Path) -> Option<()> {
    let mut out = std::fs::File::create(dest).ok()?;
    for p in parts {
        let mut src = std::fs::File::open(p).ok()?;
        std::io::copy(&mut src, &mut out).ok()?;
    }
    Some(())
}

/// Shared by the library uploads: the album a form names ("" / not digits = none; another world's: Python's 404)
fn form_album(c: &Ctx, lib: &Lib, wid: i64, f: &Form) -> Option<Option<i64>> {
    match digit_field(f.get("album_id").unwrap_or("")).ok()? {
        Some(aid) => Some(Some(lib_album(c, lib, wid, aid)?.get("id")?.as_i64()?)),
        None => Some(None),
    }
}

/// Count of a world's items in a library table
fn world_count(c: &Ctx, table: &str, wid: i64) -> Option<i64> {
    c.db.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE world_id = ?1"), [wid], |r| r.get(0)).ok()
}

/// The name a new clip / page gets: the form's, else the file's stem, else `fallback`
fn item_name(f: &Form, filename: &str, fallback: &str) -> Option<String> {
    let n = take_chars(&strip(f.get("name").unwrap_or("")), 256);
    if !n.is_empty() {
        return Some(n);
    }
    let stem = take_chars(&py_path_parts(filename)?.0, 256);
    Some(if stem.is_empty() { fallback.to_string() } else { stem })
}

const AUDIO_EXTS: [&str; 9] = [".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];
const PAGE_EXTS: [&str; 2] = [".html", ".htm"];

/// Write a new library item from a finished file at `dest` (already in place under <uploads>/<folder>)
fn add_library_item(c: &mut Ctx, lib: &Lib, wid: i64, f: &Form, filename: &str, file_name: &str, album: Option<i64>, with_entity: bool) -> Option<()> {
    add_library_item_with(c, lib, wid, f, filename, file_name, album, with_entity, vec![])
}

/// `add_library_item` with more columns (a video's poster)
fn add_library_item_with(c: &mut Ctx, lib: &Lib, wid: i64, f: &Form, filename: &str, file_name: &str, album: Option<i64>, with_entity: bool, extra: Vec<(&str, Sql)>) -> Option<()> {
    let fallback = if lib.sheets { "Untitled page" } else { "Untitled clip" };
    let mut cols: Vec<(&str, Sql)> = vec![
        ("world_id", Sql::Integer(wid)),
        ("name", s(&item_name(f, filename, fallback)?)),
        ("description", s(&take_chars(&strip(f.get("description").unwrap_or("")), 512))),
        ("file_url", s(&format!("/uploads/{}/{file_name}", lib.section))),
        ("visible_to_players", Sql::Integer(flag_param(f, "visible_to_players"))),
        ("album_id", album.map_or(Sql::Null, Sql::Integer)),
    ];
    cols.extend(extra);
    if lib.sheets {
        cols.push(("is_character_sheet_template", Sql::Integer(flag_param(f, "is_character_sheet_template"))));
        cols.push(("is_setting_intro", Sql::Integer(flag_param(f, "is_setting_intro"))));
    }
    if with_entity {
        let ent = match digit_field(f.get("entity_id").unwrap_or("")).ok()? {
            Some(eid) => {
                let w: Option<i64> = c.db.query_row("SELECT world_id FROM entities WHERE id = ?1", [eid], |r| r.get(0)).ok().flatten();
                if w == Some(wid) { Sql::Integer(eid) } else { Sql::Null }
            }
            None => Sql::Null,
        };
        cols.push(("entity_id", ent));
    }
    orm::insert(&c.db, lib.items, &cols)?;
    Some(())
}

/// The audio / pages `complete` routes: reassemble a chunked upload into the library
fn library_complete(c: &mut Ctx, lib: &Lib, exts: &[&str], max_items: i64, cap: i64) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let ext = py_suffix_lower(&filename)?;
    if !exts.contains(&ext.as_str()) || world_count(c, lib.items, wid)? >= max_items {
        return None;
    }
    let (dir, parts, size) = chunk_parts(c, lib.section, &id, total)?;
    if size as i64 > cap {
        return None; // the 413 (and its clean-up): Python's
    }
    let album = form_album(c, lib, wid, &f)?;
    let target = uploads_root(c)?.join(lib.section);
    std::fs::create_dir_all(&target).ok()?;
    let name = unique_upload_filename(&filename, &ext)?;
    let dest = target.join(&name);
    c.created.push(dest.clone());
    reassemble(&parts, &dest)?;
    add_library_item(c, lib, wid, &f, &filename, &name, album, false)?;
    c.removals.push(dir);
    json_response(&json!({"ok": true}))
}

fn audio_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    library_complete(c, &AUDIO, &AUDIO_EXTS, 300, cap)
}

fn pages_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = env_bytes("MAX_PAGE_UPLOAD_BYTES", 50 * 1024 * 1024)?;
    library_complete(c, &PAGES, &PAGE_EXTS, 200, cap)
}

/// The audio / pages direct uploads (one request, the file in it)
fn library_upload(c: &mut Ctx, lib: &Lib, exts: &[&str], max_items: i64, cap: i64, with_entity: bool) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    if world_count(c, lib.items, wid)? >= max_items {
        return None;
    }
    let part = one_file(c, "file")?;
    if part.filename.is_empty() || part.len as i64 > cap {
        return None;
    }
    let filename = part.filename.clone();
    let ext = py_suffix_lower(&filename)?;
    if !exts.contains(&ext.as_str()) {
        return None;
    }
    let album = form_album(c, lib, wid, &f)?;
    let target = uploads_root(c)?.join(lib.section);
    std::fs::create_dir_all(&target).ok()?;
    let name = unique_upload_filename(&filename, &ext)?;
    let dest = target.join(&name);
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    add_library_item(c, lib, wid, &f, &filename, &name, album, with_entity)?;
    match album {
        Some(a) => redirect(&format!("{}/albums/{a}", lib.base)),
        None => redirect(lib.base),
    }
}

fn audio_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    library_upload(c, &AUDIO, &AUDIO_EXTS, 300, cap, true)
}

fn pages_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = env_bytes("MAX_PAGE_UPLOAD_BYTES", 50 * 1024 * 1024)?;
    library_upload(c, &PAGES, &PAGE_EXTS, 200, cap, false)
}

// ── video uploads: the conversion ladder and the poster, with the same ffmpeg commands Python runs (app/routers/video.py) ─────

const VIDEO_NATIVE_EXTS: [&str; 5] = [".mp4", ".m4v", ".webm", ".ogv", ".mov"];
const VIDEO_CONVERTIBLE_EXTS: [&str; 7] = [".mkv", ".avi", ".ts", ".wmv", ".flv", ".mpg", ".mpeg"];

fn video_ext_ok(ext: &str) -> bool {
    VIDEO_NATIVE_EXTS.contains(&ext) || VIDEO_CONVERTIBLE_EXTS.contains(&ext)
}

fn ffmpeg_ok(args: &[std::ffi::OsString], out: &std::path::Path) -> bool {
    let status = std::process::Command::new("ffmpeg").args(args)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    let good = matches!(status, Ok(st) if st.success()) && std::fs::metadata(out).map_or(false, |m| m.is_file() && m.len() > 0);
    if !good {
        let _ = std::fs::remove_file(out);
    }
    good
}

fn os(v: &[&str]) -> Vec<std::ffi::OsString> {
    v.iter().map(std::ffi::OsString::from).collect()
}

/// `_convert_video`: the opt-in AV1 / Opus copy "<stem>-av1.webm" (None on any failure: the original stays)
fn video_convert_av1(src: &std::path::Path, dir: &std::path::Path, max_height: Option<i64>, bitrate: Option<i64>) -> Option<std::path::PathBuf> {
    let out = dir.join(format!("{}-av1.webm", src.file_stem()?.to_string_lossy()));
    let kbps = bitrate.filter(|b| *b > 0).unwrap_or(2000);
    let mut a = os(&["-y", "-i"]);
    a.push(src.into());
    a.extend(os(&["-c:v", "libsvtav1", "-b:v", &format!("{kbps}k")]));
    if let Some(h) = max_height.filter(|h| *h > 0) {
        a.extend(os(&["-vf", &format!("scale=-2:min(ih\\,{h})")]));
    }
    a.extend(os(&["-c:a", "libopus", "-b:a", "128k"]));
    a.push(out.clone().into());
    ffmpeg_ok(&a, &out).then_some(out)
}

/// `_remux_or_transcode`: MKV / AVI / TS ... into a playable MP4 beside it (a lossless remux, else an H.264 / AAC transcode)
fn video_remux_or_transcode(src: &std::path::Path) -> Option<std::path::PathBuf> {
    let out = src.with_extension("mp4");
    let probe = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0"]).arg(src)
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
    let hevc = matches!(&probe, Ok(o) if o.status.success() && String::from_utf8_lossy(&o.stdout).trim().to_lowercase() == "hevc");
    let mut a = os(&["-y", "-i"]);
    a.push(src.into());
    a.extend(os(&["-map", "0:v:0", "-map", "0:a:0", "-c", "copy"]));
    if hevc {
        a.extend(os(&["-tag:v", "hvc1"]));
    }
    a.extend(os(&["-movflags", "+faststart"]));
    a.push(out.clone().into());
    if ffmpeg_ok(&a, &out) {
        return Some(out);
    }
    let mut t = os(&["-y", "-i"]);
    t.push(src.into());
    t.extend(os(&["-map", "0:v:0", "-map", "0:a:0", "-c:v", "libx264", "-crf", "19", "-preset", "medium", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
    t.push(out.clone().into());
    ffmpeg_ok(&t, &out).then_some(out)
}

/// `_generate_poster`: a frame from ~1 s in, at most 480 px wide, "<stem>.jpg" beside the video
fn video_poster(video: &std::path::Path, dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let poster = dir.join(format!("{}.jpg", video.file_stem()?.to_string_lossy()));
    let mut a = os(&["-y", "-ss", "1", "-i"]);
    a.push(video.into());
    a.extend(os(&["-frames:v", "1", "-vf", "scale=min(iw\\,480):-2", "-q:v", "4"]));
    a.push(poster.clone().into());
    ffmpeg_ok(&a, &poster).then_some(poster)
}

/// `_finish_stored_file` then `_generate_poster`: the final file and its poster url; every file made is tracked, the replaced original goes after the commit
fn video_finish(c: &mut Ctx, wid: i64, dest: &std::path::Path, dir: &std::path::Path) -> Option<(std::path::PathBuf, Option<String>)> {
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", wid)?;
    let mut final_path = dest.to_path_buf();
    if py_truthy(w.get("video_convert_enabled")) {
        if let Some(conv) = video_convert_av1(dest, dir, w.get("video_convert_max_height").and_then(|v| v.as_i64()), w.get("video_convert_bitrate_kbps").and_then(|v| v.as_i64())) {
            c.created.push(conv.clone());
            c.removals.push(dest.to_path_buf());
            final_path = conv;
        }
    }
    if VIDEO_CONVERTIBLE_EXTS.contains(&py_suffix_lower(&dest.file_name()?.to_string_lossy())?.as_str()) && final_path == dest {
        if let Some(mp4) = video_remux_or_transcode(dest) {
            c.created.push(mp4.clone());
            c.removals.push(dest.to_path_buf());
            final_path = mp4;
        }
    }
    let poster = video_poster(&final_path, dir);
    let poster_url = poster.map(|p| {
        c.created.push(p.clone());
        format!("/uploads/video/{}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
    });
    Some((final_path, poster_url))
}

/// `POST /video/upload` (app/routers/video.py `video_upload`): the file saved, converted when it must be, a poster made, the clip added
fn video_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    let f = c.form()?;
    let wid = lib_editor(c, &VIDEO)?;
    if world_count(c, VIDEO.items, wid)? >= 100 {
        return None;
    }
    let part = one_file(c, "file")?;
    if part.filename.is_empty() || part.len as i64 > cap {
        return None;
    }
    let filename = part.filename.clone();
    let ext = py_suffix_lower(&filename)?;
    if !video_ext_ok(&ext) {
        return None;
    }
    let album = form_album(c, &VIDEO, wid, &f)?;
    let target = uploads_root(c)?.join("video");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    let (final_path, poster_url) = video_finish(c, wid, &dest, &target)?;
    let final_name = final_path.file_name()?.to_string_lossy().to_string();
    add_library_item_with(c, &VIDEO, wid, &f, &filename, &final_name, album, true, vec![("poster_url", poster_url.map_or(Sql::Null, |u| s(&u)))])?;
    match album {
        Some(a) => redirect(&format!("{}/albums/{a}", VIDEO.base)),
        None => redirect(VIDEO.base),
    }
}

/// `POST /video/upload/complete`: the chunks reassembled, then the same finish as a direct upload
fn video_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    let f = c.form()?;
    let wid = lib_editor(c, &VIDEO)?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let ext = py_suffix_lower(&filename)?;
    if !video_ext_ok(&ext) || world_count(c, VIDEO.items, wid)? >= 100 {
        return None;
    }
    let (dir, parts, size) = chunk_parts(c, VIDEO.section, &id, total)?;
    if size as i64 > cap {
        return None;
    }
    let album = form_album(c, &VIDEO, wid, &f)?;
    let target = uploads_root(c)?.join("video");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    reassemble(&parts, &dest)?;
    let (final_path, poster_url) = video_finish(c, wid, &dest, &target)?;
    let final_name = final_path.file_name()?.to_string_lossy().to_string();
    add_library_item_with(c, &VIDEO, wid, &f, &filename, &final_name, album, false, vec![("poster_url", poster_url.map_or(Sql::Null, |u| s(&u)))])?;
    c.removals.push(dir);
    json_response(&json!({"ok": true}))
}

/// `POST /audio/<id>/attach` and `/video/<id>/attach`: the clip tied to an entity of its own world (empty or unknown: detached)
fn lib_attach(c: &mut Ctx, lib: &Lib, id: i64) -> Option<Response<Body>> {
    let f = c.form()?;
    let Some(clip) = row(&c.db, &format!("SELECT * FROM {} WHERE id = ?1", lib.items), id) else { return Some(crate::idpages::refusal(404)) };
    if !content_editor(c) {
        return None;
    }
    let wid = clip.get("world_id")?.as_i64()?;
    let raw = strip(f.get("entity_id").unwrap_or(""));
    let ent = if raw.is_empty() {
        None
    } else {
        match digit_field(&raw).ok()? {
            Some(eid) => c.db.query_row("SELECT id FROM entities WHERE id = ?1 AND world_id = ?2", [eid, wid], |r| r.get::<_, i64>(0)).ok(),
            None => None,
        }
    };
    orm::update(&c.db, lib.items, id, &[("entity_id", ent.map_or(Sql::Null, Sql::Integer))])?;
    match ent {
        Some(e) => redirect(&format!("/entity/{e}")),
        None => redirect(lib.base),
    }
}

fn video_attach(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_attach(c, &VIDEO, ids[0])
}

fn audio_attach(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_attach(c, &AUDIO, ids[0])
}

// ── gallery uploads: pictures converted and thumbnailed (crate::imaging) ─────

const IMAGE_EXTS: [&str; 6] = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".avif"];

/// `_effective_gallery_upload_bytes`: the saved limit, else max(MAX_UPLOAD_BYTES, MAX_GALLERY_UPLOAD_BYTES)
fn gallery_cap(c: &Ctx) -> Option<i64> {
    let saved: Option<i64> = c.db.query_row("SELECT max_gallery_upload_mb FROM app_settings LIMIT 1", [], |r| r.get(0)).ok()?;
    match saved.filter(|v| *v > 0) {
        Some(mb) => Some(mb * 1024 * 1024),
        None => Some(env_bytes("MAX_UPLOAD_BYTES", 20 * 1024 * 1024)?.max(env_bytes("MAX_GALLERY_UPLOAD_BYTES", 500 * 1024 * 1024)?)),
    }
}

/// `_finalize_album_image(dest)`: convert + thumbnail; the url. Files are tracked for clean-up; the original goes once all is well.
fn finalize_picture(c: &mut Ctx, dest: &std::path::Path, folder: &str) -> Option<String> {
    let st: (Option<String>, Option<String>) =
        c.db.query_row("SELECT static_format, preview_format FROM app_settings LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    let static_format = st.0.unwrap_or_else(|| "avif".into());
    let preview = st.1.filter(|p| matches!(p.as_str(), "avif" | "webp" | "original")).unwrap_or_else(|| "avif".into());
    let done = crate::imaging::finish_upload(dest, &static_format, &preview)?;
    c.created.extend(done.written.iter().cloned());
    if let Some(r) = done.remove {
        c.removals.push(r);
    }
    Some(format!("/uploads/{folder}/{}", done.path.file_name()?.to_string_lossy()))
}

fn gallery_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let album = lib_album(c, &IMAGES, wid, ids[0])?;
    let cap = gallery_cap(c)?;
    let part = one_file(c, "file")?;
    if part.filename.is_empty() || part.len as i64 > cap {
        return None;
    }
    let filename = part.filename.clone();
    let ext = py_suffix_lower(&filename)?;
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let target = uploads_root(c)?.join("gallery");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    let url = finalize_picture(c, &dest, "gallery")?;
    let mut current = album_urls(&album)?;
    if !current.iter().any(|u| u.as_str() == Some(url.as_str())) && current.len() < 500 {
        current.push(json!(url));
    }
    orm::update(&c.db, "image_albums", ids[0], &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(current))))])?;
    redirect(&format!("/images/albums/{}", ids[0]))
}

fn gallery_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    images_editor(c)?;
    let cap = gallery_cap(c)?.min(128 * 1024 * 1024);
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let index = form_int_required(&f, "chunk_index")?;
    if !chunk_id_ok(&id) || !(0..=2000).contains(&index) || one_file(c, "file")?.len as i64 > cap {
        return None;
    }
    let root = uploads_root(c)?.join("gallery").join("_chunks");
    let dir = root.join(&id);
    if index == 0 && !dir.exists() {
        sweep_chunks(&root);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{index:06}.part"));
    if !dest.exists() {
        c.created.push(dest.clone());
    }
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    json_response(&json!({"ok": true}))
}

fn gallery_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = images_editor(c)?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let album_id = form_int_required(&f, "album_id")?;
    let ext = py_suffix_lower(&filename)?;
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let album = lib_album(c, &IMAGES, wid, album_id)?;
    let (dir, parts, size) = chunk_parts(c, "gallery", &id, total)?;
    if size as i64 > gallery_cap(c)? || album_urls(&album)?.len() >= 500 {
        return None; // the 413 / "Album is full": Python's
    }
    let target = uploads_root(c)?.join("gallery");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    reassemble(&parts, &dest)?;
    let url = finalize_picture(c, &dest, "gallery")?;
    let mut current = album_urls(&album)?;
    current.push(json!(url));
    orm::update(&c.db, "image_albums", album_id, &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(current))))])?;
    c.removals.push(dir);
    json_response(&json!({"url": url}))
}

// ── picture inputs of ordinary forms (entity image, character portrait, calendar day icon) ──

/// A file part: in memory (a small request) or in the streamed body file (crate::uploads)
enum FilePick {
    Mem(crate::form::FilePart),
    Disk(usize),
}

impl FilePick {
    fn filename<'a>(&'a self, c: &'a Ctx) -> Option<&'a str> {
        match self {
            FilePick::Mem(p) => Some(&p.filename),
            FilePick::Disk(i) => Some(&c.upload.as_ref()?.files.get(*i)?.filename),
        }
    }
    fn len(&self, c: &Ctx) -> Option<u64> {
        match self {
            FilePick::Mem(p) => Some(p.data.len() as u64),
            FilePick::Disk(i) => Some(c.upload.as_ref()?.files.get(*i)?.len),
        }
    }
    fn write_to(&self, c: &Ctx, dest: &std::path::Path) -> Option<()> {
        match self {
            FilePick::Mem(p) => std::fs::write(dest, &p.data).ok(),
            FilePick::Disk(i) => {
                let up = c.upload.as_ref()?;
                up.copy_part(up.files.get(*i)?, dest)
            }
        }
    }
}

/// A form with one optional file input `field`: the fields, and the file when one was chosen (a part with no name and no bytes is
/// the browser's "no file"). Any other file part, or two of it: Python's.
fn form_and_file(c: &Ctx, field: &str) -> Option<(Form, Option<FilePick>)> {
    if let Some(up) = &c.upload {
        if up.form.has(field) || up.files.iter().any(|p| p.name != field) || up.files.len() > 1 {
            return None;
        }
        let pick = up.files.first().filter(|p| !(p.filename.is_empty() && p.len == 0)).map(|_| FilePick::Disk(0));
        return Some((up.form.clone(), pick));
    }
    if content_type(c.headers) == "multipart/form-data" {
        let (f, mut files) = parse_multipart(c.headers, c.body)?;
        if f.has(field) || files.iter().any(|p| p.name != field) || files.len() > 1 {
            return None;
        }
        let pick = files.pop().filter(|p| !(p.filename.is_empty() && p.len == 0)).map(FilePick::Mem);
        return Some((f, pick));
    }
    Some((c.form()?, None))
}

/// `effective_upload_bytes(settings.max_upload_mb, MAX_UPLOAD_BYTES)`
fn general_cap(c: &Ctx) -> Option<i64> {
    upload_cap(c, "max_upload_mb", "MAX_UPLOAD_BYTES", 20 * 1024 * 1024)
}

/// `save_upload(file, subdir)` / `_upload_portrait`: Some(None) for no usable file (no name, not a picture extension); the url of
/// the stored, converted (and, with `thumbnail`, thumbnailed) picture; None when the request is Python's (too big, a picture
/// crate::imaging leaves to Pillow)
fn save_picture(c: &mut Ctx, pick: &FilePick, subdir: &str, thumbnail: bool) -> Option<Option<String>> {
    let filename = pick.filename(c)?.to_string();
    if filename.is_empty() {
        return Some(None);
    }
    let ext = py_suffix_lower(&filename)?;
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return Some(None);
    }
    if pick.len(c)? as i64 > general_cap(c)? {
        return None;
    }
    let root = uploads_root(c)?;
    let dir = if subdir.is_empty() { root } else { root.join(subdir) };
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    pick.write_to(c, &dest)?;
    let st: (Option<String>, Option<String>) =
        c.db.query_row("SELECT static_format, preview_format FROM app_settings LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    let static_format = st.0.unwrap_or_else(|| "avif".into());
    let preview = st.1.filter(|p| matches!(p.as_str(), "avif" | "webp" | "original")).unwrap_or_else(|| "avif".into());
    let done = if thumbnail { crate::imaging::finish_upload(&dest, &static_format, &preview)? } else { crate::imaging::convert_upload(&dest, &static_format)? };
    c.created.extend(done.written.iter().cloned());
    if let Some(r) = done.remove {
        c.removals.push(r);
    }
    let name = done.path.file_name()?.to_string_lossy().to_string();
    Some(Some(if subdir.is_empty() { format!("/uploads/{name}") } else { format!("/uploads/{subdir}/{name}") }))
}

fn calendar_icon_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "file")?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let pick = pick?; // File(...) is required
    let (_, days, _) = crate::calendar::for_write(&c.db, wid)?;
    let day = crate::calendar::clamp_day(&days, ids[0]);
    let ext = py_suffix_lower(pick.filename(c)?)?;
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let n: i64 = c.db.query_row("SELECT COUNT(*) FROM calendar_day_icons WHERE world_id = ?1 AND day = ?2", [wid, day], |r| r.get(0)).ok()?;
    if n >= 24 {
        return None;
    }
    let url = save_picture(c, &pick, "calendar_icons", false)??;
    let label = take_chars(&strip(f.get("label").unwrap_or("")), 120);
    let id = orm::insert(&c.db, "calendar_day_icons", &[("world_id", Sql::Integer(wid)), ("day", Sql::Integer(day)), ("image_url", s(&url)), ("label", s(&label))])?;
    json_response(&json!({"id": id, "day": day, "image_url": url, "label": label}))
}

// ── entity folders, templates and image (app/main.py) ────────────────────────

/// `re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")[:max]` (None for the few letters lower() turns into ASCII: Python's)
fn py_slug(text: &str, max: usize) -> Option<String> {
    if text.chars().any(|ch| matches!(ch, '\u{212a}' | '\u{130}' | '\u{17f}' | '\u{1e9e}')) {
        return None;
    }
    let mut slug = String::new();
    let mut dash = false;
    for ch in text.chars().flat_map(|c| c.to_lowercase()) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    Some(slug.trim_matches('-').chars().take(max).collect())
}

fn folder_rename(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    let kind = required(&f, "kind")?;
    let old = strip(&required(&f, "old_path")?);
    let new = strip(f.get("new_path").unwrap_or(""));
    if old.is_empty() {
        return None;
    }
    // the same SQL filter as Python's (LIKE: its wildcards and ASCII case-folding included)
    let mut st = c.db.prepare_cached("SELECT id, folder FROM entities WHERE world_id = ?1 AND kind = ?2 AND (folder = ?3 OR folder LIKE ?4)").ok()?;
    let rows: Vec<(i64, Option<String>)> =
        st.query_map(rusqlite::params![wid, kind, old, format!("{old}/%")], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    drop(st);
    let n = old.chars().count();
    for (id, folder) in rows {
        let folder = folder.unwrap_or_default();
        let to = if new.is_empty() {
            Sql::Null
        } else if folder == old {
            s(&new)
        } else {
            s(&format!("{new}{}", folder.chars().skip(n).collect::<String>()))
        };
        orm::update(&c.db, "entities", id, &[("folder", to)])?;
    }
    let mut url = format!("/kind/{kind}");
    if !new.is_empty() {
        url += &format!("?folder={}", utf8_percent_encode(&new, QUOTE));
    }
    redirect(&url)
}

/// `effective_kinds(world)[0]` for a world row (None: the built-ins)
pub(crate) fn kinds_of(world: Option<&Map<String, Value>>) -> Option<Vec<String>> {
    nd_perm::sections::effective_kinds(world.and_then(|w| w.get("custom_kinds_json")).and_then(|v| v.as_str()))
}

/// `raw if json.loads(raw) else "[]"` for a fields_json form value (text serde refuses that json.loads may take: Python's)
fn fields_json(f: &Form) -> Option<String> {
    let raw = f.get("fields_json").filter(|v| !v.is_empty()).unwrap_or("[]");
    serde_json::from_str::<Value>(raw).ok()?;
    Some(raw.to_string())
}

fn entity_template_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let world = c.p.world.clone();
    let name = strip(f.get("name").unwrap_or(""));
    let name = if name.is_empty() { "Unnamed Template".to_string() } else { name };
    let desc = strip(f.get("description").unwrap_or(""));
    let kind = strip(f.get("kind").unwrap_or(""));
    let kind = (!kind.is_empty() && kinds_of(world.as_ref())?.contains(&kind)).then_some(kind);
    let raw = fields_json(&f)?;
    let base = py_slug(&name, 50)?;
    let base = if base.is_empty() { "template".to_string() } else { base };
    let (mut slug, mut n) = (base.clone(), 1);
    while c.db.query_row("SELECT COUNT(*) FROM entity_templates WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).ok()? > 0 {
        slug = format!("{base}-{n}");
        n += 1;
    }
    let id = orm::insert(
        &c.db,
        "entity_templates",
        &[
            ("world_id", world.as_ref().and_then(|w| w.get("id")?.as_i64()).map_or(Sql::Null, Sql::Integer)),
            ("name", s(&name)),
            ("slug", s(&slug)),
            ("kind", kind.map_or(Sql::Null, |k| s(&k))),
            ("description", s(&desc)),
            ("is_builtin", Sql::Integer(0)),
            ("fields_json", s(&raw)),
        ],
    )?;
    redirect(&format!("/entity-templates/{id}/edit"))
}

fn entity_template_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let tpl = row(&c.db, "SELECT * FROM entity_templates WHERE id = ?1", ids[0])?;
    let mut set: Vec<(&str, Sql)> = vec![];
    if !py_truthy(tpl.get("is_builtin")) {
        let old = tpl.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = strip(f.get("name").unwrap_or(&old));
        set.push(("name", s(if name.is_empty() { &old } else { &name })));
        set.push(("description", s(&strip(f.get("description").unwrap_or("")))));
        let kind = strip(f.get("kind").unwrap_or(""));
        let tpl_world = match tpl.get("world_id").and_then(|v| v.as_i64()).filter(|w| *w != 0) {
            Some(w) => row(&c.db, "SELECT * FROM worlds WHERE id = ?1", w),
            None => None,
        };
        let ok = !kind.is_empty() && kinds_of(tpl_world.as_ref())?.contains(&kind);
        set.push(("kind", if ok { s(&kind) } else { Sql::Null }));
    }
    set.push(("fields_json", s(&fields_json(&f)?)));
    orm::update(&c.db, "entity_templates", ids[0], &set)?;
    redirect(&format!("/entity-templates/{}/edit?saved=1", ids[0]))
}

fn entity_template_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let tpl = row(&c.db, "SELECT * FROM entity_templates WHERE id = ?1", ids[0])?;
    if py_truthy(tpl.get("is_builtin")) {
        return None;
    }
    orm::bulk_update(&c.db, "entities", &[("template_id", Sql::Null)], "template_id = ?", &[Sql::Integer(ids[0])])?;
    c.db.execute("DELETE FROM entity_templates WHERE id = ?1", [ids[0]]).ok()?;
    redirect("/entity-templates")
}

/// `_system_from_form(form, fields_raw)`: (system_json text, rules_md) cleaned against the submitted fields
fn sheet_system_from_form(f: &Form, fields_raw: &str) -> Option<(String, String)> {
    let loads = |t: &str| -> Option<Option<Value>> {
        if t.contains("NaN") || t.contains("Infinity") || !plain_numbers(t.as_bytes()) {
            return None;
        }
        Some(serde_json::from_str::<Value>(t).ok())
    };
    let fields = match loads(fields_raw)? { Some(Value::Array(a)) => a, _ => vec![] };
    let raw = match f.get("system_json").filter(|v| !v.is_empty()) {
        None => json!({}),
        Some(t) => loads(t)?.unwrap_or_else(|| json!({})),
    };
    let (spec, _) = crate::template_draft::clean_system_spec(&raw, &fields);
    let rules: String = strip(f.get("rules_md").unwrap_or("")).chars().take(20000).collect();
    Some((nd_render::py_dumps(&spec), rules))
}

/// The submitted `fields_json` as the sheet-template routes keep it: the text when it parses, "[]" when it does not (None: JSON the two
/// readers might take differently)
fn sheet_fields_raw(f: &Form) -> Option<String> {
    let raw = f.get("fields_json").filter(|v| !v.is_empty()).unwrap_or("[]");
    if raw.contains("NaN") || raw.contains("Infinity") || !plain_numbers(raw.as_bytes()) {
        return None;
    }
    Some(if serde_json::from_str::<Value>(raw).is_ok() { raw.to_string() } else { "[]".to_string() })
}

/// `POST /characters/templates/new` (app/routers/characters.py `template_create`)
fn sheet_template_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let name = strip(f.get("name").unwrap_or(""));
    let name = if name.is_empty() { "Unnamed Template".to_string() } else { name };
    let desc = strip(f.get("description").unwrap_or(""));
    let mode = if f.get("sheet_mode").unwrap_or("nd") == "custom" { "custom" } else { "nd" };
    let raw = sheet_fields_raw(&f)?;
    let base: String = crate::textfold::ascii_fold(&name).split_whitespace().collect::<Vec<_>>().join("-").chars().take(50).collect();
    let base = if base.is_empty() { "template".to_string() } else { base };
    let (mut slug, mut n) = (base.clone(), 1);
    while c.db.query_row("SELECT COUNT(*) FROM sheet_templates WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).ok()? > 0 {
        slug = format!("{base}-{n}");
        n += 1;
    }
    let (system, rules) = sheet_system_from_form(&f, &raw)?;
    let id = orm::insert(
        &c.db,
        "sheet_templates",
        &[
            ("world_id", c.p.world.as_ref().and_then(|w| w.get("id")?.as_i64()).map_or(Sql::Null, Sql::Integer)),
            ("name", s(&name)),
            ("slug", s(&slug)),
            ("description", s(&desc)),
            ("is_builtin", Sql::Integer(0)),
            ("sheet_mode", s(mode)),
            ("fields_json", s(&raw)),
            ("system_json", s(&system)),
            ("rules_md", s(&rules)),
        ],
    )?;
    redirect(&format!("/characters/templates/{id}/edit"))
}

/// `POST /characters/templates/<id>/edit` (`template_update`)
fn sheet_template_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let tpl = row(&c.db, "SELECT * FROM sheet_templates WHERE id = ?1", ids[0])?;
    let mut set: Vec<(&str, Sql)> = vec![];
    if !py_truthy(tpl.get("is_builtin")) {
        let old = tpl.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = strip(f.get("name").unwrap_or(&old));
        set.push(("name", s(if name.is_empty() { &old } else { &name })));
        set.push(("description", s(&strip(f.get("description").unwrap_or("")))));
        set.push(("sheet_mode", s(if f.get("sheet_mode").unwrap_or("nd") == "custom" { "custom" } else { "nd" })));
    }
    let raw = sheet_fields_raw(&f)?;
    let (system, rules) = sheet_system_from_form(&f, &raw)?;
    set.push(("fields_json", s(&raw)));
    set.push(("system_json", s(&system)));
    set.push(("rules_md", s(&rules)));
    set.push(("updated_at", s(&orm::now_stamp())));
    orm::update(&c.db, "sheet_templates", ids[0], &set)?;
    redirect(&format!("/characters/templates/{}/edit?saved=1", ids[0]))
}

/// `POST /characters/templates/<id>/delete` (`template_delete`); a built-in's 403 is Python's
fn sheet_template_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let tpl = row(&c.db, "SELECT * FROM sheet_templates WHERE id = ?1", ids[0])?;
    if py_truthy(tpl.get("is_builtin")) {
        return None;
    }
    c.db.execute("DELETE FROM sheet_templates WHERE id = ?1", [ids[0]]).ok()?;
    redirect("/characters/templates")
}

fn entity_set_image(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let url = strip(b.get("image_url")?.as_str()?);
    if !content_editor(c) || url.is_empty() {
        return None;
    }
    world_entity(c, ids[0])?;
    orm::update(&c.db, "entities", ids[0], &[("image_url", s(&url))])?;
    json_response(&json!({"ok": true}))
}

// ── races and professions (app/routers/races.py, professions.py) ─────────────

/// `races_new` / `professions_new`: an entity of `kind` with an optional picture under <uploads>/<folder>
fn lore_entry_new(c: &mut Ctx, kind: &str, folder: &str, back: &str) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "file")?;
    let wid = c.world_id()?;
    let name = strip(&required(&f, "name")?);
    let tier = opt(&f, "tier", "standard");
    let tier = if ["standard", "advanced", "exceptional"].contains(&tier) { tier.to_string() } else { "standard".to_string() };
    let image = match &pick {
        Some(p) => save_picture(c, p, folder, true)?,
        None => None,
    };
    let or_null = |v: String| if v.is_empty() { Sql::Null } else { s(&v) };
    orm::insert(
        &c.db,
        "entities",
        &[
            ("world_id", Sql::Integer(wid)),
            ("kind", s(kind)),
            ("subtype", s(&tier)),
            ("name", s(&name)),
            ("summary", or_null(strip(f.get("summary").unwrap_or("")))),
            ("body", or_null(strip(f.get("body").unwrap_or("")))),
            ("image_url", image.map_or(Sql::Null, |u| s(&u))),
        ],
    )?;
    redirect(back)
}

fn race_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    lore_entry_new(c, "race", "races", "/races")
}

fn profession_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    lore_entry_new(c, "profession", "professions", "/professions")
}

fn lore_entry_delete(c: &mut Ctx, id: i64, kind: &str, back: &str) -> Option<Response<Body>> {
    let e = world_entity(c, id)?;
    if e.get("kind").and_then(|v| v.as_str()) != Some(kind) {
        return None;
    }
    c.db.execute("DELETE FROM entity_relations WHERE source_id = ?1 OR target_id = ?1", [id]).ok()?;
    let _ = c.db.execute("DELETE FROM entity_map_links WHERE entity_id = ?1", [id]);
    c.db.execute("DELETE FROM entities WHERE id = ?1", [id]).ok()?;
    redirect(back)
}

fn race_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lore_entry_delete(c, ids[0], "race", "/races")
}

fn profession_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lore_entry_delete(c, ids[0], "profession", "/professions")
}

// ── saved layouts (app/view_prefs.py, app/routers/view_prefs_api.py) ─────────

/// A section's spec from app_data.json (view_prefs.SECTIONS)
fn view_section(section: &str) -> Option<&'static Map<String, Value>> {
    nd_render::app::data().get("view_sections")?.get(section)?.as_object()
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Python's `str(v)` of a JSON scalar ("" can never be produced by a list / dict, which never match an allowed value)
fn py_str_value(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(b)) => (if *b { "True" } else { "False" }).into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => n.as_f64().map(nd_render::py_float_repr).unwrap_or_default(),
        },
        Some(_) => "\u{0}".into(),
    }
}

fn id_ok(x: &str) -> bool {
    (1..=40).contains(&x.len()) && x.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// `view_prefs.clean(section, raw)`; None for an unknown section or a value this port reads differently
fn view_clean(section: &str, raw: Option<&Value>) -> Option<Value> {
    let s = view_section(section)?;
    let empty = Map::new();
    let raw = raw.and_then(|v| v.as_object()).unwrap_or(&empty);
    let modes = str_list(s.get("modes"));
    let mode = raw.get("mode").and_then(|v| v.as_str()).filter(|m| modes.iter().any(|x| x == m)).map(str::to_string)
        .unwrap_or_else(|| s.get("default").and_then(|v| v.as_str()).unwrap_or("").to_string());
    let size = match raw.get("size").map(py_int_value) {
        Some(Ok(n)) => n,
        Some(Err(PyErr::Unsure)) => return None,
        _ => 2,
    };
    let size = if (1..=3).contains(&size) { size } else { 2 };
    let sorts = str_list(s.get("sorts"));
    let default_sort = s.get("default_sort").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let sort = match raw.get("sort") {
        Some(Value::String(x)) => {
            let (desc, key) = match x.strip_prefix('-') { Some(k) => (true, k), None => (false, x.as_str()) };
            if sorts.iter().any(|k| k == key) { format!("{}{key}", if desc { "-" } else { "" }) } else { default_sort }
        }
        _ => default_sort, // str() of anything else is never a sort key
    };
    let groups = str_list(s.get("groups"));
    let group = match raw.get("group") {
        Some(Value::String(g)) if groups.iter().any(|x| x == g) => g.clone(),
        Some(Value::String(g)) if g.is_empty() => String::new(),
        _ => s.get("default_group").and_then(|v| v.as_str()).unwrap_or("").to_string(),
    };
    let allowed_filters = str_list(s.get("filters"));
    let mut filters: Vec<String> = vec![];
    for f in str_list(raw.get("filters")) {
        if allowed_filters.contains(&f) && !filters.contains(&f) {
            filters.push(f);
        }
    }
    if let Some(cap) = s.get("max_filters").and_then(|v| v.as_u64()) {
        filters.truncate(cap as usize);
    }
    let mut out = Map::new();
    out.insert("mode".into(), json!(mode));
    out.insert("size".into(), json!(size));
    out.insert("sort".into(), json!(sort));
    out.insert("group".into(), json!(group));
    out.insert("filters".into(), json!(filters));
    let ids = |v: Option<&Value>, cap: usize| -> Vec<String> {
        let mut got: Vec<String> = vec![];
        for x in v.and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            if let Some(x) = x.as_str().filter(|x| id_ok(x)) {
                if !got.iter().any(|g| g == x) {
                    got.push(x.to_string());
                }
            }
        }
        got.truncate(cap);
        got
    };
    if let Some(order) = nd_render::app::data().get("view_lists_order")?.get(section).and_then(|v| v.as_array()) {
        for name in order.iter().filter_map(|v| v.as_str()) {
            let cap = s.get("lists")?.get(name)?.as_u64()? as usize;
            out.insert(name.into(), json!(ids(raw.get(name), cap)));
        }
    }
    if let Some(order) = nd_render::app::data().get("view_options_order")?.get(section).and_then(|v| v.as_array()) {
        let given = raw.get("options").and_then(|v| v.as_object()).unwrap_or(&empty);
        let mut opts = Map::new();
        for k in order.iter().filter_map(|v| v.as_str()) {
            let allowed = str_list(s.get("options")?.get(k));
            let v = py_str_value(given.get(k));
            opts.insert(k.into(), json!(if allowed.contains(&v) { v } else { allowed.first()?.clone() }));
        }
        out.insert("options".into(), Value::Object(opts));
        out.insert("pins".into(), json!(ids(raw.get("pins"), s.get("max_pins").and_then(|v| v.as_u64()).unwrap_or(6) as usize)));
    }
    Some(Value::Object(out))
}

fn view_pref_save(c: &mut Ctx, section: &str) -> Option<Response<Body>> {
    // a section Python does not know: its 404 "Unknown section" (names the path filter would not read as one are Python's already)
    if view_section(section).is_none() {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Unknown section"));
    }
    let raw: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let cleaned = view_clean(section, Some(&raw))?;
    let text = nd_render::py_dumps(&cleaned);
    let row: Option<i64> = c.db.query_row("SELECT id FROM user_view_prefs WHERE user_id = ?1 AND section = ?2 LIMIT 1", rusqlite::params![c.p.user_id, section], |r| r.get(0)).ok();
    match row {
        Some(id) => {
            orm::update(&c.db, "user_view_prefs", id, &[("prefs_json", s(&text))])?;
        }
        None => {
            orm::insert(&c.db, "user_view_prefs", &[("user_id", Sql::Integer(c.p.user_id)), ("section", s(section)), ("prefs_json", s(&text))])?;
        }
    }
    if section == "site" {
        // site_layout.remember: the session carries {options, pins, at, uid}, re-signed like Starlette sends it
        let uid = c.p.user_id;
        let at = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let value = cleaned.clone();
        let line = crate::auth::resign(c.cfg, c.headers, move |sess| {
            sess.insert("site_layout".into(), json!({"options": value.get("options"), "pins": value.get("pins"), "at": at, "uid": uid}));
        })?;
        let mut r = json_response(&cleaned)?;
        if let Ok(v) = line.parse() {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
        return Some(r);
    }
    json_response(&cleaned)
}

/// `view_prefs.PRESETS[id]["sets"]`: (section, what the preset sets) - a map of site options, or the mode of the other sections
fn preset_sets(id: &str) -> Option<Vec<(&'static str, Value)>> {
    Some(match id {
        "table_night" => vec![("site", json!({"nav": "rail", "density": "compact"})), ("cockpit", json!("rail")), ("combat", json!("compact"))],
        "prep" => vec![("site", json!({"width": "wide"})), ("entity_page", json!("cols")), ("facts", json!("table"))],
        "player_phone" => vec![("site", json!({"nav": "bottom", "density": "touch"})), ("hub", json!("play")), ("entity_page", json!("tabs")), ("recap", json!("sections"))],
        "reading" => vec![("site", json!({"width": "reading"})), ("entity_page", json!("reader")), ("rules", json!("book"))],
        _ => return None,
    })
}

/// Whether `view_prefs.PRESETS` has this preset
pub(crate) fn preset_known(id: &str) -> bool {
    preset_sets(id).is_some()
}

/// `apply_preset(db, user_id, preset_id)`: save every layout a preset sets for one person (merged onto what they had); {section: cleaned}.
/// None: a preset Python does not know, or a stored row this port reads differently
pub(crate) fn apply_preset(db: &Connection, uid: i64, id: &str) -> Option<Map<String, Value>> {
    let sets = preset_sets(id)?;
    let stored = |section: &str| -> Option<Option<Value>> {
        let raw: Option<Option<String>> = db.query_row("SELECT prefs_json FROM user_view_prefs WHERE user_id = ?1 AND section = ?2 LIMIT 1", rusqlite::params![uid, section], |r| r.get(0)).ok();
        let Some(raw) = raw else { return Some(None) };
        let text = raw.filter(|t| !t.is_empty()).unwrap_or_else(|| "{}".into());
        if !plain_numbers(text.as_bytes()) {
            return None;
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => Some(Some(view_clean(section, Some(&v))?)),
            Err(_) => Some(None), // unreadable rows are skipped (saved_for)
        }
    };
    let mut choices = Map::new();
    for (section, val) in &sets {
        let base = match stored(section)? {
            Some(cur) if cur.as_object().is_some_and(|o| !o.is_empty()) => cur,
            _ => view_clean(section, Some(&json!({})))?,
        };
        let mut base = base.as_object()?.clone();
        if *section == "site" {
            let mut options = base.get("options").and_then(|o| o.as_object()).cloned().unwrap_or_default();
            for (k, v) in val.as_object()? {
                options.insert(k.clone(), v.clone());
            }
            base.insert("options".into(), Value::Object(options));
        } else {
            base.insert("mode".into(), val.clone());
        }
        choices.insert(section.to_string(), view_clean(section, Some(&Value::Object(base)))?);
    }
    for (section, cleaned) in &choices {
        let text = nd_render::py_dumps(cleaned);
        let row: Option<i64> = db.query_row("SELECT id FROM user_view_prefs WHERE user_id = ?1 AND section = ?2 LIMIT 1", rusqlite::params![uid, section], |r| r.get(0)).ok();
        match row {
            Some(rid) => {
                orm::update(db, "user_view_prefs", rid, &[("prefs_json", s(&text))])?;
            }
            None => {
                orm::insert(db, "user_view_prefs", &[("user_id", Sql::Integer(uid)), ("section", s(section)), ("prefs_json", s(&text))])?;
            }
        }
    }
    Some(choices)
}

/// `POST /api/view-prefs/preset/<id>` (app/routers/view_prefs_api.py `view_prefs_preset`): one click, several of the person's own layouts - merged onto what
/// they had and saved; the site layout rides in the session. Answers {section: cleaned choice}.
fn view_pref_preset(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if preset_sets(id).is_none() {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Unknown preset"));
    }
    let uid = c.p.user_id;
    let choices = apply_preset(&c.db, uid, id)?;
    let mut r = json_response(&Value::Object(choices.clone()))?;
    if let Some(site) = choices.get("site") {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let value = site.clone();
        let line = crate::auth::resign(c.cfg, c.headers, move |sess| {
            sess.insert("site_layout".into(), json!({"options": value.get("options"), "pins": value.get("pins"), "at": at, "uid": uid}));
        })?;
        r.headers_mut().append(header::SET_COOKIE, line.parse().ok()?);
    }
    Some(r)
}

fn view_pref_reset(c: &mut Ctx, section: &str) -> Option<Response<Body>> {
    if view_section(section).is_none() {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Unknown section"));
    }
    c.db.execute("DELETE FROM user_view_prefs WHERE user_id = ?1 AND section = ?2", rusqlite::params![c.p.user_id, section]).ok()?;
    if section == "site" {
        // site_layout.forget: the key out of the session, which Starlette then re-signs
        let line = crate::auth::resign(c.cfg, c.headers, |sess| {
            sess.shift_remove("site_layout");
        })?;
        let mut r = json_response(&json!({"reset": section}))?;
        if let Ok(v) = line.parse() {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
        return Some(r);
    }
    json_response(&json!({"reset": section}))
}

/// `DELETE /api/ai/imagegen/jobs/<id>` (app/routers/ai.py `api_imagegen_job_delete`, image_jobs.delete_job): a finished job's row gone with the
/// pictures it made (and their previews) unless a starred image still points at one; a job in progress is Python's 400
fn imagegen_job_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    image_job_delete(c, id, false)
}

/// `DELETE /api/ai/imagegen/player/jobs/<id>`: the same for a player's own job (the world must allow players; someone else's job is a 404)
fn imagegen_player_job_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm && !py_truthy(c.p.world.as_ref().and_then(|w| w.get("players_can_use_image_gen"))) {
        return Some(crate::idpages::refusal(403));
    }
    image_job_delete(c, id, true)
}

fn image_job_delete(c: &mut Ctx, id: &str, own_only: bool) -> Option<Response<Body>> {
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let uid = if own_only && !c.p.is_gm { c.p.user_id } else { -1 };
    let job = c.db.query_row("SELECT status, result_urls_json, params_json FROM image_jobs WHERE id = ?1 AND world_id = ?2 AND (?3 = -1 OR created_by_user_id = ?3)", rusqlite::params![id, wid, uid],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))).ok();
    let Some((status, urls, params)) = job else { return Some(crate::idpages::refusal(404)) };
    if matches!(status.as_deref(), Some("pending" | "generating")) {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Job is still in progress \u{2014} cancel it first"));
    }
    // _delete_job_image_files: unreadable result JSON, no urls or no uploads_dir leaves the files alone
    let mut doomed = vec![];
    let list = match serde_json::from_str::<Value>(urls.as_deref().filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(l)) => l,
        Ok(Value::Null) | Err(_) => vec![],
        Ok(_) => return None, // a non-list result: Python's iteration
    };
    if !list.is_empty() {
        let dir = match serde_json::from_str::<Value>(params.as_deref().filter(|t| !t.is_empty()).unwrap_or("{}")) {
            Ok(Value::Object(o)) => o.get("uploads_dir").cloned().unwrap_or(Value::Null),
            Ok(_) => return None, // params that are not an object: Python's AttributeError
            Err(_) => Value::Null,
        };
        match dir {
            Value::Null => {}
            Value::String(d) if d.is_empty() => {}
            Value::String(d) => {
                for u in &list {
                    let Some(url) = u.as_str().filter(|u| u.starts_with("/uploads/ai-images/")) else { continue };
                    let starred: i64 = c.db.query_row("SELECT COUNT(*) FROM starred_images WHERE url = ?1", [url], |r| r.get(0)).ok()?;
                    let fname = &url["/uploads/ai-images/".len()..];
                    if starred > 0 || fname.is_empty() || fname.contains('/') || fname.contains('\\') {
                        continue;
                    }
                    doomed.extend(crate::imaging::with_derived(&std::path::Path::new(&d).join("ai-images").join(fname)));
                }
            }
            _ => return None, // a directory that is not text: Python's reading of it
        }
    }
    c.db.execute("DELETE FROM image_jobs WHERE id = ?1", [id]).ok()?;
    c.removals.extend(doomed);
    json_response(&json!({"ok": true}))
}

/// `POST /api/ai/sessions` (app/routers/ai.py `api_chat_sessions_save`): the Chat page's save-on-every-turn upsert, GM only. `messages` is
/// what pydantic's `ChatMessage.model_dump()` writes back (role, content, attachments of kind / url / name / text, nothing else); a body
/// pydantic would 422 or read differently is Python's
fn ai_chat_session_save(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let sid = match body.get("session_id") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    // project_id (the Projects sidebar): honored ONLY on create — an update
    // ignoring it is what stops a replayed save from undoing a move.
    let want_project: i64 = match body.get("project_id") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    let mut msgs = vec![];
    for m in body.get("messages")?.as_array()? {
        let m = m.as_object()?;
        let mut out = Map::new();
        out.insert("role".into(), Value::String(m.get("role")?.as_str()?.to_string()));
        out.insert("content".into(), Value::String(m.get("content")?.as_str()?.to_string()));
        let mut atts = vec![];
        match m.get("attachments") {
            None => {}
            Some(Value::Array(a)) => {
                for x in a {
                    let x = x.as_object()?;
                    let text = |k: &str| -> Option<Value> {
                        match x.get(k) {
                            None => Some(Value::String(String::new())),
                            Some(Value::String(t)) => Some(Value::String(t.clone())),
                            _ => None,
                        }
                    };
                    let mut at = Map::new();
                    at.insert("kind".into(), Value::String(x.get("kind")?.as_str()?.to_string()));
                    at.insert("url".into(), Value::String(x.get("url")?.as_str()?.to_string()));
                    at.insert("name".into(), text("name")?);
                    at.insert("text".into(), text("text")?);
                    atts.push(Value::Object(at));
                }
            }
            _ => return None,
        }
        out.insert("attachments".into(), Value::Array(atts));
        msgs.push(Value::Object(out));
    }
    let stored = nd_render::py_dumps(&Value::Array(msgs.clone()));
    let existing: Option<i64> = if sid != 0 {
        c.db.query_row("SELECT id FROM chat_sessions WHERE id = ?1 AND world_id = ?2 AND surface = 'chat'", rusqlite::params![sid, wid], |r| r.get(0)).ok()
    } else {
        None
    };
    let id = match existing {
        Some(id) => {
            // SQLAlchemy's onupdate bumps updated_at on every UPDATE (the list orders by it)
            orm::update(&c.db, "chat_sessions", id, &[("messages_json", s(&stored)), ("updated_at", s(&utc_now()))])?;
            id
        }
        None => {
            // _chat_session_title: the first user message with text, its first line, 80 characters
            let mut title = "New chat".to_string();
            for m in &msgs {
                if m["role"].as_str() == Some("user") {
                    let content = m["content"].as_str()?;
                    if content.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch)) {
                        return None; // str.strip() reads these as space, trim() does not
                    }
                    let t = content.trim();
                    if !t.is_empty() {
                        title = t.split('\n').next().unwrap_or("").chars().take(80).collect();
                        break;
                    }
                }
            }
            // _chat_project_id: a project of THIS world, else ungrouped (a stale id never fails a save)
            let pid: Option<i64> = if want_project != 0 {
                c.db.query_row("SELECT id FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![want_project, wid], |r| r.get(0)).ok()
            } else {
                None
            };
            orm::insert(&c.db, "chat_sessions", &[("world_id", Sql::Integer(wid)), ("user_id", Sql::Integer(c.p.user_id)), ("surface", s("chat")),
                ("title", s(&title)), ("messages_json", s(&stored)), ("project_id", pid.map_or(Sql::Null, Sql::Integer))])?
        }
    };
    json_response(&json!({"id": id}))
}

/// `POST /api/characters/roll` (app/routers/characters.py `dice_roll`): the sheet's quick roller, "<n>d<sides>[+-mod]" (at most 20 dice, sides 2-1000).
/// Python's 500s (a body that is not an object, an `expr` that is not text) and anything beyond ASCII are Python's.
fn characters_roll(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let raw = match body.get("expr") {
        None => "1d20".to_string(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    if !raw.is_ascii() {
        return None;
    }
    let is_space = |ch: char| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1f}');
    let expr = raw.to_ascii_lowercase().trim_matches(is_space).to_string();
    let err = |m: &str| -> Option<Response<Body>> {
        let mut r = json_response(&json!({"error": m}))?;
        *r.status_mut() = StatusCode::BAD_REQUEST;
        Some(r)
    };
    // ^(\d+)d(\d+)([+-]\d+)?$
    let (count_s, rest) = match expr.split_once('d') {
        Some((a, b)) if !a.is_empty() && a.bytes().all(|x| x.is_ascii_digit()) => (a, b),
        _ => return err("Invalid dice expression"),
    };
    let (sides_s, mod_s) = match rest.find(|ch| ch == '+' || ch == '-') {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    if sides_s.is_empty() || !sides_s.bytes().all(|x| x.is_ascii_digit()) {
        return err("Invalid dice expression");
    }
    if let Some(m) = mod_s {
        if m.len() < 2 || !m[1..].bytes().all(|x| x.is_ascii_digit()) {
            return err("Invalid dice expression");
        }
    }
    if count_s.len() > 300 || sides_s.len() > 300 || mod_s.is_some_and(|m| m.len() > 300) {
        return None; // int() of thousands of digits is Python's limit error
    }
    let count: i64 = count_s.trim_start_matches('0').parse().unwrap_or(0).min(20);
    let sides: i64 = if sides_s.trim_start_matches('0').len() > 4 { i64::MAX } else { sides_s.parse().ok()? };
    let modifier: i64 = match mod_s {
        Some(m) => m.parse().ok()?, // beyond i64: Python's big integer
        None => 0,
    };
    if !(2..=1000).contains(&sides) {
        return err("Invalid die size");
    }
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let rolls: Vec<i64> = (0..count).map(|_| rng.gen_range(1..=sides)).collect();
    let total = rolls.iter().sum::<i64>().checked_add(modifier)?;
    json_response(&json!({"expr": expr, "rolls": rolls, "modifier": modifier, "total": total,
        "crit": count == 1 && sides == 20 && rolls[0] == 20, "fumble": count == 1 && sides == 20 && rolls[0] == 1}))
}

/// `POST /api/ai/imagegen/star` (api_imagegen_star): a picture kept in the starred list - the url once; asked again, the same id with `already`
fn imagegen_star(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let url = body.get("url")?.as_str()?.to_string();
    let text = |k: &str| -> Option<String> {
        match body.get(k) {
            None => Some(String::new()),
            Some(Value::String(t)) => Some(t.clone()),
            _ => None,
        }
    };
    let (prompt, negative, model) = (text("prompt")?, text("negative")?, text("model")?);
    let seed = match body.get("seed") {
        None => -1,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    let params = match body.get("params") {
        None => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => return None,
    };
    let existing: Option<i64> = c.db.query_row("SELECT id FROM starred_images WHERE url = ?1 LIMIT 1", [&url], |r| r.get(0)).ok();
    if let Some(id) = existing {
        return json_response(&json!({"ok": true, "id": id, "already": true}));
    }
    let id = orm::insert(&c.db, "starred_images", &[("url", s(&url)), ("prompt", s(&prompt)), ("negative", s(&negative)), ("model", s(&model)),
        ("seed", Sql::Integer(seed)), ("params_json", s(&nd_render::py_dumps(&params)))])?;
    json_response(&json!({"ok": true, "id": id}))
}

/// `POST /api/ai/imagegen/unstar`: the picture off the starred list
fn imagegen_unstar(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let body: Value = serde_json::from_slice(c.body).ok()?;
    let url = body.as_object()?.get("url")?.as_str()?.to_string();
    c.db.execute("DELETE FROM starred_images WHERE url = ?1", [&url]).ok()?;
    json_response(&json!({"ok": true}))
}

/// `_load_kiy_plays()`: the saved King in Yellow plays (kiy_plays.json beside the database); an unreadable file is an empty library, a file of
/// something else is Python's
fn kiy_load(c: &Ctx) -> Option<Vec<Value>> {
    let path = c.cfg.db_path.parent()?.join("kiy_plays.json");
    let Some(t) = std::fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) else { return Some(vec![]) };
    if t.contains("NaN") || t.contains("Infinity") || !plain_numbers(t.as_bytes()) {
        return None;
    }
    match serde_json::from_str::<Value>(&t) {
        Ok(Value::Array(a)) => Some(a),
        Ok(Value::Object(o)) if o.is_empty() => Some(vec![]),
        Ok(_) => None,
        Err(_) => Some(vec![]),
    }
}

fn kiy_save(c: &Ctx, plays: &[Value]) -> Option<()> {
    let path = c.cfg.db_path.parent()?.join("kiy_plays.json");
    std::fs::write(path, nd_render::py_dumps_indent(&Value::Array(plays.to_vec()), 2)).ok()
}

/// `POST /api/kiy/plays` (lore_extras.py `kiy_save_play`): a play kept in the library the next generation draws its style from. GM only.
fn kiy_play_save(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let text = body.get("text")?.as_str()?.to_string();
    let title = match body.get("title") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    let mut plays = kiy_load(c)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let title = if title.is_empty() {
        let (y, m, d, ..) = nd_render::pyvalue::local_civil(now);
        format!("The King in Yellow \u{2014} {y:04}-{m:02}-{d:02}")
    } else {
        title
    };
    let id = format!("{:08x}", rand::random::<u32>());
    plays.push(json!({"id": id, "title": title, "text": text, "ts": now}));
    kiy_save(c, &plays)?;
    json_response(&json!({"id": id, "title": title, "count": plays.len()}))
}

/// `DELETE /api/kiy/plays/<id>`: the play gone from the library (the file is written even when nothing matched, as Python does)
fn kiy_play_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let plays = kiy_load(c)?;
    let mut kept = vec![];
    for p in plays {
        if p.as_object()?.get("id")?.as_str().map_or(true, |x| x != id) {
            kept.push(p);
        }
    }
    kiy_save(c, &kept)?;
    json_response(&json!({"count": kept.len()}))
}

/// `DELETE /api/ai/sessions/<id>`: a saved Chat conversation of the active world gone (GM only; another surface's row is a 404)
fn ai_chat_session_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let n = c.db.execute("DELETE FROM chat_sessions WHERE id = ?1 AND world_id = ?2 AND surface = 'chat'", rusqlite::params![id, wid]).ok()?;
    if n == 0 {
        return Some(crate::idpages::refusal(404));
    }
    json_response(&json!({"ok": true}))
}

// ── Chat projects (app/routers/ai.py's chat-project block — the /ai sidebar's
// Projects section): named groups of chats with notes the client rides into
// every chat's system prompt. GM only, per world; deleting a project only
// ungroups its chats. The name is trimmed, capped at 128 characters and
// falls back to "New project"; the notes are capped at 16000. A body pydantic
// would 422 (not an object, a non-text name/notes) is Python's.
fn _project_text(body: &Map<String, Value>, key: &str) -> Option<String> {
    match body.get(key) {
        None => Some(String::new()),
        Some(Value::String(t)) => Some(t.clone()),
        _ => None,
    }
}

fn ai_chat_project_create(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let raw_name = _project_text(body, "name")?;
    if raw_name.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch)) {
        return None; // str.strip() reads these as space, trim() does not
    }
    let mut name: String = raw_name.trim().chars().take(128).collect();
    if name.is_empty() {
        name = "New project".to_string();
    }
    let notes: String = _project_text(body, "notes")?.chars().take(16000).collect();
    let instructions = body.get("instructions").and_then(Value::as_object).cloned().unwrap_or_default();
    let instructions_json = nd_render::py_dumps_compact(&Value::Object(instructions));
    let now = utc_now();
    let id = orm::insert(&c.db, "ai_projects", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("notes", s(&notes)), ("instructions_json", s(&instructions_json)),
        ("created_at", s(&now)), ("updated_at", s(&now))])?;
    json_response(&json!({"id": id, "name": name}))
}

fn ai_chat_project_edit(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let raw_name = _project_text(body, "name")?;
    if raw_name.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch)) {
        return None;
    }
    let notes: String = _project_text(body, "notes")?.chars().take(16000).collect();
    let instructions = body.get("instructions").and_then(Value::as_object).cloned();
    let found: Option<String> = c.db.query_row("SELECT name FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid], |r| r.get(0)).ok();
    let Some(old_name) = found else { return Some(crate::idpages::refusal(404)) };
    // Python keeps the stored name when the request's name trims to empty
    let trimmed: String = raw_name.trim().chars().take(128).collect();
    let name = if trimmed.is_empty() { old_name } else { trimmed };
    let mut fields = vec![("name", s(&name)), ("notes", s(&notes)), ("updated_at", s(&utc_now()))];
    if let Some(instructions) = instructions {
        fields.push(("instructions_json", s(&nd_render::py_dumps_compact(&Value::Object(instructions)))));
    }
    orm::update(&c.db, "ai_projects", id, &fields)?;
    json_response(&json!({"ok": true}))
}

fn ai_chat_project_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let n = c.db.execute("DELETE FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid]).ok()?;
    if n == 0 {
        return Some(crate::idpages::refusal(404));
    }
    // Ungroup, never delete: a project is an arrangement, the chats are content.
    c.db.execute("UPDATE chat_sessions SET project_id = NULL WHERE project_id = ?1 AND world_id = ?2", rusqlite::params![id, wid]).ok()?;
    // its attached files are only the project's: they go with it
    c.db.execute("DELETE FROM ai_project_files WHERE project_id = ?1", rusqlite::params![id]).ok()?;
    // what the World Workbench kept for it (sources, drafts, reports, jobs, chats ...); a table that was never made is simply not there
    for table in ["ai_project_sources", "ai_project_source_chunks", "ai_project_artifacts", "ai_project_changes", "ai_project_jobs", "ai_project_media", "ai_project_schedules", "ai_project_chats"] {
        let _ = c.db.execute(&format!("DELETE FROM {table} WHERE project_id = ?1"), rusqlite::params![id]);
    }
    json_response(&json!({"ok": true}))
}

/// `POST /api/ai/projects/<id>/files` (GM): one file in the form field "file" is read and only its text kept (docs: project_files.rs);
/// answers `{id, name, size}`, or a 400 `{"detail": why}` the page shows as it is
fn ai_project_file_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use crate::project_files as pf;
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let pid = *ids.first()?;
    let known: Option<i64> = c.db.query_row("SELECT id FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![pid, wid], |r| r.get(0)).ok();
    if known.is_none() {
        return Some(crate::idpages::refusal(404));
    }
    let Some(part) = one_file(c, "file") else { return Some(detail400("Send one file at a time, in the \"file\" field")) };
    let part = part.clone();
    let base = part.filename.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let name: String = if base.is_empty() { "file".to_string() } else { base.chars().take(256).collect() };
    if part.len > pf::MAX_FILE_BYTES {
        return Some(detail400(&format!("“{name}” is too big ({} MB at most per file)", pf::MAX_FILE_BYTES / (1024 * 1024))));
    }
    let bytes = c.upload.as_ref()?.read_part(&part, pf::MAX_FILE_BYTES as usize)?;
    let (count, total): (i64, i64) = c.db.query_row("SELECT COUNT(*), COALESCE(SUM(size), 0) FROM ai_project_files WHERE project_id = ?1", rusqlite::params![pid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    if count >= pf::MAX_FILES {
        return Some(detail400(&format!("A project holds {} files at most — remove one first", pf::MAX_FILES)));
    }
    let text = match pf::extract(&name, &bytes) {
        Ok(t) => t,
        Err(why) => return Some(detail400(&why)),
    };
    let chars = text.chars().count() as i64;
    if total + chars > pf::MAX_TOTAL_CHARS {
        return Some(detail400("This project's files would be too long together — remove one first"));
    }
    let id = orm::insert(&c.db, "ai_project_files", &[("project_id", Sql::Integer(pid)), ("world_id", Sql::Integer(wid)), ("name", s(&name)), ("size", Sql::Integer(chars)),
        ("text", s(&text)), ("created_at", s(&utc_now()))])?;
    json_response(&json!({"id": id, "name": name, "size": chars}))
}

/// `POST /api/ai/projects/<id>/files/<file id>/delete` (GM)
fn ai_project_file_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let (pid, fid) = (*ids.first()?, *ids.get(1)?);
    let n = c.db.execute("DELETE FROM ai_project_files WHERE id = ?1 AND project_id = ?2 AND world_id = ?3", rusqlite::params![fid, pid, wid]).ok()?;
    if n == 0 {
        return Some(crate::idpages::refusal(404));
    }
    json_response(&json!({"ok": true}))
}

fn ai_chat_session_project(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let want: i64 = match body.get("project_id") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    let found: Option<i64> = c.db.query_row("SELECT id FROM chat_sessions WHERE id = ?1 AND world_id = ?2 AND surface = 'chat'", rusqlite::params![id, wid], |r| r.get(0)).ok();
    if found.is_none() {
        return Some(crate::idpages::refusal(404));
    }
    // _chat_project_id: a project of THIS world, else ungrouped
    let pid: Option<i64> = if want != 0 {
        c.db.query_row("SELECT id FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![want, wid], |r| r.get(0)).ok()
    } else {
        None
    };
    // SQLAlchemy's onupdate bumps updated_at on the move (the list orders by it)
    c.db.execute("UPDATE chat_sessions SET project_id = ?1, updated_at = ?2 WHERE id = ?3", rusqlite::params![pid.map_or(Sql::Null, Sql::Integer), utc_now(), id]).ok()?;
    json_response(&json!({"ok": true, "project_id": pid}))
}

/// `view_prefs_reset_all`: every saved layout of the person gone, the site layout forgotten from the session
fn view_pref_reset_all(c: &mut Ctx, _unused: &str) -> Option<Response<Body>> {
    let n = c.db.execute("DELETE FROM user_view_prefs WHERE user_id = ?1", rusqlite::params![c.p.user_id]).ok()?;
    let line = crate::auth::resign(c.cfg, c.headers, |sess| {
        sess.shift_remove("site_layout");
    })?;
    let mut r = json_response(&json!({"reset": n}))?;
    if let Ok(v) = line.parse() {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    Some(r)
}

/// `_named(db, user_id, section)`: the person's saved views of a section, by name
fn named_views(c: &Ctx, section: &str) -> Option<Value> {
    let mut st = c.db.prepare_cached("SELECT id, name, prefs_json FROM saved_views WHERE user_id = ?1 AND section = ?2 ORDER BY name").ok()?;
    let rows: Vec<(i64, Option<String>, Option<String>)> =
        st.query_map(rusqlite::params![c.p.user_id, section], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.collect::<Result<_, _>>().ok()?;
    let mut out = vec![];
    for (id, name, raw) in rows {
        let state = match serde_json::from_str::<Value>(raw.as_deref().filter(|s| !s.is_empty()).unwrap_or("{}")) {
            Ok(v) => v,
            Err(_) => return None, // json.loads' own reading of bad text: Python's
        };
        out.push(json!({"id": id, "name": name, "state": view_clean(section, Some(&state))?}));
    }
    Some(json!({"views": out}))
}

fn saved_view_save(c: &mut Ctx, section: &str) -> Option<Response<Body>> {
    let bad = |m: &str| Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m.to_string()));
    if view_section(section).is_none() {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Unknown section"));
    }
    if let Some(r) = json_body_refusal_as(c.body, "Invalid JSON", "JSON object required")? {
        return Some(r);
    }
    let b = c.json()?;
    let name = match b.get("name") {
        Some(Value::String(n)) => take_chars(&nd_render::text::py_split_join(n), 40),
        Some(v) if py_truthy(Some(v)) => return None,
        _ => String::new(),
    };
    if name.is_empty() {
        return bad("Give the view a name");
    }
    let cleaned = view_clean(section, b.get("state"))?;
    let text = nd_render::py_dumps(&cleaned);
    let row: Option<i64> = c
        .db
        .query_row("SELECT id FROM saved_views WHERE user_id = ?1 AND section = ?2 AND name = ?3 LIMIT 1", rusqlite::params![c.p.user_id, section, name], |r| r.get(0))
        .ok();
    match row {
        Some(id) => {
            orm::update(&c.db, "saved_views", id, &[("prefs_json", s(&text))])?;
        }
        None => {
            let n: i64 = c.db.query_row("SELECT COUNT(*) FROM saved_views WHERE user_id = ?1 AND section = ?2", rusqlite::params![c.p.user_id, section], |r| r.get(0)).ok()?;
            if n >= 20 {
                return bad("At most 20 saved views per page - delete one first");
            }
            orm::insert(&c.db, "saved_views", &[("user_id", Sql::Integer(c.p.user_id)), ("section", s(section)), ("name", s(&name)), ("prefs_json", s(&text))])?;
        }
    }
    json_response(&named_views(c, section)?)
}

fn saved_view_delete(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (section, id) = key.split_once('/')?;
    let id: i64 = id.parse().ok()?;
    let n = c.db.execute("DELETE FROM saved_views WHERE id = ?1 AND user_id = ?2 AND section = ?3", rusqlite::params![id, c.p.user_id, section]).ok()?;
    if n == 0 {
        return Some(crate::idpages::refusal(404));
    }
    json_response(&named_views(c, section)?)
}

// ── the home page's content (app/routers/home_content.py) ────────────────────

const HOME_LINK_TYPES: [&str; 8] = ["entity", "session", "quest", "board", "schematic", "map", "kind", "url"];

/// `str(raw.get(k, ""))` for text; anything else (str() of a number, a list...) is Python's
fn text_of(m: &Map<String, Value>, k: &str) -> Option<String> {
    match m.get(k) {
        None => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

/// `_sanitize_link(raw, kinds)`: Some(None) = dropped; None = Python's
fn home_link(raw: &Value, kinds: &[String]) -> Option<Option<Value>> {
    let Some(m) = raw.as_object() else { return Some(None) };
    let label = take_chars(&strip(&text_of(m, "label")?), 200);
    let tt = strip(&text_of(m, "target_type")?);
    let tr = strip(&text_of(m, "target_ref")?);
    if label.is_empty() || !HOME_LINK_TYPES.contains(&tt.as_str()) || tr.is_empty() {
        return Some(None);
    }
    if tt == "url" && !(tr.starts_with("http://") || tr.starts_with("https://") || tr.starts_with('/')) {
        return Some(None);
    }
    if tt == "kind" && !kinds.contains(&tr) {
        return Some(None);
    }
    Some(Some(json!({"label": label, "icon": take_chars(&strip(&text_of(m, "icon")?), 32), "target_type": tt, "target_ref": tr,
                     "visible_to_players": m.get("visible_to_players").map_or(true, |v| py_truthy(Some(v)))})))
}

/// `json.loads(raw or "[]")` for the sanitizers: bad JSON is [] there; text serde refuses but json.loads may take is Python's
fn json_list_or_empty(raw: &str) -> Option<Vec<Value>> {
    let raw = if raw.is_empty() { "[]" } else { raw };
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => Some(a),
        Ok(_) => Some(vec![]),
        Err(_) => None,
    }
}

/// `_sanitize_sections(raw, kinds)`
pub(crate) fn home_sections(raw: &str, kinds: &[String]) -> Option<Vec<Value>> {
    let mut out = vec![];
    for sec in json_list_or_empty(raw)?.iter().take(20) {
        let Some(sm) = sec.as_object() else { continue };
        let name = take_chars(&strip(&text_of(sm, "name")?), 100);
        let links = match sm.get("links") {
            None | Some(Value::Null) => vec![],
            Some(v) if !py_truthy(Some(v)) => vec![],
            Some(Value::Array(a)) => a.clone(),
            Some(Value::String(_)) => vec![], // a string's characters are no links
            _ => return None,
        };
        let mut kept = vec![];
        for l in links.iter().take(50) {
            if let Some(v) = home_link(l, kinds)? {
                kept.push(v);
            }
        }
        out.push(json!({"name": if name.is_empty() { "Untitled".to_string() } else { name },
                        "visible_to_players": sm.get("visible_to_players").map_or(true, |v| py_truthy(Some(v))), "links": kept}));
    }
    Some(out)
}

/// `_sanitize_pinned_tiles(raw, kinds)`
pub(crate) fn home_tiles(raw: &str, kinds: &[String]) -> Option<Vec<Value>> {
    let mut out = vec![];
    for l in json_list_or_empty(raw)?.iter().take(24) {
        if let Some(v) = home_link(l, kinds)? {
            out.push(v);
        }
    }
    Some(out)
}

/// `_sanitize_hidden_kinds(raw, kinds)`
pub(crate) fn home_hidden(raw: &str, kinds: &[String]) -> Option<Vec<String>> {
    let mut seen: Vec<String> = vec![];
    for k in json_list_or_empty(raw)? {
        if let Some(k) = k.as_str() {
            if kinds.iter().any(|x| x == k) && !seen.iter().any(|x| x == k) {
                seen.push(k.to_string());
            }
        }
    }
    Some(seen)
}

/// The world of a home route: the active one (another world's: Python's) and its kinds
fn home_world(c: &Ctx, id: i64) -> Option<(Map<String, Value>, Vec<String>)> {
    if Some(id) != c.world_id() {
        return None;
    }
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", id)?;
    let kinds = kinds_of(Some(&w))?;
    Some((w, kinds))
}

fn world_text(w: &Map<String, Value>, k: &str) -> String {
    w.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn home_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "home_background_file")?;
    let (_, kinds) = home_world(c, ids[0])?;
    let or_null = |v: String| if v.is_empty() { Sql::Null } else { s(&v) };
    let mut set: Vec<(&str, Sql)> = vec![
        ("home_welcome_md", or_null(strip(f.get("home_welcome_md").unwrap_or("")))),
        ("home_sections_json", s(&nd_render::py_dumps(&json!(home_sections(f.get("home_sections_json").unwrap_or("[]"), &kinds)?)))),
        ("home_pinned_tiles_json", s(&nd_render::py_dumps(&json!(home_tiles(f.get("home_pinned_tiles_json").unwrap_or("[]"), &kinds)?)))),
        ("home_hidden_kinds_json", s(&nd_render::py_dumps(&json!(home_hidden(f.get("home_hidden_kinds_json").unwrap_or("[]"), &kinds)?)))),
        ("home_title", or_null(take_chars(&strip(f.get("home_title").unwrap_or("")), 200))),
        ("home_subtitle", or_null(take_chars(&strip(f.get("home_subtitle").unwrap_or("")), 300))),
    ];
    let uploaded = match &pick {
        Some(p) => save_picture(c, p, "home", false)?,
        None => None,
    };
    if let Some(u) = uploaded {
        set.push(("home_background_url", s(&u)));
    } else if !strip(f.get("remove_home_background").unwrap_or("")).is_empty() {
        set.push(("home_background_url", Sql::Null));
    } else {
        let pasted = take_chars(&strip(f.get("home_background_url").unwrap_or("")), 512);
        if !pasted.is_empty() && (pasted.starts_with("http://") || pasted.starts_with("https://") || pasted.starts_with('/')) {
            set.push(("home_background_url", s(&pasted)));
        }
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect("/")
}

/// The link a quick-link / pinned-tile request describes (`_sanitize_link` of its label, type and ref)
fn posted_link(b: &Map<String, Value>, kinds: &[String]) -> Option<Option<Value>> {
    let mut m = Map::new();
    for k in ["label", "target_type", "target_ref"] {
        m.insert(k.into(), b.get(k).cloned().unwrap_or(json!("")));
    }
    m.insert("icon".into(), json!(""));
    m.insert("visible_to_players".into(), json!(true));
    home_link(&Value::Object(m), kinds)
}

fn home_quick_link(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (w, kinds) = home_world(c, ids[0])?;
    let Some(link) = posted_link(&b, &kinds)? else { return Some(detail400("Invalid link")) };
    let mut sections = home_sections(&world_text(&w, "home_sections_json"), &kinds)?;
    let idx = match b.get("section_index").and_then(|v| v.as_i64()).filter(|_| !b.get("section_index").is_some_and(|v| v.is_boolean())) {
        Some(i) if (0..sections.len() as i64).contains(&i) => i as usize,
        _ => {
            if sections.is_empty() {
                sections.push(json!({"name": "Quick Links", "visible_to_players": true, "links": []}));
            }
            0
        }
    };
    if b.get("section_index").is_some_and(|v| v.is_boolean()) {
        return None; // True is section 1 to Python's isinstance(x, int)
    }
    let links = sections[idx].get_mut("links")?.as_array_mut()?;
    if links.len() >= 50 {
        return Some(detail400("Section is full"));
    }
    links.push(link);
    orm::update(&c.db, "worlds", ids[0], &[("home_sections_json", s(&nd_render::py_dumps(&json!(sections))))])?;
    json_response(&json!({"ok": true, "section_index": idx}))
}

fn home_pin_tile(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (w, kinds) = home_world(c, ids[0])?;
    let Some(tile) = posted_link(&b, &kinds)? else { return Some(detail400("Invalid tile")) };
    let mut tiles = home_tiles(&world_text(&w, "home_pinned_tiles_json"), &kinds)?;
    if tiles.len() >= 24 {
        return Some(detail400("Dashboard is full"));
    }
    tiles.push(tile.clone());
    orm::update(&c.db, "worlds", ids[0], &[("home_pinned_tiles_json", s(&nd_render::py_dumps(&json!(tiles))))])?;
    json_response(&json!({"ok": true, "tile": tile}))
}

fn home_unpin_tile(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (w, kinds) = home_world(c, ids[0])?;
    let index = b.get("index").filter(|v| !v.is_boolean())?.as_i64()?;
    let mut tiles = home_tiles(&world_text(&w, "home_pinned_tiles_json"), &kinds)?;
    if !(0..tiles.len() as i64).contains(&index) {
        return Some(detail400("No such tile"));
    }
    tiles.remove(index as usize);
    orm::update(&c.db, "worlds", ids[0], &[("home_pinned_tiles_json", s(&nd_render::py_dumps(&json!(tiles))))])?;
    json_response(&json!({"ok": true}))
}

fn home_hide_kind(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (w, kinds) = home_world(c, ids[0])?;
    let Some(kind) = b.get("kind").and_then(|v| v.as_str()).map(str::to_string).filter(|k| kinds.contains(k)) else {
        return Some(detail400("Not a valid kind for this world"));
    };
    let mut hidden = home_hidden(&world_text(&w, "home_hidden_kinds_json"), &kinds)?;
    if !hidden.contains(&kind) {
        hidden.push(kind);
    }
    orm::update(&c.db, "worlds", ids[0], &[("home_hidden_kinds_json", s(&nd_render::py_dumps(&json!(hidden))))])?;
    json_response(&json!({"ok": true}))
}

// ── the account page (app/routers/account.py): the revokes (the name, tokens and two-step are auth.rs) ───────────────

/// Delete one of the viewer's own rows of `table` (another's, or none: nothing happens), then back to /account
fn account_revoke(c: &mut Ctx, table: &str, id: i64) -> Option<Response<Body>> {
    c.db.execute(&format!("DELETE FROM {table} WHERE id = ?1 AND user_id = ?2"), [id, c.p.user_id]).ok()?;
    redirect("/account")
}

fn account_token_revoke(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    account_revoke(c, "api_tokens", ids[0])
}

fn account_device_revoke(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    account_revoke(c, "trusted_devices", ids[0])
}

// ── world settings (app/main.py world_edit_post) ─────────────────────────────

/// `text.strip().isdigit()` then int(): Some(n) / None (not digits); Err for text whose isdigit() is Python's
fn digits_or_none(v: &str) -> Result<Option<i64>, ()> {
    digit_field(v)
}

fn world_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", ids[0])?;
    let name = required(&f, "name")?;
    let flag = |k: &str| Sql::Integer(flag_param(&f, k));
    let wtext = |k: &str| w.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let mut set: Vec<(&str, Sql)> = vec![];
    let name = strip(&name);
    set.push(("name", if name.is_empty() { w.get("name").and_then(|v| v.as_str()).map_or(Sql::Null, s) } else { s(&name) }));
    set.push(("description", s(f.get("description").unwrap_or(""))));
    // _sanitize_accent: a #rgb / #rrggbb colour, else the saved one
    let accent = strip(opt(&f, "accent", "#00f0ff"));
    let b = accent.as_bytes();
    let hex = (b.len() == 4 || b.len() == 7) && b[0] == b'#' && b[1..].iter().all(|x| x.is_ascii_hexdigit());
    set.push(("accent", if hex { s(&accent) } else { wtext("accent").map_or(Sql::Null, |a| s(&a)) }));
    // _sanitize_font: "" clears it; a value outside [A-Za-z0-9 ,'-]{1,120} keeps the saved one
    let font = strip(f.get("font").unwrap_or(""));
    let font_ok = font.chars().count() <= 120 && font.bytes().all(|x| x.is_ascii_alphanumeric() || b" ,'-".contains(&x));
    set.push(("font", if font.is_empty() { Sql::Null } else if font_ok { s(&font) } else { wtext("font").map_or(Sql::Null, |v| s(&v)) }));
    // _sanitize_font_size: int() of the value, clamped to 75..150; not a number keeps the saved one (or 100)
    let saved_size = w.get("font_size").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(100);
    let size = match py_int_text(opt(&f, "font_size", "100")) {
        Ok(n) => n.clamp(75, 150),
        Err(PyErr::Value) => saved_size,
        Err(_) => return None,
    };
    set.push(("font_size", Sql::Integer(size)));
    set.push(("players_see_party", flag("players_see_party")));
    if let Some(raw) = f.get("max_characters_per_player").filter(|v| !v.is_empty()) {
        let n = match digits_or_none(raw).ok()? {
            Some(n) => n.clamp(1, 20),
            None => 1,
        };
        set.push(("max_characters_per_player", Sql::Integer(n)));
    }
    for k in ["players_can_download_rules", "players_can_download_entities", "players_can_ask_ai", "players_can_use_ai_chat",
              "players_can_view_world_summary", "players_can_use_image_gen"] {
        set.push((k, flag(k)));
    }
    for k in ["ai_chat_rag_entity_limit", "ai_chat_rag_notes_limit"] {
        let v = digits_or_none(f.get(k).unwrap_or("")).ok()?;
        set.push((k, v.map_or(Sql::Null, Sql::Integer)));
    }
    let vault = strip(f.get("obsidian_vault_path").unwrap_or(""));
    set.push(("obsidian_vault_path", if vault.is_empty() { Sql::Null } else { s(&vault) }));
    let hero = opt(&f, "hero_style", "home");
    if ["off", "home", "everywhere"].contains(&hero) {
        set.push(("hero_style", s(hero)));
    }
    if let Some(p) = f.get("layout_preset").filter(|v| !v.is_empty()) {
        let presets = str_list(nd_render::app::data().get("view_presets"));
        set.push(("layout_preset", if presets.iter().any(|x| x == p) { s(p) } else { Sql::Null }));
    }
    for (k, col) in [("personal_images_max", "personal_images_max"), ("personal_audio_max", "personal_audio_max"), ("personal_video_max", "personal_video_max")] {
        if let Some(raw) = f.get(k).filter(|v| !v.is_empty()) {
            let v = match py_int_text(raw) {
                Ok(n) => Sql::Integer(n.clamp(0, 500)),
                Err(PyErr::Value) => Sql::Null,
                Err(_) => return None,
            };
            set.push((col, v));
        }
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect("/worlds")
}

// ── world invites and members (app/main.py) ──────────────────────────────────

fn invite_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let days = digit_field(f.get("expires_days").unwrap_or("")).ok()?.filter(|d| *d > 0);
    let expires = match days {
        Some(d) if d > 2_900_000 => return None, // past year 9999: Python's OverflowError
        Some(d) => s(&orm::stamp_after(d * 86_400)),
        None => Sql::Null,
    };
    let max_uses = digit_field(f.get("max_uses").unwrap_or("")).ok()?.filter(|n| *n > 0);
    use base64::Engine;
    let code = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 9]>());
    orm::insert(
        &c.db,
        "invite_codes",
        &[("code", s(&code)), ("world_id", Sql::Integer(ids[0])), ("created_by_id", Sql::Integer(c.p.user_id)), ("expires_at", expires),
          ("max_uses", max_uses.map_or(Sql::Null, Sql::Integer))],
    )?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

fn invite_revoke(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let inv = row(&c.db, "SELECT * FROM invite_codes WHERE id = ?1", ids[1])?;
    if inv.get("world_id")?.as_i64() != Some(ids[0]) {
        return None;
    }
    orm::update(&c.db, "invite_codes", ids[1], &[("revoked", Sql::Integer(1))])?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

fn membership(c: &Ctx, world: i64, user: i64) -> Option<i64> {
    c.db.query_row("SELECT id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1", [world, user], |r| r.get(0)).ok()
}

fn member_remove(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(m) = membership(c, ids[0], ids[1]) {
        c.db.execute("DELETE FROM world_memberships WHERE id = ?1", [m]).ok()?;
    }
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

fn member_role(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let role = required(&f, "role")?;
    if !["player", "assistant", "owner"].contains(&role.as_str()) || (role == "owner" && !c.p.is_gm) {
        return None;
    }
    let m = membership(c, ids[0], ids[1])?;
    orm::update(&c.db, "world_memberships", m, &[("role", s(&role))])?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

fn member_clear_2fa(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    membership(c, ids[0], ids[1])?;
    let user = row(&c.db, "SELECT * FROM users WHERE id = ?1", ids[1])?;
    let version = user.get("session_version")?.as_i64()?;
    orm::update(
        &c.db,
        "users",
        ids[1],
        &[("totp_enabled", Sql::Integer(0)), ("totp_secret", Sql::Null), ("totp_backup_codes_json", s("[]")), ("session_version", Sql::Integer(version + 1))],
    )?;
    c.db.execute("DELETE FROM trusted_devices WHERE user_id = ?1", [ids[1]]).ok()?;
    redirect(&format!("/worlds/{}/edit?twofa_cleared={}", ids[0], ids[1]))
}

// ── GM <-> player private notes, world themes (app/main.py) ──────────────────

fn private_note_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let content = f.get("content").filter(|v| !v.is_empty())?.to_string();
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    row(&c.db, "SELECT id FROM users WHERE id = ?1", ids[1])?;
    orm::insert(
        &c.db,
        "private_notes",
        &[("world_id", Sql::Integer(ids[0])), ("player_user_id", Sql::Integer(ids[1])), ("author_id", Sql::Integer(c.p.user_id)),
          ("title", s(&strip(f.get("title").unwrap_or("")))), ("content", s(&content))],
    )?;
    redirect(&format!("/worlds/{}/notes/{}", ids[0], ids[1]))
}

fn private_note_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    c.db.execute("DELETE FROM private_notes WHERE id = ?1 AND world_id = ?2 AND player_user_id = ?3", [ids[2], ids[0], ids[1]]).ok()?;
    redirect(&format!("/worlds/{}/notes/{}", ids[0], ids[1]))
}

fn theme_clear(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    orm::update(&c.db, "worlds", ids[0], &[("theme_json", Sql::Null)])?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

fn theme_preset(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let preset = required(&f, "preset")?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let pairs = nd_render::app::data().get("theme_presets_clean")?.as_array()?.iter().find(|p| p.get(0).and_then(|k| k.as_str()) == Some(preset.as_str()))?.get(1)?.as_array()?;
    let mut theme = Map::new();
    let mut set: Vec<(&str, Sql)> = vec![];
    for pair in pairs {
        let (k, v) = (pair.get(0)?.as_str()?, pair.get(1)?);
        if k == "accent" {
            set.push(("accent", s(v.as_str()?)));
        } else {
            theme.insert(k.to_string(), v.clone());
        }
    }
    set.push(("theme_json", s(&nd_render::py_dumps(&Value::Object(theme)))));
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

/// `str(v or "")` for a theme field: a string as is, a falsy value as "", anything else (Python's repr of it) is not ported
fn theme_text(v: Option<&Value>) -> Result<String, ()> {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(String::new()),
        Some(Value::String(x)) => Ok(x.clone()),
        Some(Value::Array(a)) if a.is_empty() => Ok(String::new()),
        Some(Value::Object(o)) if o.is_empty() => Ok(String::new()),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Ok(String::new()),
        _ => Err(()),
    }
}

/// main._sanitize_theme: the whitelisted fields, in Python's order
fn sanitize_theme(data: &Map<String, Value>) -> Option<Map<String, Value>> {
    use std::sync::OnceLock;
    static RES: OnceLock<[regex::Regex; 4]> = OnceLock::new();
    let [hex, font, gf_re, ls_re] = RES.get_or_init(|| [
        regex::Regex::new(r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").unwrap(),
        regex::Regex::new(r"^[A-Za-z0-9 ,'\-]{1,120}$").unwrap(),
        regex::Regex::new(r"^https://fonts\.googleapis\.com/css2\?[A-Za-z0-9:;,._=&+%/@\-]+$").unwrap(),
        regex::Regex::new(r"^-?\d*\.?\d+(em|rem|px)$|^normal$").unwrap(),
    ]);
    let get = |k: &str| theme_text(data.get(k)).ok().map(|t| strip(&t));
    let mut out = Map::new();
    for k in ["accent", "bg", "bg2", "bg3", "border", "neon2", "neon3", "yellow", "text", "text_dim", "hero_glow_color"] {
        let v = get(k)?;
        if !v.is_empty() && hex.is_match(&v) {
            out.insert(k.into(), Value::String(v));
        }
    }
    for k in ["font", "font_heading", "font_display"] {
        let v = get(k)?;
        if !v.is_empty() && font.is_match(&v) {
            out.insert(k.into(), Value::String(v));
        }
    }
    let gf = get("google_fonts_url")?;
    if gf_re.is_match(&gf) {
        out.insert("google_fonts_url".into(), Value::String(gf));
    }
    let ls = get("hero_letter_spacing")?;
    if !ls.is_empty() && ls_re.is_match(&ls) {
        out.insert("hero_letter_spacing".into(), Value::String(ls));
    }
    let graphic = get("hero_graphic")?;
    if !graphic.is_ascii() {
        return None; // str.lower() on other scripts: Python's
    }
    let graphic = graphic.to_ascii_lowercase();
    if ["moon", "circle", "none"].contains(&graphic.as_str()) {
        out.insert("hero_graphic".into(), Value::String(graphic));
    }
    let name = get("name")?;
    if !name.is_empty() {
        out.insert("name".into(), Value::String(take_chars(&name, 120)));
    }
    Some(out)
}

fn theme_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if content_type(c.headers) != "multipart/form-data" {
        return None;
    }
    let (f, files) = parse_multipart(c.headers, c.body)?;
    if f.has("file") {
        return None;
    }
    let file = files.iter().rev().find(|p| p.name == "file")?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let text = std::str::from_utf8(&file.data).ok().filter(|t| !t.starts_with('\u{feff}'))?;
    let Value::Object(data) = serde_json::from_str::<Value>(text).ok()? else { return None };
    let mut cleaned = sanitize_theme(&data)?;
    if cleaned.is_empty() {
        return None;
    }
    let mut set: Vec<(&str, Sql)> = vec![];
    if let Some(Value::String(a)) = cleaned.shift_remove("accent") {
        set.push(("accent", s(&a)));
    }
    set.push(("theme_json", s(&nd_render::py_dumps(&Value::Object(cleaned)))));
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

fn api_world_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let name = body.get("name")?.as_str()?.to_string();
    if name.trim().is_empty() {
        return None;
    }
    let slug = world_slug_base(&name);
    if let Some(id) = c.db.query_row("SELECT id FROM worlds WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).ok() {
        return json_response(&json!({"id": id, "slug": slug, "created": false}));
    }
    let desc = match body.get("description") {
        None | Some(Value::Null) => Sql::Null,
        Some(Value::String(d)) => s(d),
        _ => return None,
    };
    let accent = match body.get("accent") {
        None | Some(Value::Null) => "#b44fff".to_string(),
        Some(Value::String(a)) => {
            let a = strip(a);
            let hex = regex::Regex::new(r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").ok()?;
            if hex.is_match(&a) { a } else { "#b44fff".to_string() }
        }
        _ => return None,
    };
    let wid = orm::insert(&c.db, "worlds", &[("name", s(&name)), ("slug", s(&slug)), ("description", desc), ("accent", s(&accent))])?;
    json_response(&json!({"id": wid, "slug": slug, "created": true}))
}

fn world_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let wid = ids[0];
    let world = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", wid)
        .map_or_else(|| None, Some)?;
    let slug = world.get("slug").and_then(|v| v.as_str()).unwrap_or("");

    let mut entities = vec![];
    let mut st = c.db.prepare_cached("SELECT id FROM entities WHERE world_id = ?1").ok()?;
    entities = st.query_map([wid], |r| r.get::<_, i64>(0)).ok()?.filter_map(|r| r.ok()).collect();
    drop(st);
    for eid in &entities {
        c.db.execute("DELETE FROM entity_notes WHERE entity_id = ?1", [eid]).ok()?;
        c.db.execute("DELETE FROM entity_links WHERE source_id = ?1 OR target_id = ?2", rusqlite::params![eid, eid]).ok()?;
        c.db.execute("DELETE FROM entity_player_access WHERE entity_id = ?1", [eid]).ok()?;
    }

    let mut schematics = vec![];
    let mut st = c.db.prepare_cached("SELECT slug, html_file, elements_json, image_url FROM schematics WHERE world_id = ?1").ok()?;
    schematics = st.query_map([wid], |r| {
        Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(),
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            r.get::<_, Option<String>>(3)?.unwrap_or_default()))
    }).ok()?.filter_map(|r| r.ok()).collect();
    drop(st);
    let uploads = uploads_root(c)?;
    for (scslug, html_file, elements_raw, image_url) in schematics {
        if !html_file.is_empty() {
            c.removals.push(uploads.join("schematics").join(&html_file));
        }
        for ext in [".webp", ".jpg", ".jpeg", ".png", ".gif", ".avif"] {
            let path = uploads.join("schematics").join(format!("{scslug}{ext}"));
            if path.exists() {
                c.removals.push(path);
            }
        }
        if let Ok(Value::Array(elements)) = serde_json::from_str::<Value>(&elements_raw) {
            for el in elements {
                if let Some(href) = el.get("href").and_then(|v| v.as_str()).filter(|h| h.starts_with("/uploads/schematics/embeds/")) {
                    let name = href.rsplit('/').next().unwrap_or("");
                    if !name.is_empty() && name != ".." && name != "." {
                        c.removals.push(uploads.join("schematics").join("embeds").join(name));
                    }
                }
            }
        }
        if !image_url.is_empty() {
            remove_upload(c, &image_url);
        }
    }

    let mut st = c.db.prepare_cached("SELECT id FROM game_sessions WHERE world_id = ?1").ok()?;
    let session_ids: Vec<i64> = st.query_map([wid], |r| r.get(0)).ok()?.filter_map(|r| r.ok()).collect();
    drop(st);
    for sid in session_ids {
        c.removals.push(uploads.join("live").join(sid.to_string()));
        c.removals.push(uploads.join("session_media").join(sid.to_string()));
    }

    for (table, col) in [
        ("audio_clips", "file_url"), ("video_clips", "file_url"), ("video_clips", "poster_url"),
        ("calendar_day_icons", "image_url"), ("page_docs", "file_url"), ("map_props", "file_url"),
    ] {
        let Ok(mut st) = c.db.prepare_cached(&format!("SELECT {col} FROM {table} WHERE world_id = ?1")) else { continue };
        let urls: Vec<String> = st.query_map([wid], |r| r.get::<_, Option<String>>(0)).ok()
            .map(|rows| rows.filter_map(|r| r.ok()).flatten().filter(|u| u.starts_with("/uploads/")).collect())
            .unwrap_or_default();
        drop(st);
        for url in urls {
            remove_upload(c, &url);
        }
    }

    let mut maps = vec![];
    let data_dir = c.cfg.db_path.parent()?.join("maps");
    if let Ok(entries) = std::fs::read_dir(&data_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(raw) = std::fs::read_to_string(&path).ok() else { continue };
            let Ok(data) = serde_json::from_str::<Value>(&raw) else { continue };
            if data.get("world_id").and_then(|v| v.as_i64()) == Some(wid) {
                if let Some(slug) = path.file_stem().and_then(|s| s.to_str()) {
                    maps.push(slug.to_string());
                }
            }
        }
    }
    let data_dir = c.cfg.db_path.parent()?.join("maps");
    let map_upload_dir = uploads.join("maps");
    for map_slug in maps {
        c.removals.push(data_dir.join(format!("{map_slug}.json")));
        c.db.execute("DELETE FROM map_overlays WHERE slug = ?1", [&map_slug]).ok()?;
        for ext in [".webp", ".jpg", ".jpeg", ".png", ".gif", ".avif"] {
            let path = map_upload_dir.join(format!("{map_slug}{ext}"));
            if path.exists() {
                c.removals.push(path);
            }
        }
    }

    let mut tables = vec![];
    let mut st = c.db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'").ok()?;
    let names: Vec<String> = st.query_map([], |r| r.get(0)).ok()?.filter_map(|r| r.ok()).collect();
    drop(st);
    for table in names {
        let mut qt = c.db.prepare_cached(&format!("PRAGMA table_info({table})")).ok()?;
        let has_world = qt.query_map([], |r| r.get::<_, String>(1)).ok()
            .map(|rows| rows.filter_map(|r| r.ok()).any(|c| c == "world_id"))
            .unwrap_or(false);
        drop(qt);
        if has_world {
            tables.push(table);
        }
    }
    for table in tables {
        c.db.execute(&format!("DELETE FROM main.{table} WHERE world_id = ?1"), [wid]).ok()?;
    }

    c.db.execute("DELETE FROM main.worlds WHERE id = ?1", [wid]).ok()?;
    let mut r = redirect("/worlds")?;
    r.headers_mut().append(header::SET_COOKIE, "active_world=; Max-Age=0; Path=/; SameSite=lax".parse().ok()?);
    if slug.is_empty() {
        return Some(r);
    }
    Some(r)
}

/// A world's slug from its name, ASCII only: "My World" -> "my-world", "Мой мир" -> "moy-mir", a name with no ASCII form (CJK, Arabic) -> "world-<code>"
/// where the code is stable for that name (the same name always gets the same slug).
fn world_slug_base(name: &str) -> String {
    let slug: String = crate::textfold::ascii_fold(name).split_whitespace().collect::<Vec<_>>().join("-").replace('&', "and").chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-').collect();
    let slug = slug.trim_matches('-').to_string();
    if !slug.is_empty() {
        return slug;
    }
    // FNV-1a: stable across runs (std's hasher is not)
    let mut h: u32 = 0x811c9dc5;
    for b in name.trim().bytes() {
        h = (h ^ b as u32).wrapping_mul(0x01000193);
    }
    format!("world-{:06x}", h & 0xff_ffff)
}

/// `world_slug_base`, made unique among the worlds ("-2", "-3" ...).
fn world_slug(db: &Connection, name: &str) -> String {
    let base = world_slug_base(name);
    let (mut slug, mut n) = (base.clone(), 2);
    while db.query_row("SELECT COUNT(*) FROM worlds WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0 {
        slug = format!("{base}-{n}");
        n += 1;
    }
    slug
}

fn world_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let name = f.get("name")?.to_string();
    if name.trim().is_empty() {
        return None;
    }
    // the slug is ASCII (it goes in URLs and a cookie): a name in another script is transliterated, or gets a short stable code
    let slug = world_slug(&c.db, &name);
    let description = f.get("description").unwrap_or("");
    let accent = strip(f.get("accent").unwrap_or("#00f0ff"));
    let hex = regex::Regex::new(r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").ok()?;
    let accent = if hex.is_match(&accent) { accent } else { "#00f0ff".to_string() };
    let desc = if description.is_empty() { Sql::Null } else { s(description) };
    let wid = orm::insert(&c.db, "worlds", &[("name", s(&name)), ("slug", s(&slug)), ("description", desc), ("accent", s(&accent))])?;
    let preset = f.get("calendar_preset").unwrap_or("");
    if let Some(cfg) = nd_render::app::data().get("calendar_presets_world")?.as_array()?.iter().find(|p| p.get(0).and_then(|k| k.as_str()) == Some(preset)) {
        orm::insert(&c.db, "world_calendars", &[("world_id", Sql::Integer(wid)), ("config_json", s(cfg.get(1)?.as_str()?))])?;
    }
    let mut r = redirect("/worlds")?;
    r.headers_mut().insert(header::SET_COOKIE, format!("active_world={slug}; Max-Age=31536000; Path=/; SameSite=lax").parse().ok()?);
    Some(r)
}

/// A parsed overlay whose every `order` is an integer (a float is written by Python's repr: Python's)
fn overlay_plain(v: &Value) -> bool {
    v.get("sections").and_then(|x| x.as_object()).is_none_or(|m| m.values().all(|e| e.get("order").is_none_or(|o| o.is_i64())))
}

/// `POST /worlds/<id>/rules/overlay/suggest` (app/main.py `world_rules_overlay_suggest`): a starting tabs overlay from the rules text in the
/// editor (not the stored one) - one tab per top-level heading with every heading beneath it
fn rules_overlay_suggest(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use nd_render::rules;
    let f = c.form()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let md = nd_render::text::strip_legacy_anchors(&rules::strict_unescape(f.get("rules_md").unwrap_or(""))?);
    if strip(&md).is_empty() {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Markdown is empty — nothing to build tabs from"));
    }
    let sections = rules::split_sections_h23(&rules::render_rules_content(&md, true));
    let body: Vec<&Value> = sections.iter().filter(|s| s.get("id").and_then(|v| v.as_str()).is_some_and(|x| !x.is_empty())).collect();
    if body.is_empty() {
        return json_response(&json!({"tabs": []}));
    }
    let top = body.iter().filter_map(|s| s["level"].as_i64()).min()?;
    let mut tabs: Vec<Value> = vec![];
    for s in body {
        let id = s["id"].as_str()?;
        if tabs.is_empty() || s["level"].as_i64()? <= top {
            let title = s["title"].as_str().unwrap_or("");
            tabs.push(json!({"label": if title.is_empty() { id } else { title }, "sections": [id]}));
        } else {
            tabs.last_mut()?["sections"].as_array_mut()?.push(json!(id));
        }
    }
    json_response(&json!({"tabs": tabs}))
}


const OLLAMA_UNSLOTH: &str = "Upload-from-PC needs the Ollama backend. With Unsloth, add the GGUF via Studio's Model Hub instead.";

/// The Ollama upload routes on the Unsloth backend (app/ai.py `import_local_gguf_model`): the file is taken and dropped again, and the import the
/// page polls ends in Studio's advice - Ollama's blob push has no equivalent there. Anything else (a real Ollama) is Python's.
/// Where the gateway can put image LoRAs for Unsloth Studio: Studio's `loras/diffusion` folder as the gateway sees it (`UNSLOTH_LORA_DIR`, a shared mount of it).
pub(crate) fn lora_dir() -> Option<std::path::PathBuf> {
    let d = std::env::var("UNSLOTH_LORA_DIR").ok().map(|d| d.trim().to_string()).filter(|d| !d.is_empty())?;
    let p = std::path::PathBuf::from(d);
    (std::fs::create_dir_all(&p).is_ok() && p.is_dir()).then_some(p)
}

const LORA_NO_DIR: &str = "Uploading LoRAs needs the folder Unsloth Studio reads them from. Share Studio's loras/diffusion folder with this container and set UNSLOTH_LORA_DIR to where it is mounted here (for example /studio-loras). Or add a LoRA by its Hugging Face id instead.";

/// A file name Studio will list: letters, digits and . _ - only, .safetensors or .gguf; None = refused
fn lora_file_name(filename: &str) -> Option<String> {
    let base = filename.rsplit(['/', '\\']).next()?.trim();
    let (stem, ext) = base.rsplit_once('.')?;
    let ext = ext.to_lowercase();
    if ext != "safetensors" && ext != "gguf" {
        return None;
    }
    let clean: String = stem.chars().map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') { ch } else { '_' }).collect::<String>().trim_matches('.').chars().take(80).collect();
    (!clean.is_empty()).then(|| format!("{clean}.{ext}"))
}

/// The LoRA is in place: refuse a name that is taken, write the optional sidecar (family and default strength, so Studio can filter and preset it), answer with the id.
fn lora_place(dir: &std::path::Path, name: &str, family: &str, weight: &str, make: impl FnOnce(&std::path::Path) -> Option<()>) -> Option<Response<Body>> {
    let dest = dir.join(name);
    if dest.exists() {
        return Some(bad400("A LoRA with that name is already in Studio's folder: rename the file or remove the old one"));
    }
    make(&dest)?;
    let fam: String = family.trim().chars().filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')).take(40).collect();
    let w: f64 = weight.trim().parse().ok().filter(|w: &f64| (0.0..=2.0).contains(w)).unwrap_or(1.0);
    let stem = name.rsplit_once('.').map(|x| x.0).unwrap_or(name);
    if !fam.is_empty() && name.ends_with(".safetensors") {
        let _ = std::fs::write(dir.join(format!("{stem}.json")), json!({"kind": "diffusion-lora", "family": fam, "weight_default": w}).to_string());
    }
    json_response(&json!({"ok": true, "id": stem, "file": name, "family": fam, "weight_default": w}))
}

fn lora_direct(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let Some(dir) = lora_dir() else { return Some(bad400(LORA_NO_DIR)) };
    let up = c.upload.as_ref()?;
    if up.files.len() != 1 || up.files[0].name != "file" {
        return None;
    }
    let Some(name) = lora_file_name(&up.files[0].filename) else { return Some(bad400("Only .safetensors or .gguf LoRA files are supported")) };
    if up.files[0].len as i64 > env_bytes("MAX_LORA_UPLOAD_BYTES", 4 * 1024 * 1024 * 1024)? {
        return Some(bad400("That LoRA file is larger than this server accepts"));
    }
    let (family, weight) = (up.form.get("family").unwrap_or("").to_string(), up.form.get("weight_default").unwrap_or("").to_string());
    let part = up.files[0].clone();
    lora_place(&dir, &name, &family, &weight, |dest| c.upload.as_ref()?.copy_part(&part, dest))
}

fn lora_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    if lora_dir().is_none() {
        return Some(bad400(LORA_NO_DIR));
    }
    let cap = env_bytes("MAX_LORA_UPLOAD_BYTES", 4 * 1024 * 1024 * 1024)?;
    save_chunk_in(c, "lora_uploads", cap)
}

fn lora_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let Some(dir) = lora_dir() else { return Some(bad400(LORA_NO_DIR)) };
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename")?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let (family, weight) = (f.get("family").unwrap_or("").to_string(), f.get("weight_default").unwrap_or("").to_string());
    let Some(name) = lora_file_name(&filename) else { return Some(bad400("Only .safetensors or .gguf LoRA files are supported")) };
    let (cdir, parts, size) = chunk_parts(c, "lora_uploads", &id, total)?;
    if size as i64 > env_bytes("MAX_LORA_UPLOAD_BYTES", 4 * 1024 * 1024 * 1024)? {
        return Some(bad400("That LoRA file is larger than this server accepts"));
    }
    let resp = lora_place(&dir, &name, &family, &weight, |dest| reassemble(&parts, dest));
    c.removals.push(cdir);
    resp
}

fn ollama_gate(c: &Ctx) -> Option<()> {
    (c.p.is_gm).then_some(())
}

fn ollama_import_start(cfg: &Config, gguf: std::path::PathBuf, name: String) -> Option<Response<Body>> {
    if py_strip_pub(&name).is_empty() {
        let id: String = (0..16).map(|_| format!("{:02x}", rand::random::<u8>())).collect();
        crate::knowledge::imports().lock().ok()?.insert(id.clone(), json!({"error": "No model name given"}));
        return json_response(&json!({"import_id": id, "status": "queued"}));
    }
    let key = std::env::var("UNSLOTH_API_KEY").unwrap_or_default();
    let has_key = !key.is_empty() || {
        let db = crate::writes::open(cfg)?;
        db.query_row("SELECT llm_api_key FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get::<_, Option<String>>(0)).ok().flatten().is_some_and(|k| !k.trim().is_empty())
    };
    if has_key {
        let id: String = (0..16).map(|_| format!("{:02x}", rand::random::<u8>())).collect();
        crate::knowledge::imports().lock().ok()?.insert(id.clone(), json!({"error": OLLAMA_UNSLOTH}));
        return json_response(&json!({"import_id": id, "status": "queued"}));
    }
    let id = crate::knowledge::start_ollama_gguf_import(std::sync::Arc::new(cfg.clone()), gguf, name);
    json_response(&json!({"import_id": id, "status": "queued"}))
}

fn ollama_direct(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let up = c.upload.as_ref()?;
    if up.form.0.iter().any(|(k, _)| k != "model_name") || !up.form.has("model_name") || up.files.len() != 1 || up.files[0].name != "file" {
        return None;
    }
    let name = up.form.get("model_name").unwrap_or("").to_string();
    let file = up.files[0].filename.clone();
    if py_suffix_lower(&file)? != ".gguf" {
        return Some(bad400("Only .gguf files are supported"));
    }
    if up.files[0].len as i64 > env_bytes("MAX_MODEL_UPLOAD_BYTES", 80 * 1024 * 1024 * 1024)? {
        return None;
    }
    let target = uploads_root(c)?.join("ollama_models");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(format!("{}.gguf", rand::random::<u64>()));
    c.upload.as_ref()?.copy_part(&up.files[0], &dest)?;
    ollama_import_start(c.cfg, dest, name)
}

fn ollama_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let cap = env_bytes("MAX_MODEL_UPLOAD_BYTES", 80 * 1024 * 1024 * 1024)?;
    save_chunk_in(c, "ollama_models", cap)
}

fn ollama_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    ollama_gate(c)?;
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename")?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let model = f.get("model_name")?.to_string();
    if py_suffix_lower(&filename)? != ".gguf" {
        return Some(bad400("Only .gguf files are supported"));
    }
    // Python validates missing/incomplete chunks before backend-specific handling.
    let (dir, parts, size) = chunk_parts(c, "ollama_models", &id, total)?;
    if size as i64 > env_bytes("MAX_MODEL_UPLOAD_BYTES", 80 * 1024 * 1024 * 1024)? {
        return None;
    }
    let key = std::env::var("UNSLOTH_API_KEY").unwrap_or_default();
    let has_key = !key.is_empty() || {
        let db = crate::writes::open(c.cfg)?;
        db.query_row("SELECT llm_api_key FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get::<_, Option<String>>(0)).ok().flatten().is_some_and(|k| !k.trim().is_empty())
    };
    if has_key {
        let id: String = (0..16).map(|_| format!("{:02x}", rand::random::<u8>())).collect();
        crate::knowledge::imports().lock().ok()?.insert(id.clone(), json!({"error": OLLAMA_UNSLOTH}));
        c.removals.clear();
        return json_response(&json!({"import_id": id, "status": "queued"}));
    }
    let target = uploads_root(c)?.join("ollama_models");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(format!("{}.gguf", rand::random::<u64>()));
    let id = crate::knowledge::start_ollama_gguf_reassembly(
        std::sync::Arc::new(c.cfg.clone()),
        parts,
        dest,
        model,
    );
    c.removals.push(dir);
    json_response(&json!({"import_id": id, "status": "queued"}))
}

fn rules_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    let raw = strip(f.get("rules_json").unwrap_or(""));
    let rules_json = if raw.is_empty() {
        Sql::Null
    } else {
        // an overlay that does not validate is a 400 carrying the exact fault, so the GM sees the mistake while saving
        match nd_render::rules::overlay_error(Some(&raw), crate::config::python_free()) {
            Ok(None) => {}
            Ok(Some(why)) => return Some(bad400(&format!("rules_json: {why}"))),
            Err(()) => return None,
        }
        nd_render::rules::parse_overlay(Some(&raw)).ok()??;
        s(&raw)
    };
    let md = strip(f.get("rules_md").unwrap_or(""));
    orm::update(&c.db, "worlds", ids[0], &[("rules_json", rules_json), ("rules_md", if md.is_empty() { Sql::Null } else { s(&md) })])?;
    redirect("/rules")
}

fn rules_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if content_type(c.headers) != "multipart/form-data" {
        return None;
    }
    let (f, files) = parse_multipart(c.headers, c.body)?;
    if f.has("file") {
        return None;
    }
    let file = files.iter().rev().find(|p| p.name == "file")?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", ids[0])?;
    if file.data.len() as i64 > env_bytes("MAX_UPLOAD_BYTES", 20 * 1024 * 1024)? {
        return None;
    }
    let text = std::str::from_utf8(&file.data).ok().filter(|t| !t.starts_with('\u{feff}'))?;
    let Value::Object(payload) = serde_json::from_str::<Value>(text).ok()? else { return None };
    let md = strip(&theme_text(payload.get("rules_md")).ok()?);
    let overlay = if payload.contains_key("sections") || payload.contains_key("tabs") {
        Some(Value::Object(payload.clone()))
    } else {
        payload.get("rules_json").filter(|v| v.is_object()).cloned()
    };
    if md.is_empty() && overlay.is_none() {
        return None;
    }
    let mut set: Vec<(&str, Sql)> = vec![];
    if !md.is_empty() {
        set.push(("rules_md", s(&md)));
    }
    if let Some(o) = overlay {
        let parsed = nd_render::rules::parse_overlay(Some(&o.to_string())).ok()??;
        if !overlay_plain(&parsed) {
            return None;
        }
        set.push(("rules_json", s(&nd_render::py_dumps(&parsed))));
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect("/rules")
}

// ── custom kinds and nav menus (app/routers/kinds_admin.py, nav_menus_admin.py) ──

/// `re.sub(r"[^a-z0-9]+", "_", label.strip().lower()).strip("_")`, `or fallback`, first 24 characters
fn underscore_slug(label: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for ch in strip(label).to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            gap = false;
        } else if !gap {
            out.push('_');
            gap = true;
        }
    }
    let t = out.trim_matches('_');
    take_chars(if t.is_empty() { fallback } else { t }, 24)
}

/// `datetime.now(timezone.utc).isoformat()`
fn utc_isoformat() -> String {
    let st = orm::now_stamp().replacen(' ', "T", 1);
    let st = st.strip_suffix(".000000").map(str::to_string).unwrap_or(st);
    format!("{st}+00:00")
}

/// A form field read with `str(form.get(name, default))`
fn form_str<'a>(f: &'a Form, name: &str, default: &'a str) -> &'a str {
    f.get(name).unwrap_or(default)
}

fn world_row(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    row(&c.db, "SELECT * FROM worlds WHERE id = ?1", id)
}

fn kinds_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let w = world_row(c, ids[0])?;
    let label = take_chars(&strip(form_str(&f, "label", "")), 40);
    let mut kinds = crate::idpages::load_custom_kinds(&w);
    if label.is_empty() || kinds.len() >= 25 {
        return None; // Python's 400
    }
    let base = format!("custom_{}", underscore_slug(&label, "kind"));
    let taken = |id: &str| kinds.iter().any(|k| k.get("id").and_then(|v| v.as_str()) == Some(id));
    let mut kid = base.clone();
    let mut n = 2;
    while taken(&kid) {
        kid = format!("{base}_{n}");
        n += 1;
    }
    let icon = take_chars(&strip(form_str(&f, "icon", "")), 8);
    let icon = if icon.is_empty() { "🏷".to_string() } else { icon };
    let mut subtypes: Vec<String> = vec![];
    let raw = form_str(&f, "subtypes", "");
    if !raw.is_empty() {
        for part in raw.split(',') {
            let part = take_chars(&strip(part), 40);
            if !part.is_empty() && !subtypes.contains(&part) {
                subtypes.push(part);
            }
            if subtypes.len() >= 20 {
                break;
            }
        }
    }
    kinds.push(json!({"id": kid, "label": label, "icon": icon, "subtypes": subtypes, "created_at": utc_isoformat()}));
    orm::update(&c.db, "worlds", ids[0], &[("custom_kinds_json", s(&nd_render::py_dumps(&Value::Array(kinds))))])?;
    redirect(&format!("/worlds/{}/kinds/edit", ids[0]))
}

/// `str(v)` of a posted kind field: a string, or the default when missing; anything else (Python's repr) is not ported
fn posted_str(item: &Map<String, Value>, key: &str) -> Option<String> {
    match item.get(key) {
        None => Some(String::new()),
        Some(Value::String(t)) => Some(t.clone()),
        Some(_) => None,
    }
}

fn kinds_save(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let w = world_row(c, ids[0])?;
    let raw = form_str(&f, "custom_kinds_json", "[]");
    let raw = if raw.is_empty() { "[]" } else { raw };
    let posted = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        Ok(_) => vec![],
        // text serde refuses may be JSON to Python (NaN, Infinity): Python's
        Err(_) => return None,
    };
    let stored = crate::idpages::load_custom_kinds(&w);
    let mut out = vec![];
    let mut seen: Vec<String> = vec![];
    for item in posted.iter().take(25) {
        let Some(item) = item.as_object() else { continue };
        let kid = match item.get("id") {
            Some(Value::String(k)) => k.clone(),
            Some(Value::Array(_)) | Some(Value::Object(_)) => return None, // unhashable: Python's 500
            _ => continue,
        };
        let Some(original) = stored.iter().find(|k| k.get("id").and_then(|v| v.as_str()) == Some(kid.as_str())) else { continue };
        if seen.contains(&kid) {
            continue;
        }
        seen.push(kid.clone());
        let label = take_chars(&strip(&posted_str(item, "label")?), 40);
        let label = if label.is_empty() { original.get("label")?.clone() } else { Value::String(label) };
        let icon = take_chars(&strip(&posted_str(item, "icon")?), 8);
        let icon = if icon.is_empty() { "🏷".to_string() } else { icon };
        let subtypes = match item.get("subtypes") {
            Some(Value::Array(a)) => {
                let mut v = vec![];
                for x in a {
                    let t = strip(x.as_str()?);
                    if !t.is_empty() {
                        v.push(Value::String(take_chars(&t, 40)));
                    }
                }
                v.truncate(20);
                Value::Array(v)
            }
            _ => original.get("subtypes")?.clone(),
        };
        out.push(json!({"id": kid, "label": label, "icon": icon, "subtypes": subtypes, "created_at": original.get("created_at")?}));
    }
    orm::update(&c.db, "worlds", ids[0], &[("custom_kinds_json", s(&nd_render::py_dumps(&Value::Array(out))))])?;
    redirect(&format!("/worlds/{}/kinds/edit?saved=1", ids[0]))
}

fn kinds_delete(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (wid, kid) = key.split_once('/')?;
    let wid: i64 = wid.parse().ok()?;
    let w = world_row(c, wid)?;
    let kinds = crate::idpages::load_custom_kinds(&w);
    if !kinds.iter().any(|k| k.get("id").and_then(|v| v.as_str()) == Some(kid)) {
        return None;
    }
    let in_use: i64 = c.db.query_row("SELECT COUNT(*) FROM entities WHERE world_id = ?1 AND kind = ?2", rusqlite::params![wid, kid], |r| r.get(0)).ok()?;
    if in_use > 0 {
        return None;
    }
    let rest: Vec<Value> = kinds.into_iter().filter(|k| k.get("id").and_then(|v| v.as_str()) != Some(kid)).collect();
    orm::update(&c.db, "worlds", wid, &[("custom_kinds_json", s(&nd_render::py_dumps(&Value::Array(rest))))])?;
    redirect(&format!("/worlds/{wid}/kinds/edit"))
}

/// `deps.sanitize_section_access`: every section id of the world with both roles' levels (Python walks a set: its key order varies
/// from one process to the next, so the order here is the sorted one)
fn sanitize_section_access(raw: &str, w: &Map<String, Value>) -> Option<String> {
    let data = if raw.is_empty() {
        Map::new()
    } else {
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(o)) => o,
            Ok(_) => Map::new(),
            Err(_) => return None,
        }
    };
    let kinds = nd_perm::sections::effective_kinds(w.get("custom_kinds_json").and_then(|v| v.as_str()))?;
    let mut sids: Vec<String> = nd_perm::sections::SECTION_PERMISSION_IDS.iter().map(|x| x.to_string()).collect();
    sids.extend(kinds.iter().map(|k| format!("kind_{k}")));
    sids.sort();
    sids.dedup();
    let mut out = Map::new();
    for sid in sids {
        let entry = data.get(&sid).and_then(|e| e.as_object());
        let mut levels = Map::new();
        for role in ["player", "assistant"] {
            let val = match entry.and_then(|e| e.get(role)).and_then(|v| v.as_str()) {
                Some("read") => "read",
                Some("edit") => "edit",
                _ => "none",
            };
            levels.insert(role.into(), json!(nd_perm::sections::floor(&sid, role, val)));
        }
        out.insert(sid, Value::Object(levels));
    }
    Some(nd_render::py_dumps(&Value::Object(out)))
}

fn nav_menus_save(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let w = world_row(c, ids[0])?;
    let catalog = nd_render::app::build_catalog(Some(&w))?;
    let known = |id: &str| catalog.iter().any(|it| it.get("id").and_then(|v| v.as_str()) == Some(id));
    let raw = form_str(&f, "nav_menus_json", "[]");
    let raw = if raw.is_empty() { "[]" } else { raw };
    let data = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        Ok(_) => vec![],
        Err(_) => return None,
    };
    let mut out = vec![];
    let mut seen_ids: Vec<String> = vec![];
    let mut seen_items: Vec<String> = vec![];
    for m in data.iter().take(12) {
        let Some(m) = m.as_object() else { continue };
        let label = take_chars(&strip(&posted_str(m, "label")?), 40);
        if label.is_empty() {
            continue;
        }
        let icon = take_chars(&strip(&posted_str(m, "icon")?), 8);
        let icon = if icon.is_empty() { "🗂".to_string() } else { icon };
        let mid = match m.get("id") {
            Some(Value::String(x)) if !x.is_empty() && !seen_ids.contains(x) => x.clone(),
            _ => {
                let base = format!("menu_{}", underscore_slug(&label, "menu"));
                let (mut mid, mut n) = (base.clone(), 2);
                while seen_ids.contains(&mid) {
                    mid = format!("{base}_{n}");
                    n += 1;
                }
                mid
            }
        };
        seen_ids.push(mid.clone());
        let mut items = vec![];
        if let Some(Value::Array(raw_items)) = m.get("item_ids") {
            for iid in raw_items {
                if let Value::String(iid) = iid {
                    if known(iid) && !seen_items.contains(iid) {
                        items.push(json!(iid));
                        seen_items.push(iid.clone());
                    }
                }
            }
        }
        out.push(json!({"id": mid, "label": label, "icon": icon, "item_ids": items}));
    }
    let mut set: Vec<(&str, Sql)> = vec![("nav_menus_json", s(&nd_render::py_dumps(&Value::Array(out))))];
    if f.has("section_access_json") {
        set.push(("section_access_json", s(&sanitize_section_access(form_str(&f, "section_access_json", "{}"), &w)?)));
    }
    orm::update(&c.db, "worlds", ids[0], &set)?;
    redirect("/settings?tab=navigation")
}

// ── AI instructions (app/routers/ai_instructions.py): stored settings, no AI call ──

fn ai_instruction_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if content_type(c.headers) != "multipart/form-data" {
        return None;
    }
    let (f, files) = parse_multipart(c.headers, c.body)?;
    if f.has("file") || c.world_id()? != ids[0] {
        return None;
    }
    let file = files.iter().rev().find(|p| p.name == "file")?;
    let ext = py_suffix_lower(&file.filename)?;
    if ![".md", ".markdown", ".txt"].contains(&ext.as_str()) || file.data.len() > 200 * 1024 {
        return None; // Python's 400 / 413
    }
    let content = strip(&String::from_utf8_lossy(&file.data));
    if !content.is_empty() {
        let title = strip(f.get("title").unwrap_or(""));
        let title = if !title.is_empty() {
            title
        } else {
            let (stem, _) = py_path_parts(&file.filename)?;
            if stem.is_empty() { "Untitled".to_string() } else { stem }
        };
        orm::insert(&c.db, "ai_instructions", &[("world_id", Sql::Integer(ids[0])), ("title", s(&title)), ("content", s(&content)),
            ("enabled", Sql::Integer(1)), ("applies_to_players", Sql::Integer(flag_param(&f, "applies_to_players")))])?;
    }
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

fn ai_instruction_flip(c: &mut Ctx, ids: &[i64], col: &str) -> Option<Response<Body>> {
    if let Some(r) = row(&c.db, "SELECT * FROM ai_instructions WHERE id = ?1", ids[1]) {
        if r.get("world_id").and_then(|v| v.as_i64()) == Some(ids[0]) {
            let on = py_truthy(r.get(col));
            orm::update(&c.db, "ai_instructions", ids[1], &[(col, Sql::Integer(!on as i64))])?;
        }
    }
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

fn ai_instruction_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    ai_instruction_flip(c, ids, "enabled")
}

fn ai_instruction_toggle_players(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    ai_instruction_flip(c, ids, "applies_to_players")
}

fn ai_instruction_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    c.db.execute("DELETE FROM ai_instructions WHERE id = ?1 AND world_id = ?2", [ids[1], ids[0]]).ok()?;
    redirect(&format!("/worlds/{}/edit", ids[0]))
}

// ── the bundled race / profession catalogs (app/routers/races.py, professions.py `*_add_builtin`) ──

fn builtin(kind: &str) -> Option<&'static Vec<Value>> {
    nd_render::app::data().get(if kind == "race" { "builtin_races" } else { "builtin_professions" })?.as_array()
}

fn or_null(v: Option<&Value>) -> Sql {
    match v.and_then(|x| x.as_str()) {
        Some(t) if !t.is_empty() => s(t),
        _ => Sql::Null,
    }
}

/// The world's entity of this kind named like the catalog entry, adding it when missing: (entity id, added)
fn builtin_entity(c: &Ctx, wid: i64, kind: &str, e: &Value) -> Option<(i64, bool)> {
    let name = e.get("name")?.as_str()?;
    let found: Option<i64> = c.db.query_row("SELECT id FROM entities WHERE world_id = ?1 AND kind = ?2 AND name = ?3 ORDER BY id LIMIT 1",
        rusqlite::params![wid, kind, name], |r| r.get(0)).ok();
    if let Some(id) = found {
        return Some((id, false));
    }
    let id = orm::insert(&c.db, "entities", &[("world_id", Sql::Integer(wid)), ("kind", s(kind)), ("subtype", s(e.get("tier")?.as_str()?)),
        ("name", s(name)), ("summary", or_null(e.get("summary"))), ("body", or_null(e.get("raw"))), ("image_url", or_null(e.get("image_url")))])?;
    Some((id, true))
}

fn add_builtin(c: &mut Ctx, kind: &str) -> Option<Response<Body>> {
    let wid = c.world_id()?;
    let payload = c.json()?;
    let (slug, tier) = (payload.get("slug").and_then(|v| v.as_str())?, payload.get("tier").and_then(|v| v.as_str())?);
    let e = builtin(kind)?.iter().find(|e| e.get("slug").and_then(|v| v.as_str()) == Some(slug) && e.get("tier").and_then(|v| v.as_str()) == Some(tier))?;
    let (id, _) = builtin_entity(c, wid, kind, e)?;
    if kind != "race" {
        return json_response(&json!({"ok": true}));
    }
    let ent = row(&c.db, "SELECT * FROM entities WHERE id = ?1", id)?;
    let text = |k: &str| ent.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let tier = Some(text("subtype")).filter(|t| !t.is_empty()).unwrap_or_else(|| "standard".into());
    let body = text("body");
    // markdown2's HTML for the catalog text (scripts/gen_rust_data.py); a body edited since: Python's
    let body_html = if body.is_empty() { "" } else if Some(body.as_str()) == e.get("raw").and_then(|v| v.as_str()) { e.get("raw_html")?.as_str()? } else { return None };
    json_response(&json!({"ok": true, "entity": {"id": id, "name": text("name"), "tier": tier, "image_url": text("image_url"), "summary": text("summary"),
        "body_html": body_html}}))
}

fn add_all_builtin(c: &mut Ctx, kind: &str, back: &str) -> Option<Response<Body>> {
    let wid = c.world_id()?;
    let mut added = 0;
    for e in builtin(kind)? {
        added += builtin_entity(c, wid, kind, e)?.1 as i64;
    }
    redirect(&format!("{back}?added={added}"))
}

fn race_add_builtin(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    add_builtin(c, "race")
}

fn profession_add_builtin(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    add_builtin(c, "profession")
}

fn race_add_all_builtin(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    add_all_builtin(c, "race", "/races")
}

fn profession_add_all_builtin(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    add_all_builtin(c, "profession", "/professions")
}

// ── marking up the read view (app/main.py api_entity_markup / api_entity_send_to_player, crate::markup) ──

/// The world's player accounts (`_world_player_list` without the GMs): (id, display name), by name
fn world_players(c: &Ctx, wid: i64) -> Option<Vec<(i64, String)>> {
    let mut st = c.db.prepare_cached("SELECT u.id, u.display_name, u.is_gm FROM users u JOIN world_memberships m ON m.user_id = u.id WHERE m.world_id = ?1 ORDER BY u.display_name").ok()?;
    let rows = st.query_map([wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<i64>>(2)?))).ok()?;
    let mut out = vec![];
    for r in rows {
        let (id, name, gm) = r.ok()?;
        if gm.unwrap_or(0) == 0 {
            out.push((id, name.unwrap_or_default()));
        }
    }
    Some(out)
}

/// A pydantic `str` field: a string, or the default when missing (anything else is a 422: Python's)
fn body_str(b: &Map<String, Value>, k: &str, default: Option<&str>) -> Option<String> {
    json_str(b, k, default).map(str::to_string)
}

/// A pydantic `int` / `Optional[int]` field given as a JSON integer (strings, floats and booleans pydantic may coerce: Python's)
fn model_int(b: &Map<String, Value>, k: &str, default: Option<Option<i64>>) -> Option<Option<i64>> {
    match b.get(k) {
        None => default,
        Some(Value::Null) => default.filter(|d| d.is_none()),
        Some(Value::Number(n)) => n.as_i64().map(Some),
        _ => None,
    }
}

/// The marked-up field's text and where it lives: (source, note id for a note)
fn markup_source(c: &Ctx, e: &Map<String, Value>, field: &str, note_id: Option<i64>) -> Option<(String, Option<i64>)> {
    let text = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match field {
        "body" => Some((text("body"), None)),
        "summary" => Some((text("summary"), None)),
        "note" => {
            let n = row(&c.db, "SELECT * FROM entity_notes WHERE id = ?1", note_id.unwrap_or(0))?;
            if n.get("entity_id") != e.get("id") || py_truthy(n.get("content_is_html")) {
                return None;
            }
            Some((n.get("content").and_then(|v| v.as_str()).unwrap_or("").to_string(), n.get("id")?.as_i64()))
        }
        _ => None,
    }
}

fn entity_markup(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let field = body_str(&b, "field", None)?;
    let action = body_str(&b, "action", None)?;
    let note_id = model_int(&b, "note_id", Some(None))?;
    let index = model_int(&b, "index", Some(Some(0)))??;
    let [text, before, after, snippet, replacement, previous, expected] =
        ["text", "before", "after", "snippet", "replacement", "previous", "expected"].map(|k| body_str(&b, k, Some("")));
    let (text, before, after, snippet, replacement, previous, expected) = (text?, before?, after?, snippet?, replacement?, previous?, expected?);
    if !c.p.is_gm {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    let (source, note) = markup_source(c, &e, &field, note_id)?;
    if ![&source, &text, &before, &after, &snippet, &replacement].iter().all(|t| crate::markup::plain(t)) {
        return None;
    }
    if let Some(rest) = action.strip_prefix("for:") {
        if !rest.is_ascii() {
            return None;
        }
        let wanted: Vec<i64> = rest.split(|ch: char| !ch.is_ascii_digit()).filter(|x| !x.is_empty()).map(|x| x.parse::<i64>().ok()).collect::<Option<_>>()?;
        let players: Vec<i64> = world_players(c, c.world_id()?)?.into_iter().map(|(id, _)| id).collect();
        if wanted.is_empty() || !wanted.iter().all(|w| players.contains(w)) {
            return None;
        }
    }
    let out = if let Some(tag) = action.strip_prefix("unwrap:") {
        crate::markup::unwrap(&source, tag, index, &snippet)
    } else if action == "replace" {
        crate::markup::replace(&source, &text, &before, &after, &replacement)
    } else if action == "restore" {
        if source == expected { Ok(previous.clone()) } else { Err(crate::markup::MkErr::Refuse("This was edited since - open the editor to change it back.".into())) }
    } else if let Some(pct) = action.strip_prefix("imgsize:").filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        let pct = if pct.len() > 9 { 300 } else { pct.parse().ok()? };
        crate::markup::resize_image(&source, index, &snippet, pct)
    } else {
        crate::markup::wrap(&source, &text, &before, &after, &action)
    };
    // a refusal is Python's MarkupError: a 422 {"error": message}; Forward declines to Python
    let out = match out {
        Ok(out) => out,
        Err(crate::markup::MkErr::Forward) => return None,
        Err(crate::markup::MkErr::Refuse(msg)) => {
            return Response::builder()
                .status(StatusCode::UNPROCESSABLE_ENTITY)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-nd-served-by", "gateway")
                .body(Body::from(nd_render::py_dumps_compact(&json!({"error": msg}))))
                .ok();
        }
    };
    match note {
        Some(nid) => orm::update(&c.db, "entity_notes", nid, &[("content", s(&out))])?,
        None => orm::update(&c.db, "entities", ids[0], &[(if field == "body" { "body" } else { "summary" }, s(&out))])?,
    };
    let mut result = json!({"ok": true});
    if action != "restore" && source.chars().count() + out.chars().count() <= 200_000 {
        result["undo"] = json!({"previous": source, "expected": out});
    }
    json_response(&result)
}

fn entity_send_to_player(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let user_id = model_int(&b, "user_id", None)??;
    let field = body_str(&b, "field", Some("body"))?;
    let note_id = model_int(&b, "note_id", Some(None))?;
    let text = body_str(&b, "text", None)?;
    let [before, after, title] = ["before", "after", "title"].map(|k| body_str(&b, k, Some("")));
    let (before, after, title) = (before?, after?, title?);
    if !c.p.is_gm {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    let (source, _) = markup_source(c, &e, &field, note_id)?;
    if ![&source, &text, &before, &after].iter().all(|t| crate::markup::plain(t)) {
        return None;
    }
    let ranges = crate::markup::locate(&source, &text, &before, &after).ok()?;
    let src: Vec<char> = source.chars().collect();
    let mut kept = vec![];
    for (s0, e0) in ranges {
        let (a, z) = crate::markup::widen(&source, s0, e0).ok()?;
        if !crate::markup::inside(&source, a, "gmonly") {
            kept.push(src[a..z].iter().collect::<String>());
        }
    }
    let stripped = nd_perm::gmonly::strip_gm_only(&kept.join("\n\n"), None, nd_render::now_minute())?;
    let body = strip(&stripped);
    if body.is_empty() || body.chars().count() > 8000 {
        return None;
    }
    let wid = c.world_id()?;
    let (pid, pname) = world_players(c, wid)?.into_iter().find(|(id, _)| *id == user_id)?;
    let title = take_chars(&strip(&title), 200);
    let title = if title.is_empty() { format!("From {}", e.get("name").and_then(|v| v.as_str()).unwrap_or("")) } else { title };
    orm::insert(&c.db, "private_notes", &[("world_id", Sql::Integer(wid)), ("player_user_id", Sql::Integer(pid)), ("author_id", Sql::Integer(c.p.user_id)),
        ("title", s(&title)), ("content", s(&body))])?;
    json_response(&json!({"ok": true, "player": pname}))
}

// ── image maps (app/main.py map_rename / map_delete): JSON files next to the database ──

/// The map file and its data, when it belongs to the active world and the viewer may edit maps
fn own_map(c: &Ctx, slug: &str) -> Option<(std::path::PathBuf, Map<String, Value>)> {
    let jf = crate::maps::maps_dir(c.cfg)?.join(format!("{slug}.json"));
    let text = std::fs::read_to_string(&jf).ok()?;
    let Value::Object(data) = serde_json::from_str::<Value>(&text).ok()? else { return None };
    let owner = match data.get("world_id") {
        None => 1,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    if Some(owner) != c.world_id() || !c.can_edit_section("maps")? || !crate::grp::map_visible(&c.db, &data) {
        return None;
    }
    Some((jf, data))
}

/// `POST /api/maps/<slug>/overlay` (app/main.py `save_map_overlay`): the GM's own markers and regions on an image map, each list at most 500 long.
/// A body Python cannot read is its 500 (not ours); a map that is not this world's, or no edit right on maps, is Python's 404 / 403.
fn map_overlay_save(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    own_map(c, slug)?;
    if !plain_numbers(c.body) {
        return None;
    }
    let Value::Object(body) = c.json_value()? else { return None };
    let list = |k: &str| body.get(k).cloned().unwrap_or_else(|| json!([]));
    let (Value::Array(markers), Value::Array(regions)) = (list("custom_markers"), list("custom_regions")) else {
        return Some(bad400("custom_markers and custom_regions must be lists"));
    };
    if markers.len() > 500 || regions.len() > 500 {
        return Some(bad400("Too many markers/regions \u{2014} limit is 500 each"));
    }
    let (m_text, r_text) = (nd_render::py_dumps(&Value::Array(markers)), nd_render::py_dumps(&Value::Array(regions)));
    let existing: Option<i64> = c.db.query_row("SELECT id FROM map_overlays WHERE slug = ?1 ORDER BY id LIMIT 1", [slug], |r| r.get(0)).ok();
    match existing {
        Some(id) => {
            orm::update(&c.db, "map_overlays", id, &[("custom_markers_json", s(&m_text)), ("custom_regions_json", s(&r_text))])?;
        }
        None => {
            orm::insert(&c.db, "map_overlays", &[("slug", s(slug)), ("custom_markers_json", s(&m_text)), ("custom_regions_json", s(&r_text))])?;
        }
    }
    json_response(&json!({"ok": true}))
}

// ── the AI renamer's apply / undo (app/routers/media_rename.py, app/media_rename.py) ──

/// The sections the renamer works on, by kind
fn rename_section(kind: &str) -> Option<&'static str> {
    match kind {
        "audio" => Some("audio"),
        "video" => Some("video"),
        "image" => Some("images"),
        _ => None,
    }
}

/// `datetime.utcnow()` as the column text SQLAlchemy writes
fn utc_now() -> String {
    orm::now_stamp()
}

/// The session's view of `media_titles` while a rename batch runs. Python's session has autoflush off: a query sees the rows as they were when the request began
/// (an attribute changed earlier in the request shows, a delete or an added row does not), and everything is written at the end. A second added title for one URL
/// is a unique-constraint failure there (its 500), so that is `None` here and the request goes to Python.
#[derive(Default)]
struct TitleBook {
    loaded: std::collections::HashMap<String, (i64, String, bool, bool)>, // url -> (id, title, deleted, changed)
    adds: Vec<(String, String)>,
}

impl TitleBook {
    fn get(&mut self, db: &Connection, wid: i64, url: &str) -> Option<(i64, String)> {
        if !self.loaded.contains_key(url) {
            if let Ok((id, title)) = db.query_row("SELECT id, title FROM media_titles WHERE world_id = ?1 AND url = ?2 LIMIT 1", rusqlite::params![wid, url], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                self.loaded.insert(url.to_string(), (id, title, false, false));
            }
        }
        self.loaded.get(url).map(|t| (t.0, t.1.clone()))
    }
    fn delete(&mut self, url: &str) {
        if let Some(t) = self.loaded.get_mut(url) {
            t.2 = true;
        }
    }
    fn set(&mut self, url: &str, title: &str) {
        if let Some(t) = self.loaded.get_mut(url) {
            t.1 = title.to_string();
            t.3 = true;
        }
    }
    fn add(&mut self, url: &str, title: &str) -> Option<()> {
        if self.adds.iter().any(|a| a.0 == url) {
            return None;
        }
        self.adds.push((url.to_string(), title.to_string()));
        Some(())
    }
    fn commit(self, db: &Connection, wid: i64) -> Option<()> {
        for (url, title) in &self.adds {
            orm::insert(db, "media_titles", &[("world_id", Sql::Integer(wid)), ("url", s(url)), ("title", s(title))])?;
        }
        for (_, (id, title, deleted, changed)) in &self.loaded {
            if *deleted {
                db.execute("DELETE FROM media_titles WHERE id = ?1", [id]).ok()?;
            } else if *changed {
                orm::update(db, "media_titles", *id, &[("title", s(title)), ("updated_at", s(&utc_now()))])?;
            }
        }
        Some(())
    }
}

/// `POST /api/media-rename/apply` {renames:[{kind, id|url, name}], run_id?}: clips get the new name, an image a MediaTitle (an empty name clears it); every change is logged under
/// one batch id for undo. {batch_id, applied, skipped:[{ref, reason}]}
fn media_rename_apply(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    use crate::media_rename::{py_str, stored_name};
    let world = c.p.world.clone()?;
    let wid = world.get("id")?.as_i64()?;
    let body = match json_parse_refusal(c.body, "Send a JSON body.", Some("Send a JSON object."))? {
        Some(r) => return Some(r),
        None => c.json_value()?,
    };
    let Value::Object(body) = body else { return None };
    let renames = match body.get("renames") {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        _ => return Some(bad400("Nothing to rename.")),
    };
    for r in &renames {
        let kind = r.as_object().and_then(|o| o.get("kind")).and_then(|k| k.as_str());
        match kind.and_then(rename_section) {
            Some(section) => {
                if !c.can_edit_section(section)? {
                    return Some(crate::idpages::refusal(403));
                }
            }
            None => {
                if r.as_object().and_then(|o| o.get("kind")).is_some_and(|k| !k.is_string() && !k.is_null()) {
                    return None; // a kind that is not text: `kind not in SECTION` hashes it, Python's
                }
                return Some(crate::idpages::refusal(403));
            }
        }
    }
    if renames.len() > 500 {
        return Some(bad400("At most 500 renames at a time."));
    }
    let batch = format!("{:016x}", rand::random::<u64>());
    let user_id = c.p.user_id;
    let (mut applied, mut skipped) = (0i64, vec![]);
    let skip = |skipped: &mut Vec<Value>, r: &str, reason: &str| skipped.push(json!({"ref": r.chars().take(120).collect::<String>(), "reason": reason}));
    let mut known: Option<Vec<(String, String)>> = None; // {url: the name it shows now}
    let mut book = TitleBook::default();
    for entry in &renames {
        let Some(e) = entry.as_object() else {
            skip(&mut skipped, &py_str(entry), "Not a rename.");
            continue;
        };
        let name = match e.get("name") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
            Some(Value::String(s)) => stored_name(s),
            _ => return None,
        };
        let kind = e.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        match kind {
            "audio" | "video" => {
                let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
                let id = match e.get("id").map(py_int_value) {
                    Some(Ok(i)) => Some(i),
                    Some(Err(PyErr::Unsure)) => return None,
                    _ => None,
                };
                let row = id.and_then(|i| c.db.query_row(&format!("SELECT id, name FROM {table} WHERE id = ?1 AND world_id = ?2"), rusqlite::params![i, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok());
                let idtext = e.get("id").map(py_str).unwrap_or_else(|| "None".into());
                match row {
                    None => skip(&mut skipped, &format!("{kind} {idtext}"), "Not found in this world."),
                    Some((rid, _)) if name.is_empty() => skip(&mut skipped, &format!("{kind} {rid}"), "A name cannot be empty."),
                    Some((rid, old)) if old.as_deref() == Some(name.as_str()) => {
                        let _ = old;
                        skip(&mut skipped, &format!("{kind} {rid}"), "Already has that name.")
                    }
                    Some((rid, old)) => {
                        orm::insert(&c.db, "media_rename_log", &[("world_id", Sql::Integer(wid)), ("batch_id", s(&batch)), ("kind", s(kind)), ("ref_id", Sql::Integer(rid)),
                            ("old_name", s(old.as_deref().unwrap_or(""))), ("new_name", s(&name)), ("user_id", Sql::Integer(user_id))])?;
                        orm::update(&c.db, table, rid, &[("name", s(&name))])?;
                        applied += 1;
                    }
                }
            }
            "image" => {
                if known.is_none() {
                    known = Some(known_image_names(&c.db, wid)?);
                }
                let list = known.as_mut()?;
                let Some(url) = e.get("url").and_then(|u| u.as_str()).filter(|u| list.iter().any(|k| k.0 == *u)).map(str::to_string) else {
                    if e.get("url").is_some_and(|u| u.is_array() || u.is_object()) {
                        return None; // `url not in dict` hashes it
                    }
                    skip(&mut skipped, &e.get("url").map(py_str).unwrap_or_else(|| "None".into()), "Not an image of this world.");
                    continue;
                };
                let existing = book.get(&c.db, wid, &url);
                if name.is_empty() {
                    let Some((_, title)) = existing else {
                        skip(&mut skipped, &url, "It has no chosen title to clear.");
                        continue;
                    };
                    orm::insert(&c.db, "media_rename_log", &[("world_id", Sql::Integer(wid)), ("batch_id", s(&batch)), ("kind", s("image")), ("ref_url", s(&url)),
                        ("old_name", s(&title)), ("new_name", s("")), ("user_id", Sql::Integer(user_id))])?;
                    book.delete(&url);
                    applied += 1;
                    continue;
                }
                if list.iter().find(|k| k.0 == url).map(|k| k.1.as_str()) == Some(name.as_str()) {
                    skip(&mut skipped, &url, "Already has that name.");
                    continue;
                }
                orm::insert(&c.db, "media_rename_log", &[("world_id", Sql::Integer(wid)), ("batch_id", s(&batch)), ("kind", s("image")), ("ref_url", s(&url)),
                    ("old_name", s(existing.as_ref().map(|t| t.1.as_str()).unwrap_or(""))), ("new_name", s(&name)), ("user_id", Sql::Integer(user_id))])?;
                if let Some(k) = list.iter_mut().find(|k| k.0 == url) {
                    k.1 = name.clone();
                }
                match existing {
                    Some(_) => book.set(&url, &name),
                    None => book.add(&url, &name)?,
                }
                applied += 1;
            }
            _ => {
                let r = match (e.get("id").filter(|v| py_truthy(Some(v))), e.get("url")) {
                    (Some(v), _) => py_str(v),
                    (None, Some(u)) => py_str(u),
                    (None, None) => "None".into(),
                };
                skip(&mut skipped, &r, "Unknown kind.");
            }
        }
    }
    book.commit(&c.db, wid)?;
    // the proposals came from a background run: they are dealt with now
    if let Some(run_id) = body.get("run_id").filter(|v| !v.is_null()) {
        forget_rename_results(&c.db, wid, run_id, &renames)?;
    }
    json_response(&json!({"batch_id": batch, "applied": applied, "skipped": skipped}))
}

/// `all_world_image_urls`: [(url, the name it shows)] for every image in use or in an album, sorted by URL
fn known_image_names(db: &Connection, wid: i64) -> Option<Vec<(String, String)>> {
    let mut names: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for e in crate::gallery::discover(db, wid)? {
        let u = e.get("url")?.as_str()?.to_string();
        names.insert(u, match e.get("name") { Some(Value::String(s)) => s.clone(), _ => return None });
    }
    let overrides = crate::gallery::title_overrides(db, wid)?;
    let mut st = db.prepare_cached("SELECT image_urls_json FROM image_albums WHERE world_id = ?1").ok()?;
    let albums: Vec<Option<String>> = st.query_map([wid], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    for raw in albums {
        let urls = match serde_json::from_str::<Value>(raw.as_deref().filter(|r| !r.is_empty()).unwrap_or("[]")) { Ok(Value::Array(a)) => a, _ => vec![] };
        for u in urls {
            let Value::String(u) = u else { continue };
            if !names.contains_key(&u) {
                let name = match overrides.get(&u).filter(|v| py_truthy(Some(v))) {
                    Some(Value::String(t)) => t.clone(),
                    Some(_) => return None,
                    None => crate::gallery::display_name(&u, &[])?,
                };
                names.insert(u, name);
            }
        }
    }
    Some(names.into_iter().collect())
}

/// `forget_results`: drop dealt-with proposals from the run, and a finished run with nothing left to review. A missing / foreign / malformed id is ignored.
fn forget_rename_results(db: &Connection, wid: i64, run_id: &Value, refs: &[Value]) -> Option<()> {
    use crate::media_rename::py_str;
    let id = match py_int_value(run_id) {
        Ok(i) => i,
        Err(PyErr::Unsure) => return None,
        Err(_) => return Some(()),
    };
    let Some((rid, status, results)) = db.query_row("SELECT id, status, results_json FROM media_rename_runs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))).ok() else { return Some(()) };
    let key = |v: &Value| -> Option<String> {
        let o = v.as_object()?;
        let kind = o.get("kind").map(py_str).unwrap_or_else(|| "None".into());
        let which = if o.get("kind").and_then(|k| k.as_str()) == Some("image") { o.get("url") } else { o.get("id") };
        Some(format!("{kind}:{}", which.map(py_str).unwrap_or_else(|| "None".into())))
    };
    let gone: Vec<String> = refs.iter().filter_map(key).collect();
    let text = results.filter(|t| !t.is_empty()).unwrap_or_else(|| "[]".into());
    if !plain_numbers(text.as_bytes()) {
        return None;
    }
    let Ok(Value::Array(all)) = serde_json::from_str::<Value>(&text) else { return None };
    let mut kept = vec![];
    for r in all {
        match key(&r) {
            Some(k) if gone.contains(&k) => {}
            Some(_) => kept.push(r),
            None => return None, // `.get` on a non-dict: Python's own failure
        }
    }
    let in_progress = matches!(status.as_deref(), Some("pending" | "running"));
    if kept.is_empty() && !in_progress {
        db.execute("DELETE FROM media_rename_runs WHERE id = ?1", [rid]).ok()?;
    } else {
        orm::update(db, "media_rename_runs", rid, &[("results_json", s(&nd_render::py_dumps(&Value::Array(kept))))])?;
    }
    Some(())
}

/// `POST /api/media-rename/undo` {batch_id}: put a batch back; items renamed again since are left and listed
fn media_rename_undo(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let world = c.p.world.clone()?;
    let wid = world.get("id")?.as_i64()?;
    let mut any = false;
    for section in ["audio", "video", "images"] {
        any |= c.can_edit_section(section)?;
    }
    if !any {
        return Some(crate::idpages::refusal(403));
    }
    let body = match json_parse_refusal(c.body, "Send a JSON body.", Some("Send a JSON object."))? {
        Some(r) => return Some(r),
        None => c.json_value()?,
    };
    let Value::Object(body) = body else { return None };
    let batch = match body.get("batch_id") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    if batch.is_empty() {
        return Some(bad400("Say which batch to undo."));
    }
    let mut st = c.db.prepare_cached("SELECT id, kind, ref_id, ref_url, old_name, new_name FROM media_rename_log WHERE world_id = ?1 AND batch_id = ?2 AND undone_at IS NULL").ok()?;
    type LogRow = (i64, String, Option<i64>, Option<String>, Option<String>, Option<String>);
    let logs: Vec<LogRow> = st.query_map(rusqlite::params![wid, batch], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).ok()?.collect::<Result<_, _>>().ok()?;
    drop(st);
    let (mut restored, mut skipped) = (0i64, vec![]);
    let mut book = TitleBook::default();
    for (lid, kind, ref_id, ref_url, old, new) in logs {
        if kind == "audio" || kind == "video" {
            let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
            let row = c.db.query_row(&format!("SELECT id, name FROM {table} WHERE id = ?1 AND world_id = ?2"), rusqlite::params![ref_id, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok();
            match row {
                Some((rid, name)) if name == new => {
                    orm::update(&c.db, table, rid, &[("name", s(old.as_deref().unwrap_or("")))])?;
                    restored += 1;
                }
                other => skipped.push(json!({"ref": format!("{kind} {}", ref_id.map(|i| i.to_string()).unwrap_or_else(|| "None".into())),
                    "reason": if other.is_some() { "It was renamed again since." } else { "It no longer exists." }})),
            }
        } else {
            let url = ref_url.clone().unwrap_or_default();
            let title = if ref_url.is_some() { book.get(&c.db, wid, &url) } else { None };
            let current = title.as_ref().map(|t| t.1.clone()).unwrap_or_default();
            if Some(current.as_str()) == new.as_deref() {
                match (old.as_deref().filter(|o| !o.is_empty()), title) {
                    (Some(o), Some(_)) => book.set(&url, o),
                    (Some(o), None) => book.add(ref_url.as_deref()?, o)?,
                    (None, Some(_)) => book.delete(&url),
                    (None, None) => {}
                }
                restored += 1;
            } else {
                skipped.push(json!({"ref": ref_url.clone().unwrap_or_else(|| "None".into()), "reason": "It was renamed again since."}));
            }
        }
        orm::update(&c.db, "media_rename_log", lid, &[("undone_at", s(&utc_now()))])?;
    }
    book.commit(&c.db, wid)?;
    json_response(&json!({"restored": restored, "skipped": skipped}))
}

fn map_rename(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let name = strip(f.get("name")?);
    let (jf, mut data) = own_map(c, slug)?;
    if name.is_empty() {
        return None;
    }
    data.insert("name".into(), Value::String(name));
    std::fs::write(&jf, nd_render::py_dumps(&Value::Object(data))).ok()?;
    redirect("/maps")
}

/// Where `back` sends the GM after a folder change (app/main.py `_back_to_folder`): `/maps?folder=<quote(f)>` or `/maps`
fn back_to_folder(back: &str) -> Option<Response<Body>> {
    let f = crate::map_folders::norm(back);
    if f.is_empty() {
        return redirect("/maps");
    }
    let mut q = String::new();
    for b in f.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            q.push(b as char);
        } else {
            q.push_str(&format!("%{b:02X}"));
        }
    }
    redirect(&format!("/maps?folder={q}"))
}

/// `POST /maps/<slug>/folder` (app/main.py `map_set_folder`): file an image map in a folder (blank = the top level)
fn map_set_folder(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let (folder, back) = (f.get("folder").unwrap_or("").to_string(), f.get("back").unwrap_or("").to_string());
    let (jf, mut data) = own_map(c, slug)?;
    let new = crate::map_folders::norm(&folder);
    if new.is_empty() {
        data.remove("folder");
    } else {
        data.insert("folder".into(), Value::String(new));
    }
    std::fs::write(&jf, nd_render::py_dumps(&Value::Object(data))).ok()?;
    back_to_folder(&back)
}

/// `POST /maps/schematic/<slug>/folder` (app/main.py `schematic_set_folder`)
fn sc_set_folder(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let (folder, back) = (f.get("folder").unwrap_or("").to_string(), f.get("back").unwrap_or("").to_string());
    let sc = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok()?;
    if sc.get("world_id")?.as_i64() != c.world_id() || !c.can_edit_section("maps")? {
        return None;
    }
    let new = crate::map_folders::norm(&folder);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("folder", if new.is_empty() { Sql::Null } else { s(&new) })])?;
    back_to_folder(&back)
}

/// `POST /map-folders/rename` (app/main.py `map_folder_rename`): every map and schematic under folder `old` follows it to `new`
fn map_folder_rename(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("maps")? {
        return None;
    }
    let old = crate::map_folders::norm(f.get("old").unwrap_or(""));
    let new = crate::map_folders::norm(f.get("new").unwrap_or(""));
    if old.is_empty() || new == old || new.starts_with(&format!("{old}/")) {
        return None; // the 400s: Python's
    }
    for (slug, mut data) in crate::maps::world_maps(&c.db, c.cfg, wid)? {
        let cur = data.get("folder").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(to) = crate::map_folders::moved(cur, &old, &new) {
            if to.is_empty() {
                data.remove("folder");
            } else {
                data.insert("folder".into(), Value::String(to));
            }
            let jf = crate::maps::maps_dir(c.cfg)?.join(format!("{slug}.json"));
            std::fs::write(&jf, nd_render::py_dumps(&Value::Object(data))).ok()?;
        }
    }
    let mut st = c.db.prepare_cached("SELECT id, folder FROM schematics WHERE world_id = ?1").ok()?;
    let rows: Vec<(i64, Option<String>)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    drop(st);
    for (id, cur) in rows {
        if let Some(to) = crate::map_folders::moved(cur.as_deref().unwrap_or(""), &old, &new) {
            orm::update(&c.db, "schematics", id, &[("folder", if to.is_empty() { Sql::Null } else { s(&to) })])?;
        }
    }
    back_to_folder(&new)
}

fn map_delete(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (jf, _) = own_map(c, slug)?;
    c.db.execute("DELETE FROM cartographer_links WHERE world_id = ?1 AND kind = 'map' AND slug = ?2",
        rusqlite::params![c.world_id()?, slug]).ok()?;
    let _ = c.db.execute("DELETE FROM entity_map_links WHERE world_id = ?1 AND kind = 'map' AND ref = ?2", rusqlite::params![c.world_id()?, slug]);
    c.db.execute("DELETE FROM map_overlays WHERE id = (SELECT id FROM map_overlays WHERE slug = ?1 ORDER BY id LIMIT 1)", [slug]).ok()?;
    c.removals.push(jf);
    let dir = c.cfg.db_path.parent()?.join("uploads").join("maps");
    for ext in [".webp", ".jpg", ".jpeg", ".png", ".gif", ".avif"] {
        let img = dir.join(format!("{slug}{ext}"));
        if img.exists() {
            c.removals.push(img);
        }
    }
    redirect("/maps")
}

/// `/maps/<slug>/upload`: the slug
fn map_upload_slug(path: &str) -> Option<String> {
    let slug = path.strip_prefix("/maps/")?.strip_suffix("/upload")?;
    (!slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| slug.to_string())
}

const MAP_EXTS: [&str; 6] = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".avif"];

fn map_uploads(c: &Ctx) -> Option<std::path::PathBuf> {
    let dir = c.cfg.db_path.parent()?.join("uploads").join("maps");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// A FastAPI `int` form field: missing / empty -> the default; plain digits -> the number; anything else (pydantic's own reading): Python's
fn form_plain_int(f: &Form, k: &str, default: i64) -> Option<i64> {
    match f.get(k).filter(|v| !v.is_empty()) {
        None => Some(default),
        Some(v) => {
            let body = v.strip_prefix('-').unwrap_or(v);
            if body.is_empty() || body.len() > 15 || !body.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            v.parse().ok()
        }
    }
}

fn map_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let (f, file) = form_and_file(c, "image_file")?;
    let name = f.get("name").filter(|n| !n.is_empty())?.to_string();
    let (width, height) = (form_plain_int(&f, "width", 3072)?, form_plain_int(&f, "height", 3072)?);
    let wid = c.world_id()?;
    if !c.can_edit_section("maps")? {
        return None;
    }
    let mut slug = String::new();
    for ch in strip(&crate::textfold::ascii_fold(&name)).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_string();
    let slug = if slug.is_empty() { "map".to_string() } else { slug };
    let dir = crate::maps::maps_dir(c.cfg)?;
    std::fs::create_dir_all(&dir).ok()?;
    let (base, mut slug, mut i) = (slug.clone(), slug, 2);
    while dir.join(format!("{slug}.json")).exists() {
        slug = format!("{base}-{i}");
        i += 1;
    }
    // the picture first: one over the limit is Python's 413 (Python has written the map file by then - its own answer)
    let mut copy: Option<(std::path::PathBuf, Option<std::path::PathBuf>)> = None;
    if let Some(pick) = &file {
        let fname = pick.filename(c)?.to_string();
        if !fname.is_empty() {
            let ext = py_suffix_lower(&fname)?;
            if MAP_EXTS.contains(&ext.as_str()) {
                if pick.len(c)? as i64 > general_cap(c)? {
                    return None;
                }
                copy = Some((map_uploads(c)?.join(format!("{slug}{ext}")), None));
            }
        }
    }
    let url = strip(f.get("image_url").unwrap_or(""));
    if file.as_ref().map_or(true, |p| p.filename(c).map_or(true, str::is_empty)) && !url.is_empty() {
        if let Some(rel) = url.strip_prefix("/uploads/") {
            let root = c.cfg.db_path.parent()?.join("uploads");
            if let (Ok(cand), Ok(root)) = (root.join(rel).canonicalize(), root.canonicalize()) {
                let ext = cand.extension().and_then(|e| e.to_str()).map(|e| format!(".{}", e.to_lowercase())).unwrap_or_default();
                if cand.starts_with(&root) && cand.is_file() && MAP_EXTS.contains(&ext.as_str()) {
                    copy = Some((map_uploads(c)?.join(format!("{slug}{ext}")), Some(cand)));
                }
            }
        }
    }
    let jf = dir.join(format!("{slug}.json"));
    let mut doc = json!({"name": name, "world_id": wid, "width": width, "height": height, "markers": []});
    let folder = crate::map_folders::norm(f.get("folder").unwrap_or(""));
    if !folder.is_empty() {
        doc["folder"] = json!(folder);
    }
    if let Some(g) = crate::grp::new_map_group(&c.db) {
        doc["group_id"] = json!(g); // a group's table: the map belongs to the group that made it
    }
    std::fs::write(&jf, nd_render::py_dumps(&doc)).ok()?;
    c.created.push(jf.clone());
    if let Some((dest, src)) = copy {
        match src {
            Some(src) => {
                std::fs::copy(&src, &dest).ok()?;
                if let Ok(m) = std::fs::metadata(&src).and_then(|m| m.modified()) {
                    let _ = std::fs::File::options().write(true).open(&dest).and_then(|fh| fh.set_modified(m));
                }
            }
            None => file.as_ref()?.write_to(c, &dest)?,
        }
        if want(f.get("match_size")) {
            if let Some((w, h)) = fit_map_size(&dest) {
                doc["width"] = json!(w);
                doc["height"] = json!(h);
                std::fs::write(&jf, nd_render::py_dumps(&doc)).ok()?;
            }
        }
        c.created.push(dest);
    }
    redirect(&format!("/maps/{slug}"))
}

/// `_fit_map_size` (app/main.py): the picture's own size, the longer side cut to 8000, each side at least 200; None when it can't be read
fn fit_map_size(path: &std::path::Path) -> Option<(i64, i64)> {
    let (w, h) = image::image_dimensions(path).ok()?;
    let (mut w, mut h) = (w as i64, h as i64);
    if w < 1 || h < 1 {
        return None;
    }
    let m = w.max(h);
    if m > 8000 {
        w = w * 8000 / m;
        h = h * 8000 / m;
    }
    Some((w.max(200), h.max(200)))
}

/// Python's `_want`: a checkbox value that means yes
fn want(v: Option<&str>) -> bool {
    matches!(v.unwrap_or("").trim().to_lowercase().as_str(), "1" | "on" | "true" | "yes")
}

fn map_upload(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let up = c.upload.as_ref()?;
    if up.form.0.iter().any(|(k, _)| k != "match_size") || up.form.0.len() > 1 || up.files.len() != 1 || up.files[0].name != "file" {
        return None;
    }
    let fit = want(up.form.get("match_size"));
    let fname = up.files[0].filename.clone();
    let len = up.files[0].len;
    let (jf, mut data) = own_map(c, slug)?;
    let ext = py_suffix_lower(&fname)?;
    if !MAP_EXTS.contains(&ext.as_str()) || len as i64 > general_cap(c)? {
        return None;
    }
    let dir = map_uploads(c)?;
    // the new picture goes to a side name first; the old ones (and a same-named one) go after the commit
    let tmp = dir.join(format!(".{slug}{ext}.gw-{}", std::process::id()));
    FilePick::Disk(0).write_to(c, &tmp)?;
    c.created.push(tmp.clone());
    for old in MAP_EXTS {
        let p = dir.join(format!("{slug}{old}"));
        if p.exists() && old != ext {
            c.removals.push(p);
        }
    }
    let dest = dir.join(format!("{slug}{ext}"));
    std::fs::rename(&tmp, &dest).ok()?;
    if fit {
        if let Some((w, h)) = fit_map_size(&dest) {
            data.insert("width".into(), json!(w));
            data.insert("height".into(), json!(h));
            std::fs::write(&jf, nd_render::py_dumps(&Value::Object(data))).ok()?;
        }
    }
    redirect("/maps")
}

/// The schematic editor's two uploads: `/maps/schematic/<slug>/upload` (the background picture) and `/embed-image`
fn sc_upload_route(path: &str) -> Option<(SlugHandler, String)> {
    let rest = path.strip_prefix("/maps/schematic/")?;
    let (slug, h) = if let Some(s) = rest.strip_suffix("/upload") {
        (s, sc_upload as SlugHandler)
    } else {
        (rest.strip_suffix("/embed-image")?, sc_embed_image as SlugHandler)
    };
    (!slug.is_empty() && !slug.contains('/')).then(|| (h, slug.to_string()))
}

/// The one `file` part with an allowed picture extension and within the upload limit: (pick, ext)
fn sc_picture(c: &Ctx) -> Option<(FilePick, String, String)> {
    let (f, pick) = form_and_file(c, "file")?;
    if !f.0.is_empty() {
        return None;
    }
    let pick = pick?;
    let fname = pick.filename(c)?.to_string();
    let ext = py_suffix_lower(&fname)?;
    if !MAP_EXTS.contains(&ext.as_str()) || pick.len(c)? as i64 > general_cap(c)? {
        return None;
    }
    Some((pick, ext, fname))
}

/// `schematic_upload_image`: the map's background picture, stored as uploaded at uploads/schematics/<slug><ext> (any other extension's
/// copy removed)
fn sc_upload(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = sc_for_manager(c, slug)?;
    let (pick, ext, _) = sc_picture(c)?;
    let dir = c.cfg.db_path.parent()?.join("uploads").join("schematics");
    std::fs::create_dir_all(&dir).ok()?;
    let tmp = dir.join(format!(".{slug}{ext}.gw-{}", std::process::id()));
    pick.write_to(c, &tmp)?;
    c.created.push(tmp.clone());
    for old in MAP_EXTS {
        let p = dir.join(format!("{slug}{old}"));
        if p.exists() && old != ext {
            c.removals.push(p);
        }
    }
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("image_url", s(&format!("/uploads/schematics/{slug}{ext}")))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    std::fs::rename(&tmp, dir.join(format!("{slug}{ext}"))).ok()?;
    redirect(&format!("/maps/schematic/{slug}"))
}

/// `schematic_embed_image`: a picture placed on the map, stored under a unique name (nothing in the database changes)
fn sc_embed_image(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    sc_for_manager(c, slug)?;
    let (pick, ext, fname) = sc_picture(c)?;
    let dir = c.cfg.db_path.parent()?.join("uploads").join("schematics").join("embeds");
    std::fs::create_dir_all(&dir).ok()?;
    let name = unique_upload_filename(&fname, &ext)?;
    let dest = dir.join(&name);
    pick.write_to(c, &dest)?;
    c.created.push(dest);
    json_response(&json!({"url": format!("/uploads/schematics/embeds/{name}")}))
}

// ── the formatting toolbar's uploads (app/main.py api_upload_image / api_upload_media, characters.py's player-reachable pair) ──

/// The one required `file` part, with a name (no name: Python's 400 / 422)
fn toolbar_file(c: &Ctx) -> Option<FilePick> {
    let (_, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    (!pick.filename(c)?.is_empty()).then_some(pick)
}

/// `save_inline_av`: an audio / video file stored as uploaded, (url, kind); Some(None) for another extension
fn save_inline_av(c: &mut Ctx, pick: &FilePick) -> Option<Option<(String, &'static str)>> {
    let filename = pick.filename(c)?.to_string();
    let ext = py_suffix_lower(&filename)?;
    let (kind, cap) = if [".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"].contains(&ext.as_str()) {
        ("audio", env_bytes("MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?)
    } else if [".mp4", ".m4v", ".ogv", ".mov"].contains(&ext.as_str()) {
        ("video", env_bytes("MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?)
    } else {
        return Some(None);
    };
    if pick.len(c)? as i64 > cap {
        return None;
    }
    let dir = uploads_root(c)?;
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    pick.write_to(c, &dest)?;
    Some(Some((format!("/uploads/{}", dest.file_name()?.to_string_lossy()), kind)))
}

fn toolbar_picture(c: &mut Ctx, subdir: &str) -> Option<Response<Body>> {
    let pick = toolbar_file(c)?;
    let url = save_picture(c, &pick, subdir, true)??;
    json_response(&json!({"url": url}))
}

fn toolbar_any(c: &mut Ctx, subdir: &str) -> Option<Response<Body>> {
    let pick = toolbar_file(c)?;
    let ext = py_suffix_lower(pick.filename(c)?)?;
    if IMAGE_EXTS.contains(&ext.as_str()) {
        let url = save_picture(c, &pick, subdir, true)??;
        return json_response(&json!({"url": url, "kind": "image"}));
    }
    let (url, kind) = save_inline_av(c, &pick)??;
    json_response(&json!({"url": url, "kind": kind}))
}

fn toolbar_image(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    toolbar_picture(c, "")
}

fn toolbar_media(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    toolbar_any(c, "")
}

fn toolbar_pc_image(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    toolbar_picture(c, "portraits")
}

fn toolbar_pc_media(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    toolbar_any(c, "portraits")
}

/// `import_entity_note`: a text file or a picture becomes a note (PDF and HTML, which need pypdf / the HTML converters: Python's)
fn entity_note_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    let e = row(&c.db, "SELECT * FROM entities WHERE id = ?1", ids[0])?;
    let ext = py_suffix_lower(pick.filename(c)?)?;
    let content = if [".png", ".jpg", ".jpeg", ".gif", ".webp"].contains(&ext.as_str()) {
        let url = save_picture(c, &pick, "entity_notes", true)??;
        format!("![{}]({url})", e.get("name").and_then(|v| v.as_str()).unwrap_or(""))
    } else if [".md", ".markdown", ".txt"].contains(&ext.as_str()) {
        if pick.len(c)? as i64 > env_bytes("MAX_NOTE_IMPORT_BYTES", 10 * 1024 * 1024)? {
            return None;
        }
        let tmp;
        let data: &[u8] = match &pick {
            FilePick::Mem(p) => &p.data,
            FilePick::Disk(_) => {
                let t = c.uploads_scratch()?;
                pick.write_to(c, &t)?;
                tmp = std::fs::read(&t).ok()?;
                let _ = std::fs::remove_file(&t);
                &tmp
            }
        };
        // undecodable bytes (errors="replace" may differ in detail): Python's
        strip(std::str::from_utf8(data).ok()?)
    } else if ext == ".pdf" {
        if pick.len(c)? as i64 > env_bytes("MAX_NOTE_IMPORT_BYTES", 10 * 1024 * 1024)? {
            return None;
        }
        let tmp;
        let data: &[u8] = match &pick {
            FilePick::Mem(p) => &p.data,
            FilePick::Disk(_) => {
                let t = c.uploads_scratch()?;
                pick.write_to(c, &t)?;
                tmp = std::fs::read(&t).ok()?;
                let _ = std::fs::remove_file(&t);
                &tmp
            }
        };
        match crate::pdftext::extract(data, None)? {
            Ok(text) => strip(&text),
            Err(()) => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Could not extract text from this PDF")),
        }
    } else {
        return None;
    };
    if !content.is_empty() {
        let author = if c.p.user_id > 0 { Sql::Integer(c.p.user_id) } else { Sql::Null };
        orm::insert(&c.db, "entity_notes", &[("entity_id", Sql::Integer(ids[0])), ("author_id", author), ("content", s(&content)),
            ("visible_to_players", Sql::Integer(flag_param(&f, "visible"))), ("content_is_html", Sql::Integer(0))])?;
    }
    redirect(&format!("/entity/{}", ids[0]))
}

// ── character share links (app/routers/character_share.py) ──

/// `_manageable`: the character id, when the caller owns it or is a GM (anything else is Python's 401 / 404)
fn share_target(c: &Ctx, id: &str) -> Option<i64> {
    let id: i64 = id.parse().ok()?;
    let pc = row(&c.db, "SELECT owner_user_id FROM player_characters WHERE id = ?1", id)?;
    (c.p.is_gm || pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id)).then_some(id)
}

fn share_revoke_all(c: &Ctx, id: i64) -> Option<()> {
    c.db.execute("UPDATE character_shares SET revoked = 1 WHERE character_id = ?1", [id]).ok().map(|_| ())
}

fn share_make(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    let id = share_target(c, id)?;
    // `request.base_url` as uvicorn reads it (the Host as sent, the scheme from a trusted proxy's X-Forwarded-Proto)
    let base = crate::auth::base_url(c.cfg, c.headers)?;
    let host_ok = c.headers.get(header::HOST).and_then(|h| h.to_str().ok()).is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b)));
    if !host_ok {
        return None;
    }
    let world: i64 = c.db.query_row("SELECT world_id FROM player_characters WHERE id = ?1", [id], |r| r.get(0)).ok()?;
    share_revoke_all(c, id)?;
    use base64::Engine;
    use rand::RngCore;
    let mut raw = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut raw);
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
    orm::insert(&c.db, "character_shares", &[("world_id", Sql::Integer(world)), ("character_id", Sql::Integer(id)), ("token", s(&token))])?;
    json_response(&json!({"active": true, "url": format!("{}/share/{token}", base.trim_end_matches('/'))}))
}

fn share_revoke(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    let id = share_target(c, id)?;
    share_revoke_all(c, id)?;
    json_response(&json!({"active": false, "url": ""}))
}

/// `media_upload`: a dropped picture (kept on the session) or audio file (added to the audio library and attached); a video, which
/// goes through ffmpeg, is Python's
fn sm_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let (f, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    let filename = pick.filename(c)?.to_string();
    if filename.is_empty() {
        return None;
    }
    sm_ingest(c, ids, gs, &f, &filename, SmSource::Pick(pick))
}

/// Where a session-media file comes from: the request's own file part, or the parts of a chunked upload
enum SmSource {
    Pick(FilePick),
    Chunks(Vec<std::path::PathBuf>, u64),
}

/// The tail of `media_upload` / `media_upload_complete`: decide the kind, check the room, write the file, add the item
fn sm_ingest(c: &mut Ctx, ids: &[i64], gs: Map<String, Value>, f: &Form, filename: &str, source: SmSource) -> Option<Response<Body>> {
    let wid = gs.get("world_id")?.as_i64()?;
    let filename = filename.to_string();
    let ext = py_suffix_lower(&filename)?;
    let mut candidates = vec![];
    if IMAGE_EXTS.contains(&ext.as_str()) {
        candidates.push("image");
    }
    if [".mp4", ".m4v", ".webm", ".ogv", ".mov", ".mkv", ".avi", ".ts", ".wmv", ".flv", ".mpg", ".mpeg"].contains(&ext.as_str()) {
        candidates.push("video");
    }
    if AUDIO_EXTS.contains(&ext.as_str()) {
        candidates.push("audio");
    }
    let hint = strip(f.get("kind").unwrap_or("")).to_lowercase();
    let kind = *candidates.iter().find(|k| **k == hint).or(candidates.first())?;
    if kind == "video" {
        return None;
    }
    if (sm_clip_ids(&gs)?.len() + sm_items(&gs)?.len()) as i64 >= sm_limit(c)? {
        return None;
    }
    let cap = if kind == "image" {
        gallery_cap(c)?
    } else {
        let n: i64 = c.db.query_row("SELECT COUNT(*) FROM audio_clips WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
        if n >= 300 {
            return None;
        }
        upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?
    };
    let size = match &source {
        SmSource::Pick(pick) => pick.len(c)? as i64,
        SmSource::Chunks(_, size) => *size as i64,
    };
    if size > cap {
        return None;
    }
    let folder = if kind == "image" { "gallery" } else { "audio" };
    let dir = uploads_root(c)?.join(folder);
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    match &source {
        SmSource::Pick(pick) => pick.write_to(c, &dest)?,
        SmSource::Chunks(parts, _) => reassemble(parts, &dest)?,
    }
    let label = strip(f.get("name").unwrap_or(""));
    let (stem, _) = py_path_parts(&filename)?;
    let visible = ["1", "true", "on", "yes"].contains(&strip(f.get("visible_to_players").unwrap_or("")).to_lowercase().as_str());
    let item = if kind == "image" {
        let url = finalize_picture(c, &dest, "gallery")?;
        let caption = take_chars(if label.is_empty() { &stem } else { &label }, 120);
        let uid = format!("{:010x}", rand::random::<u64>() & 0xff_ffff_ffff);
        let mut items = sm_items(&gs)?;
        let mut m = Map::new();
        m.insert("uid".into(), json!(uid));
        m.insert("kind".into(), json!("image"));
        m.insert("url".into(), json!(url));
        m.insert("caption".into(), json!(caption));
        m.insert("visible".into(), json!(visible));
        m.insert("own".into(), json!(true));
        items.push(m);
        sm_store_media(c, ids[0], &items)?;
        json!({"uid": uid, "url": url, "caption": caption, "visible_to_players": visible, "own": true})
    } else {
        let name = [take_chars(&label, 256), take_chars(&stem, 256)].into_iter().find(|n| !n.is_empty()).unwrap_or_else(|| "Session audio".into());
        let title = gs.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let desc = take_chars(&format!("Session audio for {title}"), 512);
        let url = format!("/uploads/audio/{}", dest.file_name()?.to_string_lossy());
        let cid = orm::insert(&c.db, "audio_clips", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("description", s(&desc)),
            ("file_url", s(&url)), ("visible_to_players", Sql::Integer(visible as i64))])?;
        let clip = row(&c.db, "SELECT * FROM audio_clips WHERE id = ?1", cid)?;
        let gs = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", ids[0])?;
        sm_attach_audio(c, &gs, &clip, None)?;
        sm_audio_dict(&clip)
    };
    let Value::Object(mut out) = sm_panel_value(c, ids[0])? else { return None };
    out.insert("kind".into(), json!(kind));
    out.insert("item".into(), item);
    json_response(&Value::Object(out))
}

/// `media_upload_chunk`: one part of a large file, stashed under <uploads>/session_media/_chunks
fn sm_chunk(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    sm_session(c, ids[0])?;
    let gallery = gallery_cap(c)?;
    let video = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    let audio = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    let cap = (128 * 1024 * 1024).min(gallery.max(video).max(audio));
    save_chunk_in(c, "session_media", cap)
}

/// `media_upload_complete`: the chunks put together and added as `media_upload` would add the file
fn sm_complete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let (dir, parts, size) = chunk_parts(c, "session_media", &id, total)?;
    let answer = sm_ingest(c, ids, gs, &f, &filename, SmSource::Chunks(parts, size))?;
    c.removals.push(dir);
    Some(answer)
}

// ── ability cards (characters.py `_ability_cards`, app/feat_use.py) ──

/// `str(v)` of a JSON id / name: a string, an integer, or None ("None"); anything else (a float's repr...) is Python's
fn py_str_key(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => Some("None".into()),
        Some(Value::String(t)) => Some(t.clone()),
        Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
        _ => None,
    }
}

/// `x or y`: the first truthy JSON value
fn py_or<'a>(vals: &[Option<&'a Value>]) -> Option<&'a Value> {
    vals.iter().copied().flatten().find(|v| py_truthy(Some(v)))
}

/// `feat_use.parse_cost`
fn feat_cost(desc: &str) -> Map<String, Value> {
    use std::sync::OnceLock;
    static RE: OnceLock<(regex::Regex, regex::Regex)> = OnceLock::new();
    let (cost, token) = RE.get_or_init(|| {
        (regex::Regex::new(r"(?i)\bCost:\s*([^\n]{0,80})").unwrap(), regex::Regex::new(r"(?i)(?:(\d+)\s*)?\b(PP|MP|Shock|Health|HP)\b").unwrap())
    });
    let text = desc.replace('*', "");
    let mut out = Map::new();
    let Some(m) = cost.captures(&text) else { return out };
    for t in token.captures_iter(&m[1]) {
        let key = match t[2].to_ascii_lowercase().as_str() {
            "pp" => "pp",
            "mp" => "mp",
            "shock" => "shock",
            _ => "hp",
        };
        let n: i64 = t.get(1).map_or(1, |d| d.as_str().parse().unwrap_or(i64::MAX / 4));
        let cur = out.get(key).and_then(|v| v.as_i64()).unwrap_or(0);
        out.insert(key.into(), json!(cur.saturating_add(n)));
    }
    for v in out.values_mut() {
        *v = json!(v.as_i64().unwrap_or(0).min(10));
    }
    out
}

/// `feat_use.parse_limit`
fn feat_limit(desc: &str) -> Option<&'static str> {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)\bonce\s+(?:per|a|each)\s+(rest|session|day|scene)\b").unwrap());
    let m = re.captures(desc)?;
    Some(if m[1].eq_ignore_ascii_case("session") { "session" } else { "rest" })
}

/// `feat_use.feat_key`
fn feat_key(feat: &Map<String, Value>) -> Option<String> {
    let k = match py_or(&[feat.get("id"), feat.get("name")]) {
        None => String::new(),
        Some(v) => py_str_key(Some(v))?,
    };
    Some(k.to_lowercase())
}

/// `_ability_cards(db, pc)`; None when a feat holds a value Python would read through str() or a non-ASCII lower()
fn ability_cards(c: &Ctx, pc: &Map<String, Value>) -> Option<Vec<Value>> {
    let look = nd_render::app::data().get("feat_lookup")?;
    let used = pc_prefs(&c.db, pc.get("id")?.as_i64()?)?.get("feat_used").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!({}));
    let used = used.as_object()?.clone();
    let mut cards = vec![];
    for (i, feat) in pc_list(pc, "feats_json")?.iter().enumerate() {
        let Some(feat) = feat.as_object() else { continue };
        let id = py_str_key(feat.get("id"))?;
        let name = py_str_key(Some(feat.get("name").unwrap_or(&json!(""))))?;
        let empty = json!({});
        let cat = look["by_id"].get(&id).or_else(|| look["by_name"].get(name.to_lowercase())).unwrap_or(&empty);
        let desc = match py_or(&[cat.get("description"), feat.get("notes")]) {
            None => String::new(),
            Some(Value::String(t)) => t.clone(),
            Some(_) => return None,
        };
        if desc.chars().any(|ch| ch.is_numeric() && !ch.is_ascii_digit()) {
            return None;
        }
        let desc = strip(&desc.replace("\n---", ""));
        let key = feat_key(feat)?;
        cards.push(json!({"index": i, "name": py_or(&[feat.get("name")]).cloned().unwrap_or(json!("Feat")),
            "type": py_or(&[feat.get("type"), cat.get("category")]).cloned().unwrap_or(json!("")),
            "rank": py_or(&[feat.get("rank"), cat.get("rank")]).cloned().unwrap_or(json!("")),
            "description": take_chars(&desc, 900), "cost": feat_cost(&desc), "limit": feat_limit(&desc), "used": used.get(&key).cloned().unwrap_or(Value::Null)}));
    }
    Some(cards)
}

/// `char_extras.set_prefs(db, pc, key=value)` (None removes the key)
fn set_pc_pref(c: &Ctx, pc: &Map<String, Value>, key: &str, value: Option<Value>) -> Option<()> {
    set_pc_pref_db(&c.db, pc, key, value)
}

/// `char_extras.set_prefs(db, pc, key=value)` (None removes the key)
pub(crate) fn set_pc_pref_db(db: &Connection, pc: &Map<String, Value>, key: &str, value: Option<Value>) -> Option<()> {
    let pid = pc.get("id")?.as_i64()?;
    let existing: Option<i64> = db.query_row("SELECT id FROM character_prefs WHERE character_id = ?1 LIMIT 1", [pid], |r| r.get(0)).ok();
    let mut data = if existing.is_some() { pc_prefs(db, pid)? } else { Map::new() };
    match value {
        Some(v) => {
            data.insert(key.into(), v);
        }
        None => {
            data.remove(key);
        }
    }
    let text = nd_render::py_dumps(&Value::Object(data));
    match existing {
        Some(id) => {
            orm::update(db, "character_prefs", id, &[("prefs_json", s(&text))])?;
        }
        None => {
            orm::insert(db, "character_prefs", &[("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)), ("character_id", Sql::Integer(pid)), ("prefs_json", s(&text))])?;
        }
    };
    Some(())
}

fn pools(pc: &Map<String, Value>) -> Value {
    json!({"pp": col_int(pc, "pp_current"), "mp": col_int(pc, "mp_current"), "shock": col_int(pc, "shock_current"), "hp": col_int(pc, "current_hp")})
}

fn pc_ability_use(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let index = match b.get("index") {
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return None, // a float, a bool (== an int in Python) or a miss: Python's
    };
    let cards = ability_cards(c, &pc)?;
    let card = cards.iter().find(|k| k["index"].as_i64() == Some(index))?.clone();
    if !card["used"].is_null() && py_truthy(Some(&card["used"])) {
        return None;
    }
    let card_name = card["name"].as_str()?.to_string();
    let cols = [("pp", "pp_current"), ("mp", "mp_current"), ("shock", "shock_current"), ("hp", "current_hp")];
    let mut spend = vec![];
    for (k, _) in cols {
        spend.push(body_int!(b, k).clamp(0, 10));
    }
    let mut before = Map::new();
    let mut set: Vec<(&str, Sql)> = vec![];
    for (i, (_, col)) in cols.iter().enumerate() {
        if spend[i] > 0 {
            let have = col_int(&pc, col);
            if spend[i] > have {
                return None;
            }
            before.insert(col.to_string(), json!(have));
            set.push((col, Sql::Integer(have - spend[i])));
        }
    }
    if !set.is_empty() {
        orm::update(&c.db, "player_characters", ids[0], &set)?;
    }
    let feats = pc_list(&pc, "feats_json")?;
    let key = feat_key(feats.get(index as usize)?.as_object()?)?;
    let limit = card["limit"].as_str();
    if let Some(l) = limit {
        let mut used = pc_prefs(&c.db, ids[0])?.get("feat_used").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!({}));
        used.as_object_mut()?.insert(key.clone(), json!(l));
        set_pc_pref(c, &pc, "feat_used", Some(used))?;
    }
    let label = |k: &str| if k == "hp" { "Health".to_string() } else { k.to_uppercase() };
    let paid: Vec<String> = cols.iter().enumerate().filter(|(i, _)| spend[*i] > 0).map(|(i, (k, _))| format!("{} {}", spend[i], label(k))).collect();
    let text = if paid.is_empty() { format!("Used {card_name}") } else { format!("Used {card_name} ({})", paid.join(", ")) };
    char_log(c, &pc, "ability", &text, &json!({"op": "cols", "values": before, "unuse": if limit.is_some() { json!(key) } else { Value::Null }}))?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?;
    json_response(&json!({"ok": true, "cards": ability_cards(c, &pc)?, "pools": pools(&pc)}))
}

fn pc_ability_ready(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let feats = pc_list(&pc, "feats_json")?;
    let i = match b.get("index") {
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return None,
    };
    let feat = feats.get(usize::try_from(i).ok()?)?.as_object()?;
    let key = feat_key(feat)?;
    let mut used = pc_prefs(&c.db, ids[0])?.get("feat_used").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!({}));
    let used_map = used.as_object_mut()?;
    used_map.shift_remove(&key);
    let keep = if used_map.is_empty() { None } else { Some(used.clone()) };
    set_pc_pref(c, &pc, "feat_used", keep)?;
    json_response(&json!({"ok": true, "cards": ability_cards(c, &pc)?}))
}

// ── spending XP (app/advance.py, characters.py character_advance) ──

const ADV_STATS: [(&str, &str); 8] = [("str", "Strength"), ("dex", "Dexterity"), ("bod", "Body"), ("per", "Perception"),
    ("wil", "Willpower"), ("int", "Intellect"), ("cha", "Charisma"), ("itu", "Intuition")];

/// `advance.rank_num`: the first digit of str(rank); a value read through repr, or another script's digit: Python's
fn adv_rank(v: Option<&Value>) -> Option<i64> {
    let t = match py_or(&[v]) {
        None => String::new(),
        Some(Value::String(t)) => t.clone(),
        Some(Value::Number(n)) if n.is_i64() => n.to_string(),
        Some(_) => return None,
    };
    if t.chars().any(|ch| ch.is_numeric() && !ch.is_ascii_digit()) {
        return None;
    }
    Some(t.bytes().find(|b| b.is_ascii_digit()).map_or(0, |b| (b - b'0') as i64))
}

/// `advance.slug`
fn adv_slug(v: Option<&Value>) -> Option<String> {
    let t = match py_or(&[v]) {
        None => String::new(),
        Some(Value::String(t)) => crate::textfold::ascii_fold(t),
        _ => return None,
    };
    let mut out = String::new();
    for ch in t.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    Some(out.trim_matches('_').to_string())
}

/// `str(x or "").lower()` for an owned feat's id / name (ASCII only)
fn adv_key(v: Option<&Value>) -> Option<String> {
    let t = match py_or(&[v]) {
        None => String::new(),
        Some(x) => py_str_key(Some(x))?,
    };
    Some(t.to_lowercase())
}

fn adv_unlocked(ranks: &[i64]) -> i64 {
    let mut top = 1;
    while top < 3 && ranks.iter().filter(|r| **r == top).count() >= 2 {
        top += 1;
    }
    top
}

/// `advance.options(pc, catalog, earned, spent)`
fn adv_options(c: &Ctx, pc: &Map<String, Value>) -> Option<Value> {
    let earned = pc.get("xp").and_then(|v| v.as_i64()).unwrap_or(0);
    let spent = match py_or(&[pc_prefs(&c.db, pc.get("id")?.as_i64()?)?.get("xp_spent")]) {
        None => 0,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        Some(_) => return None,
    };
    let mut stats: std::collections::HashMap<String, i64> = Default::default();
    for st in pc_list(pc, "stats_json")? {
        let Some(o) = st.as_object() else { continue };
        let v = match py_or(&[o.get("value")]) {
            None => 0,
            Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
            Some(_) => return None,
        };
        stats.insert(py_str_key(o.get("id"))?, v);
    }
    let owned = pc_list(pc, "feats_json")?;
    let mut ranks = vec![];
    let mut have: Vec<String> = vec![];
    for f in owned.iter().filter_map(|f| f.as_object()) {
        ranks.push(adv_rank(f.get("rank"))?);
        for k in [adv_key(f.get("id"))?, adv_key(f.get("name"))?] {
            if !k.is_empty() {
                have.push(k);
            }
        }
    }
    let available = (earned - spent).max(0);
    let top = adv_unlocked(&ranks);
    let race = match py_or(&[pc.get("race_id")]) {
        Some(v) => v.clone(),
        None => json!(adv_slug(pc.get("race"))?),
    };
    let prof = match py_or(&[pc.get("profession_id")]) {
        Some(v) => v.clone(),
        None => json!(adv_slug(pc.get("char_class"))?),
    };
    let get = |k: &str| stats.get(k).copied().unwrap_or(0);
    let (phys, ment) = (["str", "dex", "bod", "per"].iter().map(|k| get(k)).sum::<i64>(), ["wil", "int", "cha", "itu"].iter().map(|k| get(k)).sum::<i64>());
    let max_hp = pc.get("max_hp").and_then(|v| v.as_i64()).unwrap_or(0);
    let shock_max = pc.get("shock_max").and_then(|v| v.as_i64()).unwrap_or(0);
    let stat_rows: Vec<Value> = ADV_STATS
        .iter()
        .map(|(sid, label)| {
            let v = get(sid);
            let cost = (v + 1) * 2;
            let mut bits = vec![];
            if ["str", "dex", "bod", "per"].contains(sid) {
                bits.push(format!("PP {phys}\u{2192}{}", phys + 1));
                if max_hp <= 0 {
                    bits.push(format!("HP {}\u{2192}{}", phys + 10, phys + 11));
                }
            } else {
                bits.push(format!("MP {ment}\u{2192}{}", ment + 1));
                if shock_max <= 0 {
                    bits.push(format!("Shock {ment}\u{2192}{}", ment + 1));
                }
            }
            if *sid == "dex" || *sid == "itu" {
                let sp = get("dex") + get("itu");
                bits.push(format!("Speed {sp}\u{2192}{}", sp + 1));
            }
            json!({"id": sid, "label": label, "value": v, "cost": cost, "can": v < 10 && cost <= available, "effect": bits.join(", "), "left": (available - cost).max(0)})
        })
        .collect();
    let mut feats = vec![];
    for f in nd_render::app::data().get("advance_feats")?.as_array()? {
        let cat = f["category"].as_str()?;
        if cat == "Race" && f["race"] != race {
            continue;
        }
        if cat == "Profession" && f["profession"] != prof {
            continue;
        }
        if have.iter().any(|h| Some(h.as_str()) == f["idl"].as_str() || Some(h.as_str()) == f["namel"].as_str()) {
            continue;
        }
        let (rk, cost) = (f["rank"].as_i64()?, f["cost"].as_i64()?);
        let mut why = if rk <= top { String::new() } else { format!("Rank {rk} unlocks after you own two Rank {} feats", rk - 1) };
        if why.is_empty() && cost > available {
            why = format!("needs {} more XP", cost - available);
        }
        let hint = if rk < 3 && top == rk && ranks.iter().filter(|r| **r == rk).count() == 1 { format!("unlocks Rank {} feats", rk + 1) } else { String::new() };
        feats.push(json!({"id": f["id"], "name": f["name"], "category": cat, "rank": rk, "cost": cost, "description": f["description"],
                          "can": why.is_empty(), "why": why, "effect": hint, "left": (available - cost).max(0)}));
    }
    Some(json!({"earned": earned, "spent": spent, "available": available, "unlocked_rank": top, "stats": stat_rows, "feats": feats,
                "race": race, "profession": prof}))
}

fn pc_advance(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    if !pc_maxima(&c.db, &pc)?.4 {
        return None;
    }
    let state = adv_options(c, &pc)?;
    let spent0 = state["spent"].as_i64()?;
    let available = state["available"].as_i64()?;
    let (spent, text) = match b.get("kind").and_then(|k| k.as_str()) {
        Some("spent") => {
            let xp = pc.get("xp").and_then(|v| v.as_i64()).unwrap_or(0);
            let value = body_int!(b, "value").min(xp).max(0);
            set_pc_pref(c, &pc, "xp_spent", (value != 0).then(|| json!(value)))?;
            let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?;
            return json_response(&adv_options(c, &pc)?);
        }
        Some("stat") => {
            let want = match b.get("stat") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(t)) => t.clone(),
                _ => return None,
            };
            let row_ = state["stats"].as_array()?.iter().find(|r| r["id"].as_str() == Some(want.as_str()))?;
            let (v, cost, label) = (row_["value"].as_i64()?, row_["cost"].as_i64()?, row_["label"].as_str()?.to_string());
            if v >= 10 || cost > available {
                return None;
            }
            let mut stats = pc_list(&pc, "stats_json")?;
            match stats.iter_mut().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(want.as_str()) && x.is_object()) {
                Some(entry) => {
                    entry.as_object_mut()?.insert("value".into(), json!(v + 1));
                }
                None => stats.push(json!({"id": want, "label": label, "abbr": want.to_uppercase(), "value": v + 1})),
            }
            orm::update(&c.db, "player_characters", ids[0], &[("stats_json", s(&nd_render::py_dumps(&Value::Array(stats))))])?;
            (spent0 + cost, format!("Bought {label} {v} \u{2192} {} for {cost} XP", v + 1))
        }
        Some("feat") => {
            let want = py_str_key(b.get("id"))?;
            let row_ = state["feats"].as_array()?.iter().find(|r| r["id"].as_str() == Some(want.as_str()))?.clone();
            if row_["can"] != json!(true) {
                return None;
            }
            let mut feats = pc_list(&pc, "feats_json")?;
            let rk = row_["rank"].as_i64()?;
            feats.push(json!({"name": row_["name"], "id": row_["id"], "type": row_["category"], "rank": format!("Rank {rk}"), "notes": ""}));
            orm::update(&c.db, "player_characters", ids[0], &[("feats_json", s(&nd_render::py_dumps(&Value::Array(feats))))])?;
            (spent0 + row_["cost"].as_i64()?, format!("Bought the {} feat {} (Rank {rk}) for {} XP", row_["category"].as_str()?, row_["name"].as_str()?, row_["cost"]))
        }
        _ => return None,
    };
    let txt = |k: &str| pc.get(k).and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]").to_string();
    let feats_before = txt("feats_json");
    let undo = if feats_before.chars().count() <= 30000 {
        json!({"op": "advance", "stats_json": txt("stats_json"), "feats_json": feats_before, "spent": spent0})
    } else {
        json!({})
    };
    set_pc_pref(c, &pc, "xp_spent", Some(json!(spent)))?;
    char_log(c, &pc, "advance", &text, &undo)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?;
    json_response(&adv_options(c, &pc)?)
}

// ── custom-sheet resource tracks (characters.py character_resource_async, app/sheet_systems.py) ──

/// `sheet_systems._num` for integers: Ok(Some(n)) / Ok(None) (nothing, or text that is no number); Err for a float (its repr) - Python's
fn sheet_num(v: Option<&Value>) -> Result<Option<i64>, ()> {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(_)) => Ok(None),
        Some(Value::Number(n)) => n.as_i64().map(Some).ok_or(()),
        Some(Value::String(t)) => sheet_num_text(t),
        Some(_) => Err(()),
    }
}

fn sheet_num_text(t: &str) -> Result<Option<i64>, ()> {
    let t = strip(t);
    if t.is_empty() {
        return Ok(None);
    }
    match py_int_text(&t) {
        Ok(n) => Ok(Some(n)),
        Err(PyErr::Value) if t.parse::<f64>().is_err() && t.is_ascii() => Ok(None),
        Err(_) => Err(()),
    }
}

pub fn sheet_num_pub(v: Option<&Value>) -> Result<Option<i64>, ()> {
    sheet_num(v)
}

pub fn sheet_num_text_pub(t: &str) -> Result<Option<i64>, ()> {
    sheet_num_text(t)
}

pub fn sheet_short_label_pub(label: &str) -> Option<String> {
    sheet_short_label(label)
}

/// `roster_field_groups(tpl)`: [(title, fields)] worth comparing across a party - a built-in system's own "roster", else the first
/// number / select fields (not bound, not XP) under "Sheet"
pub(crate) fn roster_field_groups(t: &crate::sheets::Tpl) -> Option<Vec<(String, Vec<&Map<String, Value>>)>> {
    let by_id = |id: &Value| t.fields.iter().find(|f| f.get("id").unwrap_or(&Value::Null) == id);
    let mut groups: Vec<(String, Vec<&Map<String, Value>>)> = vec![];
    if let Some(Value::Array(roster)) = t.spec.get("roster").filter(|r| py_truthy(Some(r))) {
        for g in roster {
            let g = g.as_array()?;
            let title = g.first()?.as_str()?.to_string();
            let picked: Vec<&Map<String, Value>> = g.get(1)?.as_array()?.iter().filter_map(|i| by_id(i)).collect();
            if !picked.is_empty() {
                groups.push((title, picked));
            }
        }
    } else if t.spec.get("roster").is_some_and(|r| py_truthy(Some(r))) {
        return None;
    } else {
        let binds = t.binds()?;
        let picked: Vec<&Map<String, Value>> = t.fields.iter().filter(|f| matches!(f.get("type").and_then(|v| v.as_str()), Some("number" | "select"))
            && !binds.iter().any(|(k, _)| f.get("id") == Some(&json!(k))) && !py_truthy(f.get("xp"))).take(10).collect();
        if !picked.is_empty() {
            groups.push(("Sheet".into(), picked));
        }
    }
    Some(groups)
}

/// `field_value_text(field, cf)` for a field that is not a resource track: its stored value (the default when unsaved), "" for a list
pub(crate) fn field_value_text(f: &Map<String, Value>, cf: &Map<String, Value>) -> Option<String> {
    if f.get("type").and_then(|v| v.as_str()) == Some("list") {
        return Some(String::new());
    }
    let id_key = match f.get("id") { Some(Value::String(i)) => Some(i.clone()), None | Some(Value::Null) => None, _ => return None };
    if f.get("type").and_then(|v| v.as_str()) == Some("resource") {
        // "cur / max" from the stored {id}_current / {id}_max, else the template's default pair ("5/5", a bare "3" -> 3 / 0)
        let dv = match f.get("default_value") {
            None | Some(Value::Null) => "0/0".to_string(),
            Some(Value::String(t)) => if t.is_empty() { "0/0".to_string() } else { t.clone() },
            Some(_) => return None, // dv.split("/") on a number: Python's AttributeError
        };
        // _num: an int when the value is one (or a whole float), else the float - with Python's str() forms
        let py_scalar_str = |v: &Value| -> Option<String> {
            match v {
                Value::Number(n) if n.as_i64().is_some() => Some(n.as_i64().unwrap().to_string()),
                Value::Number(n) => {
                    let x = n.as_f64()?;
                    if x.is_nan() || x.is_infinite() {
                        return None;
                    }
                    if x == x.trunc() && x.abs() < 9e15 {
                        Some((x.trunc() as i64).to_string())
                    } else if x.abs() >= 1e16 || (x != 0.0 && x.abs() < 1e-4) {
                        None // repr's exponent forms are Python's
                    } else {
                        Some(format!("{x}"))
                    }
                }
                Value::String(t) => {
                    let s = nd_render::text::py_strip(t);
                    if let Ok(i) = s.parse::<i64>() {
                        return Some(i.to_string());
                    }
                    match s.parse::<f64>() {
                        Ok(x) if !x.is_nan() && !x.is_infinite() => {
                            if x == x.trunc() && x.abs() < 9e15 {
                                Some((x.trunc() as i64).to_string())
                            } else if x.abs() >= 1e16 || (x != 0.0 && x.abs() < 1e-4) {
                                None
                            } else {
                                Some(format!("{x}"))
                            }
                        }
                        _ => None,
                    }
                }
                _ => None, // str() of a list / dict / bool: Python's
            }
        };
        let side = |suffix: &str| -> Option<Option<String>> {
            let key = format!("{}_{suffix}", id_key.as_deref().unwrap_or("None"));
            match cf.get(&key) {
                Some(v) => py_scalar_str(v).map(Some),
                None => Some(None),
            }
        };
        let parse_half = |t: &str| -> Option<i64> {
            let s = nd_render::text::py_strip(t);
            if let Ok(i) = s.parse::<i64>() {
                return Some(i);
            }
            let x: f64 = s.parse().ok()?;
            if x == x.trunc() && x.abs() < 9e15 { Some(x.trunc() as i64) } else { None }
        };
        let halves: Vec<&str> = dv.split('/').collect();
        let cur0 = parse_half(halves[0]).unwrap_or(0);
        let mx0 = if halves.len() > 1 { parse_half(halves[1]).unwrap_or(0) } else { 0 };
        let cur = match side("current")? {
            Some(t) => t,
            None => cur0.to_string(),
        };
        let mx = match side("max")? {
            Some(t) => t,
            None => mx0.to_string(),
        };
        let blank = |t: &str| nd_render::text::py_strip(t).is_empty();
        return Some(if blank(&cur) && blank(&mx) { String::new() } else { format!("{cur} / {mx}") });
    }
    let dv = match f.get("default_value") { v if !py_truthy(v) => json!(""), Some(v) => v.clone(), None => json!("") };
    let v = id_key.as_ref().and_then(|k| cf.get(k)).cloned().unwrap_or(dv);
    Some(match v {
        Value::Null => String::new(),
        Value::String(t) => strip(&t),
        Value::Number(n) if n.is_i64() => n.to_string(),
        Value::Bool(b) => if b { "True".into() } else { "False".into() },
        _ => return None, // str() of a float, a list: Python's
    })
}

/// `short_label`
fn sheet_short_label(label: &str) -> Option<String> {
    if label.contains('\n') || label.chars().any(|ch| ('\x1c'..='\x1f').contains(&ch)) {
        return None;
    }
    let re = regex::Regex::new(r"\s*[(\[—–].*$").ok()?;
    let cut = strip(&re.replace(label, ""));
    Some(if cut.is_empty() { strip(label) } else { cut })
}

fn pc_resource(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let tid = pc.get("sheet_template_id").and_then(|v| v.as_i64()).filter(|t| *t != 0)?;
    let tpl = row(&c.db, "SELECT * FROM sheet_templates WHERE id = ?1", tid)?;
    if tpl.get("sheet_mode").and_then(|v| v.as_str()) != Some("custom") {
        return None;
    }
    let fields = match serde_json::from_str::<Value>(tpl.get("fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => a,
        Ok(_) => vec![],
        Err(_) => return None,
    };
    let raw_cf = pc.get("custom_fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}").to_string();
    let mut cf = match canonical_json(&raw_cf) {
        Some(Value::Object(o)) => o,
        Some(_) => Map::new(),
        None => return None,
    };
    let fid = match py_or(&[b.get("field_id")]) {
        None => String::new(),
        Some(Value::String(t)) => t.clone(),
        Some(_) => return None,
    };
    let field = fields.iter().filter_map(|f| f.as_object()).find(|f| {
        f.get("type").and_then(|t| t.as_str()) == Some("resource") && py_truthy(f.get("id")) && f.get("id").and_then(|i| i.as_str()) == Some(fid.as_str())
    })?;
    // an earlier resource field with a non-string id would still be read by Python: only plain templates are ported
    if fields.iter().filter_map(|f| f.as_object()).any(|f| f.get("type").and_then(|t| t.as_str()) == Some("resource") && py_truthy(f.get("id")) && !f["id"].is_string()) {
        return None;
    }
    let dv = match py_or(&[field.get("default_value")]) {
        None => "0/0".to_string(),
        Some(Value::String(t)) => t.clone(),
        Some(_) => return None,
    };
    let mut halves = dv.split('/');
    let dcur = sheet_num_text(halves.next().unwrap_or("")).ok()?.unwrap_or(0);
    let dmax = if dv.contains('/') { sheet_num_text(halves.next().unwrap_or("")).ok()?.unwrap_or(0) } else { 0 };
    let cur = sheet_num(cf.get(&format!("{fid}_current"))).ok()?.unwrap_or(dcur);
    let mx = sheet_num(cf.get(&format!("{fid}_max"))).ok()?.unwrap_or(dmax);
    let label_src = match py_or(&[field.get("label")]) {
        Some(Value::String(t)) => t.clone(),
        Some(_) => String::new(),
        None => fid.clone(),
    };
    let label = sheet_short_label(&label_src)?;
    let val = body_int!(b, "value");
    let delta = b.get("action").map_or(false, |a| a.as_str() == Some("delta"));
    if !delta && b.get("action").is_some_and(|a| !a.is_string()) {
        return None;
    }
    let mut new = if delta { (cur + val).max(0) } else { val.max(0) };
    if mx != 0 {
        new = new.min(mx);
    }
    if new != cur {
        let prev = cf.get(&format!("{fid}_current")).cloned().unwrap_or(json!(cur));
        let mut values = Map::new();
        values.insert(format!("{fid}_current"), prev);
        char_log(c, &pc, "resource", &format!("{label} {cur} \u{2192} {new}"), &json!({"op": "cf", "values": values}))?;
    }
    cf.insert(format!("{fid}_current"), json!(new));
    orm::update(&c.db, "player_characters", ids[0], &[("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf))))])?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"field_id": fid, "current": new, "max": mx}))
}

// ── the spotlight (gallery.py image_spotlight_send / _clear, main.py api_spotlight) ──
// Python keeps a 2-second in-process cache of GET /api/spotlight that its own writes clear; with the gateway answering that GET as
// well, a spotlight the gateway writes is seen at once.

fn spotlight_state(c: &mut Ctx, _: &str) -> Option<Response<Body>> {
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", c.world_id()?)?;
    let num = |k: &str| w.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    let val = |k: &str| w.get(k).cloned().unwrap_or(Value::Null);
    json_response(&json!({"version": num("spotlight_version"), "image_url": val("spotlight_image_url"), "label": val("spotlight_label"),
        "audio_version": num("now_playing_version"), "audio_url": val("now_playing_url"), "audio_label": val("now_playing_label"),
        "audio_loop": py_truthy(w.get("now_playing_loop"))}))
}

/// `live.signal_all("spot")`: open pages fetch the spotlight again
fn signal_spot(c: &Ctx) -> Option<()> {
    c.db.execute("INSERT INTO shared_state (key, n) VALUES ('sigall:spot', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1", []).ok().map(|_| ())
}

fn spotlight_send(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let b = c.json()?;
    let url = b.get("url").and_then(|u| u.as_str()).filter(|u| !u.is_empty())?.to_string();
    let entries = crate::gallery::all_world_image_urls(&c.db, wid)?;
    let Some((url, name)) = crate::gallery::resolve_sendable_image(&c.db, wid, &url, &entries)? else {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Image not found"));
    };
    let known = take_chars(&name, 256);
    // what the GM typed to go with the picture is what the players read under it; else the name the gallery knows it by
    let typed = match b.get("label") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => py_strip_pub(t),
        _ => return None,
    };
    let label = if typed.is_empty() { known } else { take_chars(&typed, 600) };
    let w = row(&c.db, "SELECT spotlight_version FROM worlds WHERE id = ?1", wid)?;
    let version = w.get("spotlight_version").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
    orm::update(&c.db, "worlds", wid, &[("spotlight_image_url", s(&url)), ("spotlight_label", s(&label)), ("spotlight_version", Sql::Integer(version))])?;
    let last: Option<String> = c.db.query_row("SELECT url FROM world_handouts WHERE world_id = ?1 ORDER BY id DESC LIMIT 1", [wid], |r| r.get(0)).ok();
    if last.as_deref() != Some(url.as_str()) && !crate::gallery::is_video_url(&url) {
        orm::insert(&c.db, "world_handouts", &[("world_id", Sql::Integer(wid)), ("url", s(&url)), ("label", s(&take_chars(&label, 256)))])?;
    }
    signal_spot(c)?;
    json_response(&json!({"ok": true, "version": version}))
}

fn spotlight_clear(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let w = row(&c.db, "SELECT spotlight_version FROM worlds WHERE id = ?1", wid)?;
    let version = w.get("spotlight_version").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
    orm::update(&c.db, "worlds", wid, &[("spotlight_image_url", Sql::Null), ("spotlight_label", Sql::Null), ("spotlight_version", Sql::Integer(version))])?;
    signal_spot(c)?;
    json_response(&json!({"ok": true, "version": version}))
}

// ── the combat tracker (app/routers/combat.py, app/combat_state.py, app/combat_turns.py) ──

/// `combat_state._int(v, default, lo, hi)`: int(v), else int(float(v)), else the default; clamped. Err for text Python's int() / float()
/// might read in its own way (underscores, "inf", other scripts' digits)
fn cs_int(v: Option<&Value>, default: i64, lo: i64, hi: i64) -> Result<i64, ()> {
    let n = match v {
        None | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => default,
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i,
            None => {
                let f = n.as_f64().ok_or(())?;
                if !f.is_finite() {
                    return Err(());
                }
                f.trunc().clamp(-1e18, 1e18) as i64
            }
        },
        Some(Value::String(t)) => {
            if !t.is_ascii() || t.contains('_') {
                return Err(());
            }
            match py_int_text(t) {
                Ok(i) => i,
                Err(PyErr::Value) => {
                    let st = t.trim();
                    let plain = regex::Regex::new(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$").map_err(|_| ())?;
                    if plain.is_match(st) {
                        let f: f64 = st.parse().map_err(|_| ())?;
                        if !f.is_finite() {
                            return Err(());
                        }
                        f.trunc().clamp(-1e18, 1e18) as i64
                    } else if ["inf", "infinity", "nan"].contains(&st.trim_start_matches(['+', '-']).to_ascii_lowercase().as_str()) {
                        return Err(()); // int(float("inf")) raises, int(float("nan")) too: Python's
                    } else {
                        default
                    }
                }
                Err(_) => return Err(()),
            }
        }
    };
    Ok(n.clamp(lo, hi))
}

/// `" ".join(str(v or default).split())`: a string, an integer or a bool (Python's str() of them); anything else: Err
fn cs_text(v: Option<&Value>, default: &str) -> Result<String, ()> {
    let t = match v {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::Bool(false)) => default.to_string(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::String(s)) if s.is_empty() => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.as_i64() == Some(0) => default.to_string(),
        Some(Value::Number(n)) if n.is_i64() => n.to_string(),
        Some(Value::Array(a)) if a.is_empty() => default.to_string(),
        Some(Value::Object(o)) if o.is_empty() => default.to_string(),
        _ => return Err(()),
    };
    Ok(t)
}

fn new_cid() -> String {
    format!("c-{:08x}", rand::random::<u32>())
}

/// `_conditions`: condition names, a name repeated is a stack (up to 9 of one), at most 30
fn cs_conditions(raw: Option<&Value>) -> Result<Vec<String>, ()> {
    let mut out: Vec<String> = vec![];
    let mut count: Vec<(String, usize)> = vec![];
    for c in raw.and_then(|r| r.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
        let Some(c) = c.as_str() else { continue };
        let name = take_chars(&nd_render::text::py_split_join(c), 40);
        let key = name.to_lowercase();
        let n = count.iter().find(|(k, _)| *k == key).map_or(0, |(_, n)| *n);
        if !name.is_empty() && n < 9 {
            match count.iter_mut().find(|(k, _)| *k == key) {
                Some(e) => e.1 += 1,
                None => count.push((key, 1)),
            }
            out.push(name);
        }
        if out.len() >= 30 {
            break;
        }
    }
    Ok(out)
}

/// `_counts(raw, cap)`
fn cs_counts(raw: Option<&Value>, cap: i64) -> Result<Map<String, Value>, ()> {
    let mut out = Map::new();
    if let Some(Value::Object(o)) = raw {
        for (k, v) in o {
            if !strip(k).is_empty() && out.len() < 12 {
                out.insert(take_chars(&nd_render::text::py_split_join(k), 40), json!(cs_int(Some(v), 0, 0, cap)?));
            }
        }
    }
    Ok(out)
}

/// `normalize_combatant`
fn cs_combatant(c: &Map<String, Value>) -> Result<Map<String, Value>, ()> {
    let source = match c.get("source").and_then(|v| v.as_str()) {
        Some(s @ ("pc" | "entity" | "manual")) => s.to_string(),
        _ => "manual".into(),
    };
    let max_hp = cs_int(c.get("max_hp"), 0, 0, 100_000)?;
    let max_shock = cs_int(c.get("max_shock"), 0, 0, 100_000)?;
    let conditions = cs_conditions(c.get("conditions"))?;
    let mut durations = Map::new();
    if let Some(Value::Object(raw)) = c.get("cond_dur") {
        for (k, v) in raw {
            if let Some(name) = conditions.iter().rev().find(|x| x.to_lowercase() == k.to_lowercase()) {
                let n = cs_int(Some(v), 0, 0, 99)?;
                if n != 0 {
                    durations.insert(name.clone(), json!(n));
                }
            }
        }
    }
    let mut res = Map::new();
    if let Some(Value::Object(raw)) = c.get("res") {
        for (k, v) in raw {
            let Some(v) = v.as_object() else { continue };
            if res.len() >= 12 {
                continue;
            }
            let mx = cs_int(v.get("max"), 0, 0, 9999)?;
            let label = take_chars(&nd_render::text::py_split_join(&cs_text(v.get("label"), k)?), 40);
            res.insert(take_chars(k, 32), json!({"cur": cs_int(v.get("cur"), mx, 0, mx)?, "max": mx, "label": label}));
        }
    }
    let saves = c.get("saves").and_then(|s| s.as_object());
    let save = |k: &str| cs_int(saves.and_then(|s| s.get(k)).or(Some(&json!(0))), 0, 0, 3);
    let id = take_chars(&cs_text(c.get("id"), "")?, 40);
    let name = take_chars(&nd_render::text::py_split_join(&cs_text(c.get("name"), "")?), 120);
    let opt_id = |k: &str| -> Result<Value, ()> {
        let n = cs_int(c.get(k), 0, 0, (1i64 << 31) - 1)?;
        Ok(if n == 0 { Value::Null } else { json!(n) })
    };
    let notes = take_chars(&cs_text(c.get("notes"), "")?, 2000);
    let mut m = Map::new();
    m.insert("id".into(), json!(if id.is_empty() { new_cid() } else { id }));
    m.insert("name".into(), json!(if name.is_empty() { "Combatant".to_string() } else { name }));
    m.insert("source".into(), json!(source));
    m.insert("pc_id".into(), opt_id("pc_id")?);
    m.insert("entity_id".into(), opt_id("entity_id")?);
    m.insert("initiative".into(), json!(cs_int(c.get("initiative"), 0, -9999, 9999)?));
    m.insert("tiebreak".into(), json!(cs_int(c.get("tiebreak"), 0, -9999, 9999)?));
    m.insert("init_bonus".into(), json!(cs_int(c.get("init_bonus"), 0, -99, 99)?));
    m.insert("max_hp".into(), json!(max_hp));
    m.insert("hp".into(), json!(cs_int(c.get("hp"), max_hp, 0, max_hp)?));
    m.insert("temp_hp".into(), json!(cs_int(c.get("temp_hp"), 0, 0, 9999)?));
    m.insert("max_shock".into(), json!(max_shock));
    m.insert("shock".into(), json!(cs_int(c.get("shock"), 0, 0, max_shock)?));
    m.insert("armor".into(), json!(cs_int(c.get("armor"), 0, 0, 999)?));
    m.insert("conditions".into(), json!(conditions));
    m.insert("cond_dur".into(), Value::Object(durations));
    m.insert("res".into(), Value::Object(res));
    m.insert("used".into(), Value::Object(cs_counts(c.get("used"), 9)?));
    m.insert("saves".into(), json!({"ok": save("ok")?, "fail": save("fail")?, "ko": save("ko")?}));
    m.insert("wounds".into(), json!(cs_int(c.get("wounds"), 0, 0, 99)?));
    m.insert("press_on".into(), json!(py_truthy(c.get("press_on"))));
    m.insert("counters".into(), Value::Object(cs_counts(c.get("counters"), 99)?));
    m.insert("notes".into(), json!(notes));
    m.insert("status".into(), json!(if c.get("status").and_then(|v| v.as_str()) == Some("dead") { "dead" } else { "" }));
    m.insert("visible".into(), json!(c.get("visible") != Some(&Value::Bool(false))));
    m.insert("name_known".into(), json!(match c.get("name_known") { None => source == "pc", Some(v) => py_truthy(Some(v)) }));
    Ok(m)
}

/// `normalize_state(body)`: Err(()) both for a body Python refuses (its 400 / 422) and one this port leaves to it
pub(crate) fn cs_normalize(body: &Map<String, Value>) -> Result<Map<String, Value>, ()> {
    let raw = body.get("combatants").and_then(|v| v.as_array()).ok_or(())?;
    if raw.len() > 60 {
        return Err(());
    }
    let mut combatants: Vec<Value> = vec![];
    let mut seen: Vec<String> = vec![];
    for c in raw {
        let mut n = cs_combatant(c.as_object().ok_or(())?)?;
        let id = n["id"].as_str().unwrap_or("").to_string();
        if seen.contains(&id) {
            n.insert("id".into(), json!(new_cid()));
        }
        seen.push(n["id"].as_str().unwrap_or("").to_string());
        combatants.push(Value::Object(n));
    }
    let mut out = Map::new();
    let last = (combatants.len() as i64 - 1).max(0);
    out.insert("round_num".into(), json!(cs_int(body.get("round_num"), 1, 1, 9999)?));
    out.insert("active_idx".into(), json!(cs_int(body.get("active_idx"), 0, 0, last)?));
    if let Some(r) = body.get("ruleset") {
        let known = nd_render::app::data().get("combat_rulesets").and_then(|m| m.as_object()).ok_or(())?;
        out.insert("ruleset".into(), json!(match r.as_str() { Some(s) if s.is_empty() || known.contains_key(s) => s, _ => "" }));
    }
    if body.contains_key("turn") {
        let raw = body.get("turn").and_then(|t| t.as_object()).cloned().unwrap_or_default();
        let ids: Vec<&str> = combatants.iter().filter_map(|c| c["id"].as_str()).collect();
        let mut acted: Vec<String> = vec![];
        for i in raw.get("acted").and_then(|a| a.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
            if let Some(i) = i.as_str() {
                if ids.contains(&i) && !acted.iter().any(|a| a == i) {
                    acted.push(i.to_string());
                }
            }
        }
        let pick = |k: &str| raw.get(k).and_then(|v| v.as_str()).filter(|v| ids.contains(v)).map_or(Value::Null, |v| json!(v));
        let mode = match raw.get("mode").and_then(|v| v.as_str()) { Some(m @ ("initiative" | "fluid")) => m, _ => "" };
        out.insert("turn".into(), json!({"active_id": pick("active_id"), "acted": acted, "picker": pick("picker"), "mode": mode}));
    }
    if let Some(Value::String(n)) = body.get("name") {
        if !strip(n).is_empty() {
            out.insert("name".into(), json!(take_chars(&nd_render::text::py_split_join(n), 256)));
        }
    }
    if body.contains_key("log") {
        let mut log = vec![];
        for e in body.get("log").and_then(|l| l.as_array()).map(|a| a.as_slice()).unwrap_or(&[]) {
            let Some(e) = e.as_object() else { continue };
            if !py_truthy(e.get("text")) {
                continue;
            }
            log.push(json!({"t": cs_int(e.get("t"), 0, 0, 1i64 << 53)?, "round": cs_int(e.get("round"), 1, 1, 9999)?,
                            "text": take_chars(&nd_render::text::py_split_join(&cs_text(e.get("text"), "")?), 200)}));
        }
        let skip = log.len().saturating_sub(300);
        out.insert("log".into(), Value::Array(log.split_off(skip)));
    }
    out.insert("combatants".into(), Value::Array(combatants));
    Ok(out)
}

/// `_scoped`: the encounter of the active world, for a GM
fn combat_scoped(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    if !c.p.is_gm {
        return None;
    }
    let cs = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", id)?;
    (cs.get("world_id")?.as_i64() == c.world_id()).then_some(cs)
}

/// `combat_turns.touch(cs)` + commit: the revision moves on, the TV and the other trackers hear "combat"; returns the new revision
fn combat_touch(c: &Ctx, cs: &Map<String, Value>) -> Option<i64> {
    let rev = cs.get("rev").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
    orm::update(&c.db, "combat_sessions", cs.get("id")?.as_i64()?, &[("rev", Sql::Integer(rev))])?;
    orm::signal(&c.db, cs.get("world_id")?.as_i64()?, "combat")?;
    let _ = scene_sync_combat_to_tokens(c, cs.get("id")?.as_i64()?);
    Some(rev)
}

fn combat_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id().unwrap_or(1);
    let known = nd_render::app::data().get("combat_rulesets")?.as_object()?;
    let wanted = f.get("ruleset").unwrap_or("");
    let rules = if known.contains_key(wanted) {
        wanted.to_string()
    } else {
        // default_ruleset: what the world's characters play (Hunt / Asterion before anything else), else Neon & Dragons
        let by_slug = nd_render::app::data().get("combat_template_rulesets")?.as_object()?;
        let mut st = c.db.prepare_cached("SELECT t.slug FROM player_characters p LEFT JOIN sheet_templates t ON t.id = p.sheet_template_id WHERE p.world_id = ?1 ORDER BY p.id").ok()?;
        let slugs: Vec<Option<String>> = st.query_map([wid], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
        let hit = slugs.iter().flatten().find_map(|s| by_slug.get(s).and_then(|r| r.as_str()).filter(|r| *r == "hunt" || *r == "asterion"));
        match hit {
            Some(r) => r.to_string(),
            None => "nd".to_string(),
        }
    };
    let name = take_chars(&strip(f.get("name").filter(|n| !n.is_empty()).unwrap_or("New Encounter")), 256);
    let name = if name.is_empty() { "New Encounter".to_string() } else { name };
    let id = orm::insert(&c.db, "combat_sessions", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("ruleset", s(&rules))])?;
    redirect(&format!("/combat/{id}"))
}

fn combat_save_state(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let cs = combat_scoped(c, ids[0])?;
    let body = c.json()?;
    let state = cs_normalize(&body).ok()?;
    let rev = cs.get("rev").and_then(|v| v.as_i64()).unwrap_or(0);
    let sent = match body.get("rev") {
        Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
        Some(Value::Bool(b)) => Some(*b as i64),
        _ => None,
    };
    if sent.is_some_and(|r| r != rev) {
        let mut current = Map::new();
        current.insert("detail".into(), json!("This encounter changed while you were editing it."));
        if let Some(state) = combat_full_state(&cs) {
            current.insert("state".into(), state);
        } else {
            return None;
        }
        return Response::builder().status(StatusCode::CONFLICT).header(header::CONTENT_TYPE, "application/json")
            .header("x-nd-served-by", "gateway")
            .body(Body::from(nd_render::py_dumps_compact(&Value::Object(current)))).ok();
    }
    let mut set: Vec<(&str, Sql)> = vec![
        ("combatants_json", s(&nd_render::py_dumps(&state["combatants"]))),
        ("round_num", Sql::Integer(state["round_num"].as_i64()?)),
        ("active_idx", Sql::Integer(state["active_idx"].as_i64()?)),
    ];
    if let Some(n) = state.get("name") {
        set.push(("name", s(n.as_str()?)));
    }
    if let Some(r) = state.get("ruleset") {
        set.push(("ruleset", s(r.as_str()?)));
    }
    if let Some(t) = state.get("turn") {
        set.push(("turn_json", s(&nd_render::py_dumps(t))));
    }
    if let Some(l) = state.get("log") {
        set.push(("log_json", s(&nd_render::py_dumps(l))));
    }
    orm::update(&c.db, "combat_sessions", ids[0], &set)?;
    let rev = combat_touch(c, &cs)?;
    orm::touch(&c.db, cs.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true, "rev": rev}))
}

fn combat_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    combat_scoped(c, ids[0])?;
    c.db.execute("DELETE FROM main.combat_sessions WHERE id = ?1", [ids[0]]).ok()?;
    redirect("/combat")
}

fn combat_link_session(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    combat_scoped(c, ids[0])?;
    let wid = c.world_id()?;
    let gs = match f.get("game_session_id").filter(|v| !v.is_empty()) {
        Some(v) => {
            let n = match py_int_text(v) {
                Ok(n) => n,
                Err(PyErr::Value) => 0,
                Err(_) => return None,
            };
            let gs: i64 = c.db.query_row("SELECT id FROM game_sessions WHERE id = ?1 AND world_id = ?2", [n, wid], |r| r.get(0)).ok()?;
            Sql::Integer(gs)
        }
        None => Sql::Null,
    };
    orm::update(&c.db, "combat_sessions", ids[0], &[("game_session_id", gs)])?;
    redirect(&format!("/combat/{}", ids[0]))
}

fn combat_unlink_session(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    combat_scoped(c, ids[0])?;
    orm::update(&c.db, "combat_sessions", ids[0], &[("game_session_id", Sql::Null)])?;
    redirect(&format!("/combat/{}", ids[0]))
}

/// `combat_rules.is_out(c, ruleset)` for a stored combatant; None for a value int() would read in its own way
fn combat_is_out(c: &Value, rules: &Value) -> Option<bool> {
    if c.get("status").and_then(|v| v.as_str()) == Some("dead") {
        return Some(true);
    }
    let num = |k: &str| -> Option<i64> {
        match c.get(k) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => Some(0),
            Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
            _ => None,
        }
    };
    let down = num("max_hp")? > 0 && num("hp")? <= 0;
    if !down {
        return Some(false);
    }
    let skip = rules["skip"].as_str()?;
    Some(skip == "all" || (skip == "enemies" && c.get("source").and_then(|v| v.as_str()) != Some("pc")))
}

/// `_summary_text(cs)`
fn combat_summary(cs: &Map<String, Value>) -> Option<String> {
    let all = nd_render::app::data().get("combat_rulesets")?;
    let ruleset = cs.get("ruleset").and_then(|v| v.as_str()).unwrap_or("");
    let rules = all.get(ruleset).unwrap_or(&all["generic"]);
    let combatants: Vec<Value> = match serde_json::from_str::<Value>(cs.get("combatants_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => a.into_iter().filter(|c| c.is_object()).collect(),
        Ok(_) => vec![],
        Err(_) => return None,
    };
    let num = |c: &Value, k: &str| -> Option<i64> {
        match c.get(k) {
            None | Some(Value::Null) => Some(0),
            Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
            _ => None,
        }
    };
    let name = |c: &Value| -> Option<String> {
        match c.get("name") {
            Some(Value::String(t)) => Some(t.clone()),
            Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
            None | Some(Value::Null) => Some("None".into()),
            _ => None,
        }
    };
    let mut standing = vec![];
    let mut down = vec![];
    let mut dead = vec![];
    for c in &combatants {
        let up = !combat_is_out(c, rules)? && !(num(c, "hp")? <= 0 && num(c, "max_hp")? > 0);
        if up {
            standing.push(c);
        } else if c.get("status").and_then(|v| v.as_str()) == Some("dead") {
            dead.push(c);
        } else {
            down.push(c);
        }
    }
    let hp_label = rules["hp_label"].as_str()?;
    let mut lines = vec![format!("⚔ {} — ended in round {} ({}).", name(&Value::Object(cs.clone()))?,
                                 cs.get("round_num").and_then(|v| v.as_i64()).filter(|n| *n != 0).unwrap_or(1), rules["label"].as_str()?)];
    if !standing.is_empty() {
        let parts: Option<Vec<String>> = standing.iter().map(|c| Some(format!("{} ({}/{} {hp_label})", name(c)?,
            c.get("hp").map_or(Some(0), |v| v.as_i64())?, c.get("max_hp").map_or(Some(0), |v| v.as_i64())?))).collect();
        lines.push(format!("Standing: {}.", parts?.join(", ")));
    }
    if !down.is_empty() {
        lines.push(format!("Down: {}.", down.iter().map(|c| name(c)).collect::<Option<Vec<_>>>()?.join(", ")));
    }
    if !dead.is_empty() {
        lines.push(format!("Dead: {}.", dead.iter().map(|c| name(c)).collect::<Option<Vec<_>>>()?.join(", ")));
    }
    let log: Vec<Value> = match serde_json::from_str::<Value>(cs.get("log_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => a,
        Ok(_) => return None, // iterating a non-list: Python's
        Err(_) => vec![],
    };
    let mut notable = vec![];
    for e in &log {
        let Some(o) = e.as_object() else { continue };
        if !py_truthy(o.get("text")) {
            continue;
        }
        let text = o.get("text")?.as_str()?.to_string();
        if ["—", "↶", "↷"].iter().any(|p| text.starts_with(p)) {
            continue;
        }
        if [" is down", " is Broken", "Shattered", "dies", "executed", "Wound", "Presses On", "takes "].iter().any(|w| text.contains(w)) {
            let round = match o.get("round") {
                None => "1".to_string(),
                Some(Value::Number(n)) if n.is_i64() => n.to_string(),
                Some(Value::String(t)) => t.clone(),
                _ => return None,
            };
            notable.push(format!("R{round} {text}"));
        }
    }
    if !notable.is_empty() {
        let skip = notable.len().saturating_sub(10);
        lines.push(format!("Highlights: {}", notable[skip..].join("; ")));
    }
    Some(lines.join("\n"))
}

fn combat_finish(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let cs = combat_scoped(c, ids[0])?;
    if py_truthy(cs.get("is_template")) {
        return None;
    }
    if !cs.get("finished_at").is_none_or(|v| v.is_null()) {
        return json_response(&json!({"ok": true, "already": true}));
    }
    let text = combat_summary(&cs)?;
    let wid = c.world_id()?;
    let now = orm::now_stamp();
    let fact = orm::insert(&c.db, "facts", &[("world_id", Sql::Integer(wid)), ("game_session_id", cs.get("game_session_id").and_then(|v| v.as_i64()).map_or(Sql::Null, Sql::Integer)),
        ("content", s(&text)), ("visible_to_players", Sql::Integer(0)), ("tags", s("combat")), ("author_id", Sql::Integer(c.p.user_id)), ("updated_at", s(&now))])?;
    orm::update(&c.db, "combat_sessions", ids[0], &[("finished_at", s(&now))])?;
    combat_touch(c, &cs)?;
    orm::touch(&c.db, wid)?;
    json_response(&json!({"ok": true, "fact_id": fact}))
}

fn combat_reopen(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let cs = combat_scoped(c, ids[0])?;
    orm::update(&c.db, "combat_sessions", ids[0], &[("finished_at", Sql::Null)])?;
    combat_touch(c, &cs)?;
    json_response(&json!({"ok": true}))
}

/// `_fresh(c, keep_hp)`: a combatant as it starts a fight
fn combat_fresh(c: &Value, keep_hp: bool) -> Option<Value> {
    let mut c = c.as_object()?.clone();
    c.insert("id".into(), json!(new_cid()));
    let pc = c.get("source").and_then(|v| v.as_str()) == Some("pc");
    if !keep_hp {
        let hp = c.get("max_hp").or_else(|| c.get("hp")).cloned().unwrap_or(json!(0));
        c.insert("hp".into(), hp);
        let shock = if pc { c.get("shock").cloned().unwrap_or(json!(0)) } else { c.get("max_shock").cloned().unwrap_or(json!(0)) };
        c.insert("shock".into(), shock);
        if let Some(Value::Object(res)) = c.get_mut("res") {
            for r in res.values_mut() {
                if let Some(r) = r.as_object_mut() {
                    if py_truthy(r.get("max")) {
                        let mx = r.get("max").cloned()?;
                        r.insert("cur".into(), mx);
                    }
                }
            }
        }
    }
    for (k, v) in [("temp_hp", json!(0)), ("conditions", json!([])), ("cond_dur", json!({})), ("used", json!({})),
                   ("saves", json!({"ok": 0, "fail": 0, "ko": 0})), ("status", json!("")), ("press_on", json!(false))] {
        c.insert(k.into(), v);
    }
    if !pc {
        c.insert("initiative".into(), json!(0));
        c.insert("tiebreak".into(), json!(0));
    }
    Some(Value::Object(c))
}

/// `_copy_encounter`: the new encounter's id (`with_party`: the world's characters not in it yet are added - native sheets only)
fn combat_copy(c: &Ctx, src: &Map<String, Value>, name: &str, npcs_only: bool, template: bool) -> Option<i64> {
    combat_copy_with(c, src, name, npcs_only, template, false)
}

/// `pc_to_combatant(pc, db)` for a native (Neon & Dragons / Worm) sheet; None for a custom system's (its vital and extra tracks come
/// from the template's sheet system: Python's)
/// A character's numbers in a fight: (hp, max_hp, res) - `_vital_track` (a custom system's HP track) or the HP column, and
/// `_extra_tracks` (PP / MP for N&D; a custom system's other resource tracks)
fn pc_fight_numbers(db: &Connection, pc: &Map<String, Value>) -> Option<(Value, Value, Value)> {
    let (hp_max, _, pp, mp, native) = pc_maxima(db, pc)?;
    if native {
        return Some((json!(col_int(pc, "current_hp")), json!(hp_max),
            json!({"pp": {"cur": col_int(pc, "pp_current"), "max": pp, "label": "PP"}, "mp": {"cur": col_int(pc, "mp_current"), "max": mp, "label": "MP"}})));
    }
    let Some(tpl) = crate::sheets::pc_template(db, pc)? else {
        return Some((json!(col_int(pc, "current_hp")), json!(hp_max), json!({})));
    };
    let cf = crate::sheets::custom_fields(pc)?;
    let hp_id = tpl.meta()?.0;
    let mut res = Map::new();
    for t in tpl.tracks(&cf, true)? {
        if hp_id.as_deref().is_some_and(|h| t["id"] == json!(h)) {
            continue;
        }
        let mx = t["max"].as_i64()?;
        res.insert(t["id"].as_str()?.to_string(), json!({"cur": t["current"], "max": mx, "label": t["label"]}));
    }
    Some(match tpl.hp_track(&cf)? {
        Some(v) => (v["current"].clone(), v["max"].clone(), Value::Object(res)),
        None => (json!(col_int(pc, "current_hp")), json!(hp_max), Value::Object(res)),
    })
}

fn pc_combatant(c: &Ctx, pc: &Map<String, Value>) -> Option<Value> {
    pc_combatant_db(&c.db, pc)
}

/// `pc_to_combatant(pc, db)` without a request: what a character's sheet says right now, shaped as a combatant
pub(crate) fn pc_combatant_db(db: &Connection, pc: &Map<String, Value>) -> Option<Value> {
    let (_, shock, _, _, _) = pc_maxima(db, pc)?;
    let (hp, max_hp, res) = pc_fight_numbers(db, pc)?;
    let stats = stat_values(pc)?;
    let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
    let conds: Vec<Value> = match serde_json::from_str::<Value>(pc.get("conditions_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => a.into_iter().filter(|x| x.is_string()).collect(),
        Ok(_) | Err(_) => vec![],
    };
    Some(json!({"res": res, "id": new_cid(), "name": pc.get("name")?, "source": "pc", "pc_id": pc.get("id")?, "entity_id": null, "initiative": 0,
                "init_bonus": get("dex") + get("itu"), "max_hp": max_hp, "hp": hp, "max_shock": shock,
                "shock": col_int(pc, "shock_current"), "armor": 0, "conditions": conds, "notes": ""}))
}

/// `entity_to_combatant`: health / armor / speed read from the entity's fields the way the creature templates name them
pub(crate) fn entity_combatant(e: &Map<String, Value>) -> Option<Value> {
    let raw = e.get("custom_fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}");
    let Value::Object(fields) = canonical_json(raw)? else { return None }; // not an object: Python's error
    let int_or = |v: Option<&Value>, d: i64| -> Option<i64> {
        match json_py_int(v)? {
            Err(()) => Some(d),
            Ok(n) => i64::try_from(n).ok(),
        }
    };
    let pick = |keys: &[&str], d: i64| -> Option<i64> {
        for k in keys {
            match fields.get(*k) {
                None | Some(Value::Null) => continue,
                Some(Value::String(t)) if t.is_empty() => continue,
                v => return int_or(v, d),
            }
        }
        Some(d)
    };
    let health = pick(&["health", "hp", "flesh", "max_hp", "max_health", "hit_points"], 5)?;
    Some(json!({"id": new_cid(), "name": e.get("name")?, "source": "entity", "pc_id": null, "entity_id": e.get("id")?, "initiative": 0,
                "init_bonus": pick(&["speed", "initiative", "init"], 0)?, "max_hp": health, "hp": health, "max_shock": 0, "shock": 0,
                "armor": int_or(fields.get("armor"), 0)?, "conditions": [], "notes": ""}))
}

/// `party_launch_combat` (full party access): a new encounter with every member in it
fn party_launch_combat(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (p, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    let mut combatants = vec![];
    for (table, field) in [("player_characters", "member_pc_ids_json"), ("entities", "member_entity_ids_json")] {
        let ids_in = int_list(p.get(field))?;
        if ids_in.is_empty() {
            continue;
        }
        let marks: Vec<String> = ids_in.iter().map(|i| i.to_string()).collect();
        let mut st = c.db.prepare_cached(&format!("SELECT * FROM {table} WHERE id IN ({}) ORDER BY id", marks.join(","))).ok()?;
        let rows: Vec<Map<String, Value>> = st.query_map([], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        for r in &rows {
            combatants.push(if table == "entities" { entity_combatant(r)? } else { pc_combatant(c, r)? });
        }
    }
    let wid = p.get("world_id")?.as_i64()?;
    let name = format!("{} Encounter", p.get("name").and_then(|v| v.as_str()).unwrap_or("None"));
    let id = orm::insert(&c.db, "combat_sessions", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("party_id", Sql::Integer(ids[0])),
        ("combatants_json", s(&nd_render::py_dumps(&Value::Array(combatants))))])?;
    orm::touch(&c.db, wid)?;
    json_response(&json!({"redirect": format!("/combat/{id}")}))
}

fn combat_copy_with(c: &Ctx, src: &Map<String, Value>, name: &str, npcs_only: bool, template: bool, with_party: bool) -> Option<i64> {
    let rows: Vec<Value> = match serde_json::from_str::<Value>(src.get("combatants_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => a.into_iter().filter(|x| x.is_object()).collect(),
        Ok(_) => vec![],
        Err(_) => return None,
    };
    let mut fresh = vec![];
    for r in rows.iter().filter(|r| !(npcs_only && r.get("source").and_then(|v| v.as_str()) == Some("pc"))) {
        fresh.push(combat_fresh(r, r.get("source").and_then(|v| v.as_str()) == Some("pc"))?);
    }
    if with_party {
        let have: Vec<Value> = fresh.iter().filter_map(|f| f.get("pc_id").filter(|v| py_truthy(Some(v))).cloned()).collect();
        let wid = src.get("world_id")?.as_i64()?;
        let mut st = c.db.prepare_cached("SELECT * FROM player_characters WHERE world_id = ?1 ORDER BY name").ok()?;
        let pcs: Vec<Map<String, Value>> = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        for pc in &pcs {
            if !have.iter().any(|h| Some(h) == pc.get("id")) {
                fresh.push(pc_combatant(c, pc)?);
            }
        }
    }
    let mut body = Map::new();
    body.insert("combatants".into(), Value::Array(fresh));
    let state = cs_normalize(&body).ok()?;
    let mode = match serde_json::from_str::<Value>(src.get("turn_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}")) {
        Ok(Value::Object(t)) => match t.get("mode").and_then(|m| m.as_str()) { Some(m @ ("initiative" | "fluid")) => m.to_string(), _ => String::new() },
        Ok(_) | Err(_) => String::new(),
    };
    let party = if template { Sql::Null } else { src.get("party_id").and_then(|v| v.as_i64()).map_or(Sql::Null, Sql::Integer) };
    orm::insert(&c.db, "combat_sessions", &[("world_id", Sql::Integer(src.get("world_id")?.as_i64()?)), ("name", s(&take_chars(name, 256))),
        ("ruleset", s(src.get("ruleset").and_then(|v| v.as_str()).unwrap_or(""))), ("is_template", Sql::Integer(template as i64)),
        ("combatants_json", s(&nd_render::py_dumps(&state["combatants"]))), ("party_id", party),
        ("turn_json", s(&nd_render::py_dumps(&json!({"active_id": null, "acted": [], "picker": null, "mode": mode}))))])
}

fn combat_duplicate(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let cs = combat_scoped(c, ids[0])?;
    let name = format!("{} (again)", cs.get("name").and_then(|v| v.as_str())?);
    let id = combat_copy(c, &cs, &name, false, false)?;
    redirect(&format!("/combat/{id}"))
}

fn combat_save_template(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let cs = combat_scoped(c, ids[0])?;
    let name = nd_render::text::py_split_join(f.get("name").unwrap_or(""));
    let name = if name.is_empty() { cs.get("name").and_then(|v| v.as_str())?.to_string() } else { name };
    combat_copy(c, &cs, &name, true, true)?;
    redirect("/combat")
}

fn combat_run_template(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let tpl = combat_scoped(c, ids[0])?;
    if !py_truthy(tpl.get("is_template")) {
        return None;
    }
    let id = combat_copy_with(c, &tpl, tpl.get("name").and_then(|v| v.as_str())?, false, false, true)?;
    redirect(&format!("/combat/{id}"))
}

// ── nd-cartographer integration: encounter templates + one-click "play this map" ──

/// `default_ruleset(db, world_id)`: Hunt / Asterion if a character's sheet plays one, else Neon & Dragons.
pub(crate) fn world_default_ruleset(db: &Connection, wid: i64) -> Option<String> {
    let by_slug = nd_render::app::data().get("combat_template_rulesets")?.as_object()?.clone();
    let mut st = db.prepare_cached("SELECT t.slug FROM player_characters p LEFT JOIN sheet_templates t ON t.id = p.sheet_template_id WHERE p.world_id = ?1 ORDER BY p.id").ok()?;
    let slugs: Vec<Option<String>> = st.query_map([wid], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    let hit = slugs.iter().flatten().find_map(|s| by_slug.get(s).and_then(|r| r.as_str()).filter(|r| *r == "hunt" || *r == "asterion"));
    Some(hit.unwrap_or("nd").to_string())
}

/// `manual_combatant(name)`: a creature the world has no entity for yet (10 hp, no tracks).
pub(crate) fn manual_combatant(name: &str) -> Value {
    json!({"id": new_cid(), "name": if name.is_empty() { "Combatant" } else { name }, "source": "manual",
           "pc_id": null, "entity_id": null, "initiative": 0, "max_hp": 10, "hp": 10, "max_shock": 0,
           "shock": 0, "armor": 0, "conditions": [], "notes": ""})
}

/// Split a creature line "name xN" into (name, count) — N copies, capped at 20.
fn parse_creature_line(line: &str) -> (String, i64) {
    let line = line.trim();
    if let Some((name, n)) = line.rsplit_once(" x").or_else(|| line.rsplit_once(" X")) {
        if let Ok(count) = n.trim().parse::<i64>() {
            return (name.trim().to_string(), count.clamp(1, 20));
        }
    }
    (line.to_string(), 1)
}

/// `POST /api/combat/templates` (app/routers/combat.py::api_combat_template_create):
/// a reusable encounter template from a room's creature lines. GM-only. The
/// nd-cartographer studio calls this after publishing a map (plan 21.3).
fn api_combat_template_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "GM access required"));
    }
    let wid = c.world_id()?;
    let body = c.json()?;
    let name = take_chars(body.get("name").and_then(|v| v.as_str()).unwrap_or("").trim(), 256);
    if name.is_empty() {
        return Some(bad400("name required"));
    }
    let creatures = body.get("creatures").and_then(|v| v.as_array())?;
    if creatures.is_empty() || creatures.len() > 20 {
        return Some(bad400("creatures must be a list of 1-20 lines"));
    }
    let mut lines = vec![];
    for cr in creatures {
        let Some(t) = cr.as_str() else { return Some(bad400("each creature line is 1-80 chars")) };
        let t = t.trim();
        if t.is_empty() || t.len() > 80 {
            return Some(bad400("each creature line is 1-80 chars"));
        }
        lines.push(t.to_string());
    }
    let known = nd_render::app::data().get("combat_rulesets")?.as_object()?.clone();
    let ruleset = body.get("ruleset").and_then(|v| v.as_str()).filter(|r| known.contains_key(*r))
        .map(String::from).or_else(|| world_default_ruleset(&c.db, wid)).unwrap_or_else(|| "nd".into());
    let mut combatants = vec![];
    for line in &lines {
        let (cname, count) = parse_creature_line(line);
        for _ in 0..count {
            combatants.push(manual_combatant(&take_chars(&cname, 80)));
        }
    }
    let id = orm::insert(&c.db, "combat_sessions", &[("world_id", Sql::Integer(wid)), ("name", s(&name)),
        ("ruleset", s(&ruleset)), ("combatants_json", s(&nd_render::py_dumps(&Value::Array(combatants.clone())))),
        ("is_template", Sql::Integer(1))])?;
    orm::touch(&c.db, wid)?;
    json_response(&json!({"id": id, "name": name, "combatants": combatants.len()}))
}

/// The play manifest nd-cartographer publishes per room (NPCs + treasure), kept
/// beside the data folder so no schema change is needed.
fn play_manifest_path(cfg: &Config, slug: &str) -> std::path::PathBuf {
    cfg.accel_root.join("play-manifests").join(format!("{slug}.json"))
}
fn read_play_manifest(cfg: &Config, slug: &str) -> Value {
    std::fs::read(play_manifest_path(cfg, slug)).ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}

/// `POST /api/maps/schematic/{slug}/play-manifest`: store the per-room play data
/// (creatures + loot) the studio sends after publishing. GM / assistant.
fn sc_play_manifest(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    let body = c.json()?;
    let rooms = body.get("rooms").and_then(|v| v.as_array())?;
    let path = play_manifest_path(c.cfg, slug);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    let payload = json!({"rooms": rooms, "world_id": sc.get("world_id")});
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, payload.to_string()).ok()?;
    std::fs::rename(&tmp, &path).ok()?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true, "rooms": rooms.len()}))
}

/// Room centres (picture px) keyed by room name, decoded from the published
/// rooms_json (row-major run-length cells). Used to place NPC / item tokens.
fn room_centers(sc: &Map<String, Value>) -> std::collections::HashMap<String, (f64, f64)> {
    let mut out = std::collections::HashMap::new();
    let rooms: Value = serde_json::from_str(sc.get("rooms_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}")).unwrap_or_else(|_| json!({}));
    let cell = rooms.get("cell").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cols = rooms.get("cols").and_then(|v| v.as_i64()).unwrap_or(0);
    let (ox, oy) = (rooms.get("ox").and_then(|v| v.as_f64()).unwrap_or(0.0), rooms.get("oy").and_then(|v| v.as_f64()).unwrap_or(0.0));
    let spaces = rooms.get("spaces").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let cells = rooms.get("cells").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    if cell <= 0.0 || cols <= 0 {
        return out;
    }
    let mut sums: std::collections::HashMap<i64, (f64, f64, i64)> = std::collections::HashMap::new();
    let (mut idx, mut i) = (0i64, 0usize);
    while i + 1 < cells.len() {
        let sid = cells[i].as_i64().unwrap_or(0);
        let run = cells[i + 1].as_i64().unwrap_or(0).max(0);
        for _ in 0..run {
            let e = sums.entry(sid).or_insert((0.0, 0.0, 0));
            e.0 += (idx % cols) as f64;
            e.1 += (idx / cols) as f64;
            e.2 += 1;
            idx += 1;
        }
        i += 2;
    }
    for sp in &spaces {
        let sid = sp.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let name = sp.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if let Some((sx, sy, n)) = sums.get(&sid) {
            if *n > 0 && !name.is_empty() {
                out.insert(name.to_string(), ((sx / *n as f64 + 0.5) * cell + ox, (sy / *n as f64 + 0.5) * cell + oy));
            }
        }
    }
    out
}

/// Resolve a creature name to a world entity (character / creature), case-insensitive.
pub(crate) fn find_creature_entity(db: &Connection, wid: i64, name: &str) -> Option<Map<String, Value>> {
    let mut st = db.prepare_cached("SELECT * FROM entities WHERE world_id = ?1 AND kind IN ('character','creature') ORDER BY id").ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    rows.into_iter().find(|e| e.get("name").and_then(|v| v.as_str()).map(|n| n.eq_ignore_ascii_case(name)).unwrap_or(false))
}

/// `POST /api/maps/schematic/{slug}/play`: turn a published map into a live
/// tactical scene in one click — a combat with the party's PCs, the rooms' NPCs
/// (resolved to world entities where they exist) and item tokens for the loot,
/// linked to the schematic and placed on it. Body `{party_id?, ruleset?}`.
fn sc_play(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    let (wid, scid) = (sc.get("world_id")?.as_i64()?, sc.get("id")?.as_i64()?);
    let body = c.json().unwrap_or_default();
    let party_id = body.get("party_id").and_then(|v| v.as_i64());
    let ruleset = body.get("ruleset").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
        .map(String::from).or_else(|| world_default_ruleset(&c.db, wid)).unwrap_or_else(|| "nd".into());
    let manifest = read_play_manifest(c.cfg, slug);
    let rooms = manifest.get("rooms").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let centers = room_centers(&sc);
    let cw = sc.get("canvas_width").and_then(|v| v.as_i64()).filter(|v| *v != 0).map(|v| v as f64).unwrap_or(2000.0);
    let ch = sc.get("canvas_height").and_then(|v| v.as_i64()).filter(|v| *v != 0).map(|v| v as f64).unwrap_or(1500.0);
    let (pcx, pcy) = (cw / 2.0, ch / 2.0);

    let mut combatants: Vec<Value> = vec![];
    let mut positions: Vec<(f64, f64)> = vec![];
    let mut items: Vec<(String, i64, f64, f64)> = vec![];

    // The party's PCs, else every character in the world.
    let pc_rows: Vec<Map<String, Value>> = if let Some(pid) = party_id {
        let p = row(&c.db, "SELECT * FROM parties WHERE id = ?1", pid)?;
        let ids = int_list(p.get("member_pc_ids_json"))?;
        let mut rows = vec![];
        for id in ids {
            if let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id) {
                rows.push(pc);
            }
        }
        rows
    } else {
        let mut st = c.db.prepare_cached("SELECT * FROM player_characters WHERE world_id = ?1 ORDER BY name").ok()?;
        let rows: Vec<Map<String, Value>> = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        rows
    };
    for pc in &pc_rows {
        combatants.push(pc_combatant(c, pc)?);
        positions.push((pcx, pcy));
    }
    // NPCs and loot, room by room.
    for room in &rooms {
        let rname = room.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let (cx, cy) = centers.get(rname).copied().unwrap_or((pcx, pcy));
        if let Some(creatures) = room.get("creatures").and_then(|v| v.as_array()) {
            for line in creatures {
                let Some(line) = line.as_str() else { continue };
                let (cname, count) = parse_creature_line(line);
                if cname.is_empty() {
                    continue;
                }
                for _ in 0..count {
                    let cb = match find_creature_entity(&c.db, wid, &cname) {
                        Some(e) => entity_combatant(&e)?,
                        None => manual_combatant(&cname),
                    };
                    combatants.push(cb);
                    positions.push((cx, cy));
                }
            }
        }
        if let Some(loot) = room.get("loot").and_then(|v| v.as_array()) {
            for l in loot {
                let name = l.get("name").and_then(|v| v.as_str()).unwrap_or("Treasure").to_string();
                let qty = l.get("qty").and_then(|v| v.as_i64()).unwrap_or(1).clamp(1, 999);
                items.push((name, qty, cx, cy));
            }
        }
    }
    if combatants.is_empty() && items.is_empty() {
        return Some(bad400("Nothing to play: publish a map with encounters first"));
    }
    let mut st = Map::new();
    st.insert("combatants".into(), Value::Array(combatants));
    let state = cs_normalize(&st).ok()?;
    let norm = state.get("combatants").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let name = take_chars(&format!("{} — played", sc.get("name").and_then(|v| v.as_str()).unwrap_or("Map")), 256);
    let cid = orm::insert(&c.db, "combat_sessions", &[("world_id", Sql::Integer(wid)), ("name", s(&name)),
        ("ruleset", s(&ruleset)), ("combatants_json", s(&nd_render::py_dumps(&Value::Array(norm.clone())))),
        ("party_id", party_id.map_or(Sql::Null, Sql::Integer))])?;
    orm::update(&c.db, "schematics", scid, &[("combat_session_id", Sql::Integer(cid))])?;

    // Tokens: one per combatant (PCs clustered at the centre, NPCs in their rooms),
    // plus an item token per loot entry.
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let Value::Array(mut elements) = canonical_json(raw)? else { return None };
    let mut n = 0i64;
    for (i, cb) in norm.iter().enumerate() {
        let source = cb.get("source").and_then(|v| v.as_str()).unwrap_or("manual");
        let (x, y) = if source == "pc" {
            (pcx + ((n % 5) * 45 - 90) as f64, pcy + ((n / 5) * 45 - 45) as f64)
        } else {
            positions.get(i).copied().unwrap_or((pcx, pcy))
        };
        let mut m = Map::new();
        m.insert("id".into(), json!(format!("{:08x}", rand::random::<u32>())));
        m.insert("type".into(), json!("token"));
        m.insert("x".into(), json!(x));
        m.insert("y".into(), json!(y));
        m.insert("r".into(), json!(20));
        m.insert("layer".into(), json!("Tracks"));
        m.insert("combatant_id".into(), cb.get("id").cloned().unwrap_or(Value::Null));
        m.insert("source".into(), json!(source));
        m.insert("pc_id".into(), cb.get("pc_id").cloned().unwrap_or(Value::Null));
        m.insert("entity_id".into(), cb.get("entity_id").cloned().unwrap_or(Value::Null));
        m.insert("name".into(), cb.get("name").cloned().unwrap_or(json!("Combatant")));
        m.insert("color".into(), json!(match source { "pc" => "#4488ff", "entity" => "#e63946", _ => "#888888" }));
        m.insert("hp".into(), cb.get("hp").cloned().unwrap_or(json!(0)));
        m.insert("max_hp".into(), cb.get("max_hp").cloned().unwrap_or(json!(0)));
        m.insert("conditions".into(), json!([]));
        m.insert("visible_to_players".into(), json!(matches!(source, "pc" | "entity")));
        elements.push(Value::Object(m));
        n += 1;
    }
    for (iname, qty, x, y) in &items {
        let mut m = Map::new();
        m.insert("id".into(), json!(format!("{:08x}", rand::random::<u32>())));
        m.insert("type".into(), json!("token"));
        m.insert("x".into(), json!(x + 30.0));
        m.insert("y".into(), json!(y + 30.0));
        m.insert("r".into(), json!(16));
        m.insert("layer".into(), json!("Tracks"));
        m.insert("source".into(), json!("item"));
        m.insert("name".into(), json!(if *qty > 1 { format!("{iname} x{qty}") } else { iname.clone() }));
        m.insert("quantity".into(), json!(qty));
        m.insert("color".into(), json!("#f4a261"));
        m.insert("visible_to_players".into(), json!(true));
        elements.push(Value::Object(m));
    }
    let list = Value::Array(elements.into_iter().collect());
    orm::update(&c.db, "schematics", scid, &[("elements_json", s(&nd_render::py_dumps(&list)))])?;
    orm::touch(&c.db, wid)?;
    json_response(&json!({
        "ok": true, "combat_id": cid, "slug": slug,
        "editor": format!("/maps/schematic/{slug}"),
        "player_view": format!("/maps/schematic/{slug}/view"),
        "tv": format!("/display/map/{slug}"),
        "tracker": format!("/combat/{cid}"),
    }))
}

/// `_as_int(v, default)`: int(v), else the default (text int() reads its own way: Python's)
fn as_int(v: Option<&Value>, default: i64) -> Option<i64> {
    Some(match v {
        None | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => default,
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i,
            None => {
                let f = n.as_f64()?;
                if !f.is_finite() || f.abs() > 1e15 {
                    return None;
                }
                f.trunc() as i64
            }
        },
        Some(Value::String(t)) => match py_int_text(t) {
            Ok(i) => i,
            Err(PyErr::Value) => default,
            Err(_) => return None,
        },
    })
}

fn combat_sync_characters(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let cs = combat_scoped(c, ids[0])?;
    let wid = cs.get("world_id")?.as_i64()?;
    let combatants: Vec<Value> = match serde_json::from_str::<Value>(cs.get("combatants_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => a.into_iter().filter(|x| x.is_object()).collect(),
        Ok(_) => vec![],
        Err(_) => return None,
    };
    let (mut synced, mut skipped) = (vec![], vec![]);
    for cb in &combatants {
        let name = cb.get("name").cloned().unwrap_or(Value::Null);
        if cb.get("source").and_then(|v| v.as_str()) != Some("pc") || !py_truthy(cb.get("pc_id")) {
            skipped.push(name);
            continue;
        }
        let pid = cb.get("pc_id")?.as_i64()?; // a pc_id Python would compare as something else: Python's
        let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", pid).filter(|p| p.get("world_id").and_then(|v| v.as_i64()) == Some(wid)) else {
            skipped.push(name);
            continue;
        };
        let (mhp, mshock, mpp, mmp, native) = pc_maxima(&c.db, &pc)?;
        if !native {
            return None; // the custom system's tracks: Python's
        }
        let mut set: Vec<(&str, Sql)> = vec![];
        let max_hp = if mhp != 0 { mhp } else { as_int(cb.get("max_hp"), 0)? };
        set.push(("current_hp", Sql::Integer(as_int(cb.get("hp"), col_int(&pc, "current_hp"))?.min(max_hp).max(0))));
        let res = cb.get("res").and_then(|r| r.as_object()).cloned().unwrap_or_default();
        for (key, top, col) in [("pp", mpp, "pp_current"), ("mp", mmp, "mp_current")] {
            if let Some(r) = res.get(key).and_then(|r| r.as_object()) {
                let v = if top != 0 { as_int(r.get("cur"), col_int(&pc, col))?.min(top).max(0) } else { as_int(r.get("cur"), 0)?.max(0) };
                set.push((col, Sql::Integer(v)));
            }
        }
        set.push(("shock_current", Sql::Integer(as_int(cb.get("shock"), col_int(&pc, "shock_current"))?.min(mshock).max(0))));
        let conds = clean_conditions(cb.get("conditions").unwrap_or(&Value::Null))?;
        set.push(("conditions_json", s(&nd_render::py_dumps(&json!(conds)))));
        orm::update(&c.db, "player_characters", pid, &set)?;
        synced.push(pc.get("name").cloned().unwrap_or(Value::Null));
    }
    orm::touch(&c.db, wid)?;
    json_response(&json!({"synced": synced, "skipped": skipped}))
}

// ── the second screen (app/routers/display.py): the stage of each world lives in shared_state under stage:<world> ──

fn stage_blank() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("seq".into(), json!(0));
    m.insert("current".into(), Value::Null);
    m.insert("recent".into(), json!([]));
    m
}

/// `shared_state.update_json("stage:<w>", fn)` inside the request's transaction; the new state
fn stage_update(c: &Ctx, wid: i64, f: impl FnOnce(&mut Map<String, Value>) -> Option<()>) -> Option<Map<String, Value>> {
    let key = format!("stage:{wid}");
    let row: Option<(Option<String>, i64)> = c.db.query_row("SELECT value, n FROM shared_state WHERE key = ?1", [&key], |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0)))).ok();
    let mut st = match row.as_ref().and_then(|(v, _)| v.as_deref()).filter(|v| !v.is_empty()) {
        Some(v) => match serde_json::from_str::<Value>(v).ok()? {
            Value::Object(o) => o,
            _ => return None,
        },
        None => stage_blank(),
    };
    f(&mut st)?;
    let blob = nd_render::py_dumps(&Value::Object(st.clone()));
    match row {
        None => c.db.execute("INSERT OR IGNORE INTO shared_state(key, value, n) VALUES (?1, ?2, 1)", rusqlite::params![key, blob]).ok()?,
        Some(_) => c.db.execute("UPDATE shared_state SET value = ?2, n = n + 1 WHERE key = ?1", rusqlite::params![key, blob]).ok()?,
    };
    orm::touch(&c.db, wid)?;
    Some(st)
}

/// `safe_image_url`: a site-local /path or an http(s) address that can only load as a picture, else ""
fn safe_image_url(v: Option<&Value>) -> String {
    let Some(Value::String(u)) = v else { return String::new() };
    let u = strip(u);
    let clean = |t: &str| !t.chars().any(|ch| crate::markup::py_space(ch) || ch < ' ' || ch == '\\');
    let local = u.starts_with('/') && !u.starts_with("//") && clean(&u);
    let lower = u.to_ascii_lowercase();
    let abs = ["http://", "https://"].iter().find(|p| lower.starts_with(*p)).is_some_and(|p| u.len() > p.len() && clean(&u[p.len()..]));
    if local || abs { u } else { String::new() }
}

/// `_text(value, cap)`
fn stage_text(v: Option<&Value>, cap: usize) -> String {
    match v {
        Some(Value::String(t)) => take_chars(&strip(t), cap),
        _ => String::new(),
    }
}

/// `_build_item`; None for a text card (rendered with markdown2: Python's) and every refusal
/// `_build_item`: Ok(item); Err(Some(response)) is Python's error answer; Err(None) declines (a value
/// this port would read differently)
fn stage_item(c: &Ctx, wid: i64, b: &Map<String, Value>) -> Result<Value, Option<Response<Body>>> {
    use crate::ai_more::detail;
    let plain_id = |k: &str| match b.get(k) {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::Bool(x)) => Some(*x as i64), // a bool is an int to isinstance(): Python's
        _ => None,
    };
    let not_found = |m: &str| Err(Some(detail(StatusCode::NOT_FOUND, m.to_string())));
    let bad_request = |m: &str| Err(Some(detail(StatusCode::BAD_REQUEST, m.to_string())));
    match b.get("kind").and_then(|k| k.as_str()) {
        Some("combat") => {
            let Some(id) = plain_id("combat_id") else { return not_found("Encounter not found") };
            let Some(cs) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", id) else { return not_found("Encounter not found") };
            if cs.get("world_id").and_then(|v| v.as_i64()) != Some(wid) || py_truthy(cs.get("is_template")) {
                return not_found("Encounter not found");
            }
            Ok(json!({"kind": "map", "url": format!("/display/combat/{id}"), "title": stage_text(cs.get("name"), 200), "source": {"type": "combat", "id": id}}))
        }
        Some("map") => {
            let Some(slug) = b.get("slug").and_then(|v| v.as_str()) else { return not_found("Map not found") };
            let Some(sc) = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok() else { return not_found("Map not found") };
            if sc.get("world_id").and_then(|v| v.as_i64()) != Some(wid) || (py_truthy(sc.get("is_html")) && py_truthy(sc.get("html_file"))) {
                return not_found("Map not found");
            }
            let Some(sl) = sc.get("slug").and_then(|v| v.as_str()) else { return Err(None) };
            Ok(json!({"kind": "map", "url": format!("/display/map/{sl}"), "title": stage_text(sc.get("name"), 200), "source": {"type": "map", "slug": sl}}))
        }
        Some("entity") => {
            let Some(id) = plain_id("entity_id") else { return not_found("Entity not found") };
            let Some(e) = row(&c.db, "SELECT * FROM entities WHERE id = ?1", id) else { return not_found("Entity not found") };
            if e.get("world_id").and_then(|v| v.as_i64()) != Some(wid) {
                return not_found("Entity not found");
            }
            let image = safe_image_url(Some(&json!(e.get("image_url").and_then(|v| v.as_str()).unwrap_or(""))));
            if b.get("mode").and_then(|m| m.as_str()) == Some("text") || image.is_empty() {
                return Err(None); // the text card: Python's
            }
            Ok(json!({"kind": "image", "url": image, "title": stage_text(e.get("name"), 200),
                      "caption": stage_text(Some(&json!(e.get("summary").and_then(|v| v.as_str()).unwrap_or(""))), 600), "source": {"type": "entity", "id": id}}))
        }
        Some("image") => {
            let url = safe_image_url(b.get("url"));
            if url.is_empty() {
                return bad_request("That image address is not allowed");
            }
            Ok(json!({"kind": "image", "url": url, "title": stage_text(b.get("title"), 200), "caption": stage_text(b.get("caption"), 600), "source": {"type": "image"}}))
        }
        Some(k @ ("audio" | "video")) => {
            let url = safe_image_url(b.get("url"));
            if url.is_empty() {
                return bad_request(&format!("That {k} address is not allowed"));
            }
            Ok(json!({"kind": k, "url": url, "title": stage_text(b.get("title"), 200), "caption": stage_text(b.get("caption"), 600), "source": {"type": k}}))
        }
        Some("text") => {
            // _text(value, cap): "" for anything but a string
            let text = match b.get("text") {
                Some(Value::String(t)) => t.trim().chars().take(20000).collect::<String>(),
                _ => String::new(),
            };
            if text.is_empty() {
                return bad_request("Nothing to show");
            }
            let title = match b.get("title") {
                Some(Value::String(t)) => t.trim().chars().take(200).collect::<String>(),
                _ => String::new(),
            };
            Ok(json!({"kind": "text", "title": title, "html": nd_render::md::render_md(&text), "source": {"type": "text"}}))
        }
        Some(_) => bad_request("kind must be image, audio, video, text, entity, map or combat"),
        None => bad_request("kind must be image, audio, video, text, entity, map or combat"),
    }
}

fn display_show(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let wid = c.world_id()?;
    let b = c.json()?;
    let item = match stage_item(c, wid, &b) {
        Ok(item) => item,
        Err(Some(resp)) => return Some(resp),
        Err(None) => return None,
    };
    let st = stage_update(c, wid, |st| {
        let seq = st.get("seq")?.as_i64()? + 1;
        st.insert("seq".into(), json!(seq));
        let mut it = item.as_object()?.clone();
        it.insert("id".into(), json!(seq));
        let ts = orm::now_stamp();
        it.insert("ts".into(), json!(format!("{}Z", ts.get(..19)?.replacen(' ', "T", 1))));
        let basis = it.get("url").or_else(|| it.get("html")).and_then(|v| v.as_str()).unwrap_or("").to_string();
        use sha1::Digest;
        let digest = sha1::Sha1::digest(basis.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let key = format!("{}:{}", it.get("kind").and_then(|k| k.as_str()).unwrap_or("None"), &hex[..16]);
        it.insert("key".into(), json!(key));
        let recent: Vec<Value> = st.get("recent")?.as_array()?.iter().filter(|r| r.get("key").and_then(|k| k.as_str()) != Some(key.as_str())).take(11).cloned().collect();
        let mut all = vec![Value::Object(it.clone())];
        all.extend(recent);
        st.insert("current".into(), Value::Object(it));
        st.insert("recent".into(), Value::Array(all));
        Some(())
    })?;
    json_response(&Value::Object(st))
}

fn display_clear(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let wid = c.world_id()?;
    let st = stage_update(c, wid, |st| {
        let seq = st.get("seq")?.as_i64()? + 1;
        st.insert("seq".into(), json!(seq));
        st.insert("current".into(), Value::Null);
        Some(())
    })?;
    json_response(&Value::Object(st))
}

// ── schematic maps, the players' moves (app/main.py schematic_move_own_token / _pickup_item / _buy_item) ──
// Python runs each in BEGIN IMMEDIATE so two players racing for one item cannot both get it; every gateway write runs in BEGIN IMMEDIATE
// too, so the same SQLite lock keeps a request on either server from reading the map while the other writes it.

/// The map by slug and its elements (stored as Python wrote them, every element an object), when the viewer may play on it
/// (`_require_schematic_world_access`: a GM, or a member of the map's world)
fn sc_for_player(c: &Ctx, slug: &str) -> Option<(Map<String, Value>, Vec<Value>)> {
    let sc = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok()?;
    let wid = sc.get("world_id")?.as_i64()?;
    if c.world_id()? != wid {
        return None;
    }
    if py_truthy(sc.get("is_html")) && py_truthy(sc.get("html_file")) {
        return None;
    }
    if !c.p.is_gm {
        let member: Option<i64> = c.db.query_row("SELECT id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1", [wid, c.p.user_id], |r| r.get(0)).ok();
        member?;
    }
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]").to_string();
    let Value::Array(elements) = canonical_json(&raw)? else { return None };
    if !elements.iter().all(|e| e.is_object()) {
        return None;
    }
    Some((sc, elements))
}

fn sc_interaction_revisions(c: &Ctx, sc: &Map<String, Value>, body: &Map<String, Value>) -> Option<Result<crate::interactions::Revisions, Response<Body>>> {
    match crate::interactions::revisions(body) {
        Some(revisions) => {
            if revisions.operation_id.is_none() {
                return Some(Err(bad400("operation_id is required")));
            }
            if revisions.scene_rev.is_none() {
                return Some(Err(bad400("scene_rev is required")));
            }
            if !c.p.is_gm {
                let actor_pc_id = body.get("actor_pc_id").and_then(Value::as_i64)
                    .or_else(|| body.get("pc_id").and_then(Value::as_i64));
                let Some(actor_pc_id) = actor_pc_id.filter(|id| *id > 0) else {
                    return Some(Err(bad400("actor_pc_id is required")));
                };
                let wid = sc.get("world_id").and_then(|v| v.as_i64()).unwrap_or(0);
                let owned = c.db.query_row(
                    "SELECT 1 FROM player_characters WHERE id = ?1 AND world_id = ?2 AND owner_user_id = ?3",
                    rusqlite::params![actor_pc_id, wid, c.p.user_id],
                    |_| Ok(()),
                ).is_ok();
                if !owned {
                    return Some(Err(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours")));
                }
            }
            Some(Ok(revisions))
        },
        None => Some(Err(bad400("scene_rev, combat_rev and operation_id must use supported integer/text types"))),
    }
}

fn sc_interaction_replay(c: &Ctx, sc: &Map<String, Value>, action: crate::interactions::Action,
                         target: &crate::interactions::Target, revisions: &crate::interactions::Revisions) -> Option<Option<Response<Body>>> {
    let Some(operation_id) = revisions.operation_id.as_deref() else { return Some(None) };
    let _ = crate::startup::ensure_schematic_interactions(&c.db);
    let sid = sc.get("id")?.as_i64()?;
    let stored: Option<(String, String, String, i64, i64, String)> = c.db.query_row(
        "SELECT action, target_kind, target_id, http_status, success, result_json
         FROM schematic_interactions WHERE schematic_id = ?1 AND operation_id = ?2 LIMIT 1",
        rusqlite::params![sid, operation_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    ).ok();
    let Some((stored_action, stored_kind, stored_target, status, success, result_json)) = stored else { return Some(None) };
    if stored_action != action.as_str()
        || stored_kind != target.kind.as_str()
        || stored_target != target.id {
        let response = crate::ai_more::detail(
            StatusCode::CONFLICT,
            "Operation id was reused for another interaction".to_string(),
        );
        return Some(Some(response));
    }
    let result = match serde_json::from_str::<Value>(&result_json) {
        Ok(value) => value,
        Err(_) => json!({"ok": success != 0}),
    };
    let status = StatusCode::from_u16(status as u16).unwrap_or(StatusCode::OK);
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-nd-served-by", "gateway");
    if result.is_object() {
        response = response.header(header::VARY, "Cookie");
    }
    Some(Some(response.body(Body::from(nd_render::py_dumps_compact(&result))).ok()?))
}

fn sc_interaction_audit(c: &Ctx, sc: &Map<String, Value>, action: crate::interactions::Action,
                        target: &crate::interactions::Target, revisions: &crate::interactions::Revisions,
                        status: StatusCode, result: &Value) -> Option<()> {
    let _ = crate::startup::ensure_schematic_interactions(&c.db);
    let sid = sc.get("id")?.as_i64()?;
    let wid = sc.get("world_id")?.as_i64()?;
    let operation_id = revisions.operation_id.clone().unwrap_or_else(|| {
        format!("auto-{:08x}-{:08x}-{}", c.p.user_id, sid, rand::random::<u32>())
    });
    let combat_rev = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)
        .and_then(|id| row(&c.db, "SELECT rev FROM combat_sessions WHERE id = ?1", id))
        .and_then(|combat| combat.get("rev").and_then(|v| v.as_i64()))
        .unwrap_or(revisions.combat_rev.unwrap_or(0));
    let scene_rev = scene_rev(sc);
    c.db.execute(
        "INSERT INTO main.schematic_interactions (
            world_id, schematic_id, actor_user_id, operation_id, action, target_kind, target_id,
            scene_rev, combat_rev, http_status, success, status, request_json, result_json, created_at
        ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
        rusqlite::params![
            wid,
            sid,
            c.p.user_id,
            operation_id,
            action.as_str(),
            target.kind.as_str(),
            target.id,
            scene_rev,
            combat_rev,
            status.as_u16() as i64,
            status.is_success() as i64,
            if status.is_success() { "ok" } else { "error" },
            nd_render::py_dumps(&json!({
            "action": action.as_str(),
            "target_kind": target.kind.as_str(),
            "target_id": target.id
        })),
            nd_render::py_dumps(result),
            orm::now_stamp()
        ],
    ).ok()?;
    Some(())
}

fn sc_interaction_stale(c: &Ctx, sc: &Map<String, Value>, revisions: &crate::interactions::Revisions,
                        combat_detail: bool) -> Option<Option<Response<Body>>> {
    if combat_detail && revisions.combat_rev.is_none() {
        return Some(Some(bad400("combat_rev is required")));
    }
    let current_scene = scene_rev(sc);
    if crate::interactions::stale_scene(revisions.scene_rev, current_scene) {
        let mut current = stale_scene_payload(c, sc, None);
        current.insert("detail".into(), json!("This scene changed while you were editing it."));
        return Some(Some(stale_conflict_response(&current)));
    }
    if let Some(sent_combat) = revisions.combat_rev {
        if let Some(cid) = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0) {
            if let Some(combat) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cid) {
                let current_combat = combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(0);
                if crate::interactions::stale_combat(Some(sent_combat), current_combat) {
                    let mut current = stale_scene_payload(c, sc, Some(&combat));
                    current.insert("detail".into(), json!(if combat_detail {
                        "This encounter changed while you were editing it."
                    } else {
                        "This scene changed while you were editing it."
                    }));
                    return Some(Some(stale_conflict_response(&current)));
                }
            }
        }
    }
    Some(None)
}

fn stale_scene_payload(c: &Ctx, sc: &Map<String, Value>, combat: Option<&Map<String, Value>>) -> Map<String, Value> {
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let mut elements = serde_json::from_str::<Value>(raw).unwrap_or(json!([]));
    let mut walls = sc.get("walls_json").and_then(|v| v.as_str()).and_then(|raw| serde_json::from_str::<Value>(raw).ok()).unwrap_or(json!([]));
    let mut combatants = combat.and_then(|c| c.get("combatants_json").and_then(|v| v.as_str()))
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok()).unwrap_or(json!([]));
    if !c.p.is_gm {
        if let Value::Array(list) = &elements {
            let public_elements: Vec<Value> = list.iter().filter(|element| {
                let Some(element) = element.as_object() else { return false };
                if py_truthy(element.get("hidden")) || py_truthy(element.get("locked")) {
                    return false;
                }
                element.get("visible_to_players").is_none_or(|v| py_truthy(Some(v)))
            }).cloned().collect();
            match sc_strict_view(sc, list) {
                Some(Some(view)) => elements = json!(crate::strict::filter_elements(public_elements, &view)),
                Some(None) => elements = json!(public_elements),
                None => elements = json!([]),
            }
        }
        if let Value::Array(list) = &walls {
            let public_walls: Vec<Value> = list.iter().filter_map(|wall| {
                let wall = wall.as_object()?;
                let kind = wall.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                let state = wall.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
                if kind == "secret" && state == "closed" {
                    None
                } else {
                    Some(Value::Object(wall.clone()))
                }
            }).collect();
            match sc_strict_view(sc, list) {
                Some(Some(view)) => walls = json!(crate::strict::filter_walls(public_walls, &view).unwrap_or_default()),
                Some(None) => walls = json!(public_walls),
                None => walls = json!([]),
            }
        }
        if let Some(combat) = combat {
            combatants = combat_player_state(combat).unwrap_or(json!([]));
        }
    }
    let cs_rev = combat.and_then(|c| c.get("rev").and_then(|v| v.as_i64())).unwrap_or(0);
    let mut current = Map::new();
    current.insert("scene_rev".into(), json!(scene_rev(sc)));
    current.insert("combat_rev".into(), json!(cs_rev));
    current.insert("elements".into(), elements);
    current.insert("walls".into(), walls);
    current.insert("combatants".into(), combatants);
    current
}

fn stale_conflict_response(current: &Map<String, Value>) -> Response<Body> {
    Response::builder().status(StatusCode::CONFLICT).header(header::CONTENT_TYPE, "application/json")
        .header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(&Value::Object(current.clone())))).unwrap_or_else(|_| crate::idpages::refusal(409))
}

fn sc_strict_view(sc: &Map<String, Value>, elements: &[Value]) -> Option<Option<strict::View>> {
    let fog = clean_fog(sc_load(sc, "fog_json", false)?.as_object()?)?;
    if fog["enabled"] != json!(true) || fog["strict"] != json!(true) {
        return Some(None);
    }
    let (view, _) = crate::strict::compute(sc, elements, &fog)?;
    Some(Some(view))
}

fn sc_interaction_element_visible(c: &Ctx, sc: &Map<String, Value>, elements: &[Value], element: &Map<String, Value>) -> bool {
    if c.p.is_gm {
        return true;
    }
    if py_truthy(element.get("hidden")) || py_truthy(element.get("locked")) {
        return false;
    }
    if element.get("visible_to_players").is_some_and(|v| !py_truthy(Some(v))) {
        return false;
    }
    match sc_strict_view(sc, elements) {
        Some(Some(view)) => strict::filter_elements(vec![Value::Object(element.clone())], &view).len() == 1,
        Some(None) => true,
        None => false,
    }
}

fn sc_interaction_wall_visible(c: &Ctx, sc: &Map<String, Value>, elements: &[Value], wall: &Map<String, Value>) -> bool {
    if c.p.is_gm {
        return true;
    }
    let kind = wall.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let state = wall.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
    if kind == "secret" && state == "closed" {
        return false;
    }
    if wall.get("locked").is_some_and(|v| py_truthy(Some(v))) {
        return false;
    }
    match sc_strict_view(sc, elements) {
        Some(Some(view)) => strict::filter_walls(vec![Value::Object(wall.clone())], &view).is_some_and(|v| !v.is_empty()),
        Some(None) => true,
        None => false,
    }
}

fn sc_interaction_position_visible(c: &Ctx, sc: &Map<String, Value>, elements: &[Value], x: f64, y: f64) -> bool {
    if c.p.is_gm {
        return true;
    }
    match sc_strict_view(sc, elements) {
        Some(Some(view)) => view.touches(x, y, x, y, true),
        Some(None) => true,
        None => false,
    }
}

fn sc_interactions_audit(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = sc_for_manager(c, slug)?;
    let _ = crate::startup::ensure_schematic_interactions(&c.db);
    let sid = sc.get("id")?.as_i64()?;
    let mut st = c.db.prepare_cached(
        "SELECT id, world_id, schematic_id, actor_user_id, operation_id, action, target_kind, target_id,
                scene_rev, combat_rev, http_status, success, status, request_json, result_json, created_at
         FROM schematic_interactions WHERE schematic_id = ?1 ORDER BY id DESC LIMIT 200",
    ).ok()?;
    let rows = st.query_map([sid], |r| {
        Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "world_id": r.get::<_, i64>(1)?,
            "schematic_id": r.get::<_, i64>(2)?,
            "actor_user_id": r.get::<_, i64>(3)?,
            "operation_id": r.get::<_, String>(4)?,
            "action": r.get::<_, String>(5)?,
            "target_kind": r.get::<_, String>(6)?,
            "target_id": r.get::<_, String>(7)?,
            "scene_rev": r.get::<_, i64>(8)?,
            "combat_rev": r.get::<_, i64>(9)?,
            "http_status": r.get::<_, i64>(10)?,
            "success": r.get::<_, i64>(11)? != 0,
            "status": r.get::<_, String>(12)?,
            "request": serde_json::from_str::<Value>(&r.get::<_, String>(13)?).unwrap_or(json!({})),
            "result": serde_json::from_str::<Value>(&r.get::<_, String>(14)?).unwrap_or(json!({})),
            "created_at": r.get::<_, String>(15)?
        }))
    }).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    json_response(&json!({
        "ok": true,
        "count": rows.len(),
        "interactions": rows.clone(),
        "audit": rows.clone(),
        "rows": rows
    }))
}

/// `map_walls._map_for_edit`: the active world's schematic (not an uploaded HTML map), when the viewer may edit Maps
/// `map_walls._map_for_edit` with its refusals: the map to edit (Ok), or Python's answer (Err: no world 404 "No world selected", a map of
/// another world / none / an HTML map 404, no edit right 403); None when it must be Python's
fn sc_gate(c: &Ctx, slug: &str) -> Option<Result<Map<String, Value>, Response<Body>>> {
    let detail = crate::ai_more::detail;
    let Some(wid) = c.world_id() else { return Some(Err(detail(StatusCode::NOT_FOUND, "No world selected"))) };
    let Ok(sc) = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)) else {
        return Some(Err(crate::idpages::refusal(404)));
    };
    if sc.get("world_id")?.as_i64() != Some(wid) || (py_truthy(sc.get("is_html")) && py_truthy(sc.get("html_file"))) {
        return Some(Err(crate::idpages::refusal(404)));
    }
    if !c.can_edit_section("maps")? {
        return Some(Err(crate::idpages::refusal(403)));
    }
    Some(Ok(sc))
}

/// Python's 400 for a body `_json_body_raw` cannot read; Ok(the parsed body), Err(its refusal); None to decline
fn sc_body(c: &Ctx) -> Option<Result<Value, Response<Body>>> {
    match json_parse_refusal(c.body, "Invalid JSON", None)? {
        Some(r) => Some(Err(r)),
        None => Some(Ok(c.json_value()?)),
    }
}

fn bad400(m: &str) -> Response<Body> {
    crate::ai_more::detail(StatusCode::BAD_REQUEST, m.to_string())
}

fn sc_for_edit(c: &Ctx, slug: &str) -> Option<Map<String, Value>> {
    let sc = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok()?;
    if sc.get("world_id")?.as_i64() != c.world_id() || (py_truthy(sc.get("is_html")) && py_truthy(sc.get("html_file"))) {
        return None;
    }
    c.can_edit_section("maps")?.then_some(sc)
}

fn schematic_floor_group(db: &Connection, schematic_id: i64) -> Option<String> {
    db.query_row(
        "SELECT group_id FROM schematic_floors WHERE schematic_id = ?1",
        [schematic_id],
        |r| r.get(0),
    )
    .ok()
}

pub fn schematic_floor_navigation(db: &Connection, sc: &Map<String, Value>) -> Option<Vec<Value>> {
    let (Some(sid), Some(wid), Some(slug)) = (
        sc.get("id").and_then(Value::as_i64),
        sc.get("world_id").and_then(Value::as_i64),
        sc.get("slug").and_then(Value::as_str),
    ) else {
        return None;
    };
    let Some(group) = schematic_floor_group(db, sid) else {
        return Some(vec![json!({
            "slug": slug,
            "label": "Floor 1",
            "selected": true
        })]);
    };
    let mut st = db.prepare_cached(
        "SELECT s.slug, f.label FROM schematic_floors f
         JOIN schematics s ON s.id = f.schematic_id
         WHERE f.world_id = ?1 AND f.group_id = ?2 AND s.is_html = 0
         ORDER BY f.floor_order, s.id",
    ).ok()?;
    let floors = st
        .query_map(rusqlite::params![wid, group], |r| {
            let floor_slug: String = r.get(0)?;
            let label: String = r.get(1)?;
            Ok(json!({
                "slug": floor_slug,
                "label": label,
                "selected": floor_slug == slug
            }))
        })
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (!floors.is_empty()).then_some(floors)
}

fn floor_slug_of(text: &str) -> String {
    py_slug(text, 256).filter(|v| !v.is_empty()).unwrap_or_else(|| "floor".into())
}

#[cfg(test)]
mod floor_slug_tests {
    use super::floor_slug_of;

    #[test]
    fn non_ascii_floor_names_get_a_usable_slug() {
        assert_eq!(floor_slug_of("Таверна - Подвал"), "floor");
        assert_eq!(floor_slug_of("Tavern - Cellar"), "tavern-cellar");
        assert_eq!(floor_slug_of("Таверна - Floor 2"), "floor-2");
    }
}

fn sc_add_floor(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let body = c.json()?;
    let sc = sc_for_manager(c, slug)?;
    let wid = sc.get("world_id")?.as_i64()?;
    if Some(wid) != c.world_id() {
        return Some(crate::idpages::refusal(404));
    }
    let label = body.get("label").and_then(Value::as_str).unwrap_or("").trim();
    if label.is_empty() || label.chars().count() > 80 || label.chars().any(char::is_control) {
        return Some(bad400("Floor name must be 1–80 characters"));
    }
    let sid = sc.get("id")?.as_i64()?;
    let group = match schematic_floor_group(&c.db, sid) {
        Some(group) => group,
        None => {
            c.db.execute(
                "INSERT INTO schematic_floors (schematic_id, world_id, group_id, floor_order, label)
                 VALUES (?1, ?2, ?3, 1, 'Floor 1')",
                rusqlite::params![sid, wid, slug],
            ).ok()?;
            slug.to_string()
        }
    };
    let next_order: i64 = c.db.query_row(
        "SELECT COALESCE(MAX(floor_order), 0) + 1 FROM schematic_floors
         WHERE world_id = ?1 AND group_id = ?2",
        rusqlite::params![wid, group],
        |r| r.get(0),
    ).ok()?;
    let name = format!(
        "{} - {}",
        sc.get("name").and_then(Value::as_str).unwrap_or("Map"),
        label
    );
    // A name with no ASCII letters or digits (Cyrillic, say) has an empty slug: fall back to "floor".
    let slug_of = floor_slug_of;
    let mut floor_slug = slug_of(&name);
    let mut suffix = 2;
    loop {
        let exists: bool = c.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM schematics WHERE slug = ?1)",
            [&floor_slug],
            |r| r.get(0),
        ).ok()?;
        if !exists {
            break;
        }
        floor_slug = slug_of(&format!("{name}-{suffix}"));
        if floor_slug == "floor" {
            floor_slug = format!("floor-{suffix}");
        }
        suffix += 1;
    }
    let mut fields = vec![
        ("world_id", Sql::Integer(wid)),
        ("name", s(&name)),
        ("slug", s(&floor_slug)),
        ("description", sc.get("description").and_then(Value::as_str).map_or(Sql::Null, |v| Sql::Text(v.to_string()))),
        ("is_html", Sql::Integer(0)),
        ("canvas_width", Sql::Integer(sc.get("canvas_width").and_then(Value::as_i64).unwrap_or(2000))),
        ("canvas_height", Sql::Integer(sc.get("canvas_height").and_then(Value::as_i64).unwrap_or(1500))),
        ("canvas_bg", s(sc.get("canvas_bg").and_then(Value::as_str).unwrap_or("dark"))),
        ("elements_json", s("[]")),
        ("grid_type", s(sc.get("grid_type").and_then(Value::as_str).unwrap_or("none"))),
        ("grid_config_json", s(sc.get("grid_config_json").and_then(Value::as_str).unwrap_or("{}"))),
    ];
    if let Some(folder) = sc.get("folder").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        fields.push(("folder", s(folder)));
    }
    let new_id = orm::insert(&c.db, "schematics", &fields)?;
    c.db.execute(
        "INSERT INTO schematic_floors (schematic_id, world_id, group_id, floor_order, label)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![new_id, wid, group, next_order, label],
    ).ok()?;
    orm::touch(&c.db, wid)?;
    json_response(&json!({
        "ok": true,
        "slug": floor_slug,
        "url": format!("/maps/schematic/{floor_slug}")
    }))
}

fn sc_floor_portal(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let body = c.json()?;
    let source = sc_for_manager(c, slug)?;
    let wid = source.get("world_id")?.as_i64()?;
    if Some(wid) != c.world_id() {
        return Some(crate::idpages::refusal(404));
    }
    let source_id = source.get("id")?.as_i64()?;
    let Some(source_group) = schematic_floor_group(&c.db, source_id) else {
        return Some(bad400("Add a floor to this map first; portals link floors of one map group"));
    };
    let destination_slug = body.get("destination_slug")?.as_str()?;
    if destination_slug.is_empty()
        || !destination_slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || destination_slug == slug
    {
        return Some(bad400("Choose another floor in this map group"));
    }
    let destination = c.db.query_row(
        "SELECT * FROM schematics WHERE slug = ?1 AND world_id = ?2 AND is_html = 0",
        rusqlite::params![destination_slug, wid],
        |r| crate::layout::row_map(r),
    ).ok()?;
    let destination_id = destination.get("id")?.as_i64()?;
    if schematic_floor_group(&c.db, destination_id).as_deref() != Some(source_group.as_str()) {
        return Some(bad400("The destination must be another floor in this map group"));
    }
    let finite = |key: &str| body.get(key).and_then(Value::as_f64).filter(|n| n.is_finite());
    let (x, y, destination_x, destination_y) = match (
        finite("x"), finite("y"), finite("destination_x"), finite("destination_y"),
    ) {
        (Some(x), Some(y), Some(dx), Some(dy)) => (x, y, dx, dy),
        _ => return Some(bad400("Portal positions must be finite numbers")),
    };
    let in_bounds = |map: &Map<String, Value>, x: f64, y: f64| {
        x >= 0.0 && y >= 0.0
            && x <= map.get("canvas_width").and_then(Value::as_i64).unwrap_or(2000) as f64
            && y <= map.get("canvas_height").and_then(Value::as_i64).unwrap_or(1500) as f64
    };
    if !in_bounds(&source, x, y) || !in_bounds(&destination, destination_x, destination_y) {
        return Some(bad400("Portal positions must be inside their maps"));
    }
    let label = body.get("label").and_then(Value::as_str).unwrap_or("Stairs").trim();
    if label.is_empty() || label.len() > 60 {
        return Some(bad400("Portal label must be 1–60 characters"));
    }
    let source_name = source.get("name").and_then(Value::as_str).unwrap_or("Previous floor");
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_nanos();
    let source_portal_id = format!("floor-portal-{timestamp}-a");
    let destination_portal_id = format!("floor-portal-{timestamp}-b");
    let mut source_elements = parse_elements_json(&source)?;
    let mut destination_elements = parse_elements_json(&destination)?;
    source_elements.push(json!({
        "id": source_portal_id,
        "type": "pin",
        "x": x,
        "y": y,
        "label": label,
        "stroke": "#ffc857",
        "floor_portal": true,
        "destination_slug": destination_slug,
        "destination_x": destination_x,
        "destination_y": destination_y
    }));
    destination_elements.push(json!({
        "id": destination_portal_id,
        "type": "pin",
        "x": destination_x,
        "y": destination_y,
        "label": format!("Return to {source_name}"),
        "stroke": "#ffc857",
        "floor_portal": true,
        "destination_slug": slug,
        "destination_x": x,
        "destination_y": y
    }));
    orm::update(
        &c.db,
        "schematics",
        source_id,
        &[("elements_json", s(&nd_render::py_dumps(&Value::Array(source_elements.clone()))))],
    )?;
    orm::update(
        &c.db,
        "schematics",
        destination_id,
        &[("elements_json", s(&nd_render::py_dumps(&Value::Array(destination_elements))))],
    )?;
    orm::bump_scene(&c.db, source_id, wid)?;
    orm::bump_scene(&c.db, destination_id, wid)?;
    json_response(&json!({
        "ok": true,
        "elements": source_elements,
        "destination_slug": destination_slug
    }))
}

fn parse_elements_json(sc: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = sc.get("elements_json").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("[]");
    let Value::Array(elements) = serde_json::from_str(raw).ok()? else { return None };
    elements.iter().all(Value::is_object).then_some(elements)
}

pub fn py_round_pub(x: f64, nd: i32) -> Option<f64> {
    py_round(x, nd)
}

/// `round(x, nd)` where Python's correctly rounded result is certain (a value near a half: Python's)
fn py_round(x: f64, nd: i32) -> Option<f64> {
    let k = 10f64.powi(nd);
    let scaled = x * k;
    ((scaled.fract().abs() - 0.5).abs() > 1e-7).then(|| scaled.round() / k)
}

/// `map_walls._num`: a finite JSON number
fn wall_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        _ => None,
    }
}

/// `map_walls.clean_fog`; None when Python's rounding is not certain
pub(crate) fn clean_fog(d: &Map<String, Value>) -> Option<Map<String, Value>> {
    let rng = wall_num(d.get("range"));
    let dark = wall_num(d.get("darkness"));
    let pers = wall_num(d.get("personal"));
    let epoch = match d.get("epoch") {
        Some(Value::Number(n)) if n.is_i64() => n.as_i64().filter(|e| (0..1_000_000_000).contains(e)).unwrap_or(0),
        Some(Value::Number(n)) if n.is_u64() => 0,
        _ => 0,
    };
    let mut out = Map::new();
    out.insert("enabled".into(), json!(d.get("enabled") == Some(&Value::Bool(true))));
    out.insert("range".into(), json!(rng.map_or(0, |r| r.max(0.0).min(100.0).trunc() as i64)));
    out.insert("epoch".into(), json!(epoch));
    out.insert("darkness".into(), json!(match dark { None => 0.0, Some(x) => py_round(x.max(0.0).min(0.95), 2)? }));
    out.insert("personal".into(), json!(if !d.contains_key("personal") { 2.0 } else { match pers { None => 0.0, Some(x) => py_round(x.max(0.0).min(20.0), 1)? } }));
    out.insert("strict".into(), json!(d.get("strict") == Some(&Value::Bool(true))));
    Some(out)
}

/// `_load(raw, default)`: the stored JSON when it has the default's type, else the default; None for text Python reads its own way
/// `schematic_payload.map_is_strict(sc)`: fog on and strict
pub(crate) fn map_is_strict(sc: &Map<String, Value>) -> Option<bool> {
    let fog = clean_fog(sc_load(sc, "fog_json", false)?.as_object()?)?;
    Some(fog["enabled"] == json!(true) && fog["strict"] == json!(true))
}

fn sc_load(sc: &Map<String, Value>, col: &str, want_list: bool) -> Option<Value> {
    let raw = sc.get(col).and_then(|v| v.as_str()).unwrap_or("");
    let v = if raw.is_empty() { None } else { canonical_json(raw) };
    if v.is_none() && !raw.is_empty() && serde_json::from_str::<Value>(raw).is_ok() {
        return None;
    }
    Some(match v {
        Some(Value::Array(a)) if want_list => Value::Array(a),
        Some(Value::Object(o)) if !want_list => Value::Object(o),
        _ if want_list => json!([]),
        _ => json!({}),
    })
}

/// `map_walls.clean_lights` -> (lights, warnings); None for what Python spells or rounds its own way
pub(crate) fn clean_lights(data: &[Value], sc: &Map<String, Value>) -> Option<(Vec<Value>, Vec<String>)> {
    let dim = |k: &str, d: f64| sc.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).map_or(d, |v| v as f64).max(1.0);
    let (cw, ch) = (dim("canvas_width", 2000.0), dim("canvas_height", 1500.0));
    let (mut out, mut warnings, mut seen, mut dropped) = (vec![], vec![], Vec::<String>::new(), 0);
    for (i, l) in data.iter().enumerate() {
        if out.len() >= 60 {
            warnings.push("Only the first 60 lights were kept.".to_string());
            break;
        }
        let Some(l) = l.as_object() else {
            dropped += 1;
            continue;
        };
        let (x, y, r) = (wall_num(l.get("x")), wall_num(l.get("y")), wall_num(l.get("range")));
        let (Some(x), Some(y), Some(r)) = (x, y, r) else {
            dropped += 1;
            continue;
        };
        if r <= 0.0 {
            dropped += 1;
            continue;
        }
        let raw_id = match l.get("id") {
            Some(Value::String(t)) => t.clone(),
            Some(Value::Number(n)) if n.is_i64() => n.to_string(),
            v if !py_truthy(v) => String::new(),
            _ => return None,
        };
        let mut lid: String = raw_id.chars().filter(|ch| ch.is_ascii_alphanumeric() || "_.:-".contains(*ch)).take(40).collect();
        if lid.is_empty() {
            lid = format!("l{}", i + 1);
        }
        while seen.contains(&lid) {
            lid.push('x');
        }
        seen.push(lid.clone());
        let color = match l.get("color") {
            Some(Value::String(t)) if t.len() == 7 && t.starts_with('#') && t[1..].bytes().all(|b| b.is_ascii_hexdigit()) => t.clone(),
            Some(Value::String(t)) if t.len() == 8 && t.ends_with('\n') => return None, // `$` before a final newline: Python's
            _ => "#ffd9a0".to_string(),
        };
        let k = wall_num(l.get("intensity"));
        let mut m = Map::new();
        m.insert("id".into(), json!(lid));
        m.insert("x".into(), json!(py_round(x.max(0.0).min(cw), 2)?));
        m.insert("y".into(), json!(py_round(y.max(0.0).min(ch), 2)?));
        m.insert("range".into(), json!(py_round(r.max(0.5).min(60.0), 2)?));
        m.insert("color".into(), json!(color));
        m.insert("intensity".into(), json!(match k { None => 1.0, Some(k) => py_round(k.max(0.1).min(1.0), 2)? }));
        m.insert("on".into(), json!(l.get("on") != Some(&Value::Bool(false))));
        m.insert("label".into(), json!(keepsake_text(l.get("label"), 60)?));
        out.push(Value::Object(m));
    }
    if dropped > 0 {
        warnings.push(format!("{dropped} light(s) were skipped because they were not usable."));
    }
    Some((out, warnings))
}

/// `map_walls.clean_walls` -> (walls, warnings); None for what Python spells or rounds its own way
pub(crate) fn clean_walls(data: &[Value], sc: &Map<String, Value>) -> Option<(Vec<Value>, Vec<String>)> {
    let dim = |k: &str, d: f64| sc.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).map_or(d, |v| v as f64).max(1.0);
    let (cw, ch) = (dim("canvas_width", 2000.0), dim("canvas_height", 1500.0));
    let (mut out, mut warnings, mut total, mut seen, mut dropped) = (vec![], vec![], 0usize, Vec::<String>::new(), 0);
    for (i, w) in data.iter().enumerate() {
        if out.len() >= 5000 {
            warnings.push("Only the first 5000 walls were kept.".to_string());
            break;
        }
        let Some((w, raw_pts)) = w.as_object().and_then(|o| Some((o, o.get("pts")?.as_array()?))) else {
            dropped += 1;
            continue;
        };
        let mut pts: Vec<[f64; 2]> = vec![];
        for p in raw_pts.iter().take(200) {
            let Some(p) = p.as_array().filter(|p| p.len() >= 2) else { continue };
            let (Some(x), Some(y)) = (wall_num(p.first()), wall_num(p.get(1))) else { continue };
            let q = [py_round(x.max(0.0).min(cw), 2)?, py_round(y.max(0.0).min(ch), 2)?];
            if pts.last() != Some(&q) {
                pts.push(q);
            }
        }
        if pts.len() < 2 || total + pts.len() > 20000 {
            dropped += 1;
            continue;
        }
        total += pts.len();
        let kind = match w.get("kind") {
            Some(Value::String(k)) if ["wall", "door", "window", "secret"].contains(&k.as_str()) => k.clone(),
            None | Some(Value::Null) | Some(Value::String(_)) | Some(Value::Number(_)) | Some(Value::Bool(_)) => "wall".to_string(),
            _ => return None,
        };
        let raw_id = match w.get("id") {
            Some(Value::String(t)) => t.clone(),
            Some(Value::Number(n)) if n.is_i64() => n.to_string(),
            v if !py_truthy(v) => String::new(),
            _ => return None,
        };
        let mut wid: String = raw_id.chars().filter(|ch| ch.is_ascii_alphanumeric() || "_.:-".contains(*ch)).take(40).collect();
        if wid.is_empty() {
            wid = format!("w{}", i + 1);
        }
        while seen.contains(&wid) {
            wid.push('x');
        }
        seen.push(wid.clone());
        let mut item = Map::new();
        item.insert("id".into(), json!(wid));
        item.insert("pts".into(), json!(pts));
        item.insert("kind".into(), json!(kind));
        if kind == "door" || kind == "window" || kind == "secret" {
            let state = match w.get("state").and_then(|v| v.as_str()) {
                Some("open") => "open",
                Some("broken") => "broken",
                _ => "closed",
            };
            item.insert("state".into(), json!(state));
        }
        if w.get("locked") == Some(&Value::Bool(true)) {
            item.insert("locked".into(), json!(true));
        }
        if w.get("breakable") == Some(&Value::Bool(true)) {
            item.insert("breakable".into(), json!(true));
        }
        if let Some(hp) = w.get("hp").and_then(|v| v.as_i64()).filter(|hp| (0..=10000).contains(hp)) {
            item.insert("hp".into(), json!(hp));
        }
        out.push(Value::Object(item));
    }
    if dropped > 0 {
        warnings.push(format!("{dropped} wall(s) were skipped because they were not usable."));
    }
    Some((out, warnings))
}

fn sc_walls(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let Some(list) = body.get("walls").and_then(|w| w.as_array()) else { return Some(bad400("walls must be a list")) };
    let (walls, warnings) = clean_walls(list, &sc)?;
    let v = Value::Array(walls);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("walls_json", s(&nd_render::py_dumps(&v)))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"walls": v, "warnings": warnings}))
}

/// The editor's own routes check nothing past the GM / Assistant allowlist: the gateway answers only a GM or an Assistant, for a
/// schematic in the active world (anything wider stays Python's)
fn sc_for_manager(c: &Ctx, slug: &str) -> Option<Map<String, Value>> {
    if !(c.p.is_gm || c.is_assistant()) {
        return None;
    }
    let sc = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok()?;
    // Python looks the map up by its slug alone: a GM may write to any world's map; an assistant stays with the world they are in
    (c.p.is_gm || sc.get("world_id")?.as_i64() == c.world_id()).then_some(sc)
}

/// The slug-only routes' first refusal: a GM / assistant naming a map that does not exist gets Python's 404
fn sc_missing_404(c: &Ctx, slug: &str) -> Option<Response<Body>> {
    if !(c.p.is_gm || c.is_assistant()) {
        return None;
    }
    let found = c.db.query_row("SELECT 1 FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |_| Ok(())).is_ok();
    (!found).then(|| crate::idpages::refusal(404))
}

fn sc_elements(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    let body = c.json()?;
    let elements = match body.get("elements") {
        None => vec![],
        Some(Value::Array(a)) if a.iter().all(|e| e.is_object()) => a.clone(),
        _ => return Some(bad400("elements must be a list of objects")),
    };
    let text = nd_render::py_dumps(&Value::Array(elements));
    if text.contains("NaN") || text.contains("Infinity") {
        return None;
    }
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&text))])?;
    let sid = sc.get("id")?.as_i64()?;
    let wid = sc.get("world_id")?.as_i64()?;
    if let Some(cs_id) = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0) {
        if let Some(mut cs) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) {
            let Value::Array(elements) = serde_json::from_str::<Value>(&text).ok()? else { return None };
            let (changed, combat_text) = scene_sync_tokens_to_combat(c, &sc, &elements, &cs)?;
            if changed {
                orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&combat_text))])?;
                combat_touch(c, &cs)?;
            }
        }
    }
    orm::bump_scene(&c.db, sid, wid)?;
    json_response(&json!({"ok": true}))
}

fn sc_grid(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    let body = c.json()?;
    let grid = body.get("grid_type").and_then(|v| v.as_str()).filter(|g| ["none", "hex", "square"].contains(g)).unwrap_or("none");
    let config = match body.get("config") {
        Some(Value::Object(o)) => Value::Object(o.clone()),
        _ => json!({}),
    };
    let text = nd_render::py_dumps(&config);
    if text.contains("NaN") || text.contains("Infinity") {
        return None;
    }
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("grid_type", s(grid)), ("grid_config_json", s(&text))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true}))
}

fn sc_link_combat(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let raw = f.get("combat_session_id").unwrap_or("");
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    let t = strip(raw);
    if !t.is_empty() {
        if !t.is_ascii() {
            return None; // other scripts' digits: int() reads them its own way
        }
        // int(text): an optional sign, then digits with single underscores between them; anything else (ASCII) is its ValueError
        let digits = t.strip_prefix(['+', '-']).unwrap_or(&t);
        let grammar = !digits.is_empty() && !digits.starts_with('_') && !digits.ends_with('_') && !digits.contains("__") && digits.bytes().all(|b| b.is_ascii_digit() || b == b'_');
        if !grammar {
            return Some(bad400("Invalid combat session"));
        }
        if t.len() > 15 {
            return None;
        }
        let n: i64 = digits.replace('_', "").parse().ok()?;
        let cs_id = if t.starts_with('-') { -n } else { n };
        let Ok(found) = c.db.query_row("SELECT id FROM combat_sessions WHERE id = ?1 AND world_id = ?2", [cs_id, sc.get("world_id")?.as_i64()?], |r| r.get::<_, i64>(0)) else {
            return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Combat session not found in this world"));
        };
        orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("combat_session_id", Sql::Integer(found))])?;
        orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, sc.get("world_id")?.as_i64()?)?;
    }
    redirect(&format!("/maps/schematic/{slug}"))
}

fn sc_unlink_combat(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("combat_session_id", Sql::Null)])?;
    let _ = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, sc.get("world_id")?.as_i64()?);
    redirect(&format!("/maps/schematic/{slug}"))
}

/// A stored JSON list of objects exactly as Python reads it (anything else: Python's)
fn obj_list(raw: Option<&Value>) -> Option<Vec<Map<String, Value>>> {
    let raw = raw.and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    let Value::Array(a) = canonical_json(raw)? else { return None };
    a.into_iter().map(|v| match v { Value::Object(o) => Some(o), _ => None }).collect()
}

/// `list(x.get("conditions", []))` for a list (a string's characters, None's error: Python's)
fn cond_list(m: &Map<String, Value>) -> Option<Value> {
    match m.get("conditions") {
        None => Some(json!([])),
        Some(Value::Array(a)) => Some(Value::Array(a.clone())),
        Some(Value::String(s)) => Some(json!(s.chars().map(|c| json!(c.to_string())).collect::<Vec<_>>())),
        _ => Some(json!([])),
    }
}

fn scene_rev(sc: &Map<String, Value>) -> i64 {
    sc.get("scene_rev").and_then(|v| v.as_i64()).unwrap_or(0)
}

fn exact_rev(body: &Map<String, Value>, keys: &[&str]) -> Option<Option<i64>> {
    let mut found = None;
    for key in keys {
        if let Some(v) = body.get(*key) {
            found = Some(v);
            break;
        }
    }
    match found {
        None => Some(None),
        Some(Value::Number(n)) if n.is_i64() => Some(n.as_i64()),
        Some(Value::Bool(_)) => None,
        _ => None,
    }
}

fn stale_scene_response(sc: &Map<String, Value>, cs: Option<&Map<String, Value>>,
                       detail: &str) -> Option<Response<Body>> {
    let cs_rev = cs.and_then(|c| c.get("rev").and_then(|v| v.as_i64())).unwrap_or(0);
    let mut current = Map::new();
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let elements = serde_json::from_str::<Value>(raw).unwrap_or(json!([]));
    let combatants = match cs {
        Some(c) => serde_json::from_str::<Value>(c.get("combatants_json").and_then(|v| v.as_str()).unwrap_or("[]"))
            .unwrap_or(json!([])),
        None => json!([]),
    };
    current.insert("detail".into(), json!(detail));
    current.insert("scene_rev".into(), json!(scene_rev(sc)));
    current.insert("combat_rev".into(), json!(cs_rev));
    current.insert("elements".into(), elements);
    current.insert("combatants".into(), combatants);
    Response::builder().status(StatusCode::CONFLICT).header(header::CONTENT_TYPE, "application/json")
        .header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(&Value::Object(current)))).ok()
}

/// Sync existing linked schematic tokens from combatants (combat -> map).
/// Matching is by combatant_id only. Duplicate combatant ids and duplicate token
/// links are left unambiguous: duplicate combatants are not matched, and the
/// later token link to an already claimed combatant id is removed.
fn scene_sync_combat_to_tokens(c: &Ctx, combat_id: i64) -> Option<()> {
    let cs = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", combat_id)?;
    let combatants = obj_list(cs.get("combatants_json")).unwrap_or_default();
    let mut first_combatant = std::collections::HashMap::<String, usize>::new();
    let mut ambiguous = std::collections::HashSet::<String>::new();
    for (i, cb) in combatants.iter().enumerate() {
        let Some(id) = cb.get("id").and_then(|v| v.as_str()) else { continue };
        if first_combatant.contains_key(id) {
            ambiguous.insert(id.to_string());
        } else {
            first_combatant.insert(id.to_string(), i);
        }
    }
    let mut st = c.db.prepare_cached(
        "SELECT id, world_id, elements_json FROM schematics WHERE combat_session_id = ?1"
    ).ok()?;
    let maps: Vec<(i64, i64, String)> = st.query_map([combat_id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_else(|| "[]".into())))
    }).ok()?.collect::<Result<_, _>>().ok()?;
    for (sid, wid, raw) in maps {
        let Value::Array(mut elements) = canonical_json(&raw)? else { continue };
        let mut claimed = std::collections::HashSet::<String>::new();
        let mut changed = false;
        for el in &mut elements {
            let Some(o) = el.as_object_mut() else { continue };
            if o.get("type").and_then(|v| v.as_str()) != Some("token") {
                continue;
            }
            let Some(cid) = o.get("combatant_id").and_then(|v| v.as_str()).map(str::to_string) else { continue };
            if !claimed.insert(cid.clone()) {
                o.remove("combatant_id");
                changed = true;
                continue;
            }
            if ambiguous.contains(&cid) {
                continue;
            }
            let Some(&i) = first_combatant.get(&cid) else { continue };
            let cb = &combatants[i];
            for key in ["name", "hp", "max_hp"] {
                if let Some(v) = cb.get(key) {
                    if o.get(key) != Some(v) {
                        o.insert(key.into(), v.clone());
                        changed = true;
                    }
                }
            }
            let cond = cond_list(cb)?.as_array()?.clone();
            if o.get("conditions").and_then(|v| v.as_array()).map_or(true, |a| a != &cond) {
                o.insert("conditions".into(), Value::Array(cond));
                changed = true;
            }
        }
        if changed {
            orm::update(&c.db, "schematics", sid, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements))))])?;
            let _ = orm::bump_scene(&c.db, sid, wid);
        }
    }
    Some(())
}

fn scene_sync_tokens_to_combat(_c: &Ctx, sc: &Map<String, Value>, elements: &[Value], cs: &Map<String, Value>) -> Option<(bool, String)> {
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64())?;
    if cs_id == 0 {
        return Some((false, cs.get("combatants_json").and_then(|v| v.as_str()).unwrap_or("[]").to_string()));
    }
    let mut combatants = obj_list(cs.get("combatants_json"))?;
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for cb in &combatants {
        if let Some(id) = cb.get("id").and_then(|v| v.as_str()) {
            *counts.entry(id.to_string()).or_insert(0) += 1;
        }
    }
    let mut claimed = std::collections::HashSet::<String>::new();
    let mut changed = false;
    for el in elements {
        let Some(o) = el.as_object() else { continue };
        if o.get("type").and_then(|v| v.as_str()) != Some("token") {
            continue;
        }
        let Some(cid) = o.get("combatant_id").and_then(|v| v.as_str()).map(str::to_string) else { continue };
        if !claimed.insert(cid.clone()) || counts.get(&cid).copied().unwrap_or(0) != 1 {
            continue;
        }
        let Some(cb) = combatants.iter_mut().find(|c| c.get("id").and_then(|v| v.as_str()) == Some(cid.as_str())) else { continue };
        for key in ["hp", "max_hp"] {
            if let Some(v) = o.get(key) {
                if cb.get(key) != Some(v) {
                    cb.insert(key.into(), v.clone());
                    changed = true;
                }
            }
        }
        if let Some(Value::Array(a)) = o.get("conditions") {
            let names: Vec<Value> = a.iter().filter_map(|v| v.as_str().map(|s| json!(s))).collect();
            if cb.get("conditions").and_then(|v| v.as_array()).map_or(true, |a| a != &names) {
                cb.insert("conditions".into(), Value::Array(names));
                changed = true;
            }
        }
    }
    let text = nd_render::py_dumps(&Value::Array(combatants.into_iter().map(Value::Object).collect()));
    Some((changed, text))
}

/// The linked fight of a schematic the viewer manages
fn sc_linked(c: &Ctx, slug: &str) -> Option<(Map<String, Value>, Map<String, Value>)> {
    let sc = sc_for_manager(c, slug)?;
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|i| *i != 0)?;
    let cs = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
    Some((sc, cs))
}

/// `schematic_pull_combat`: a token for every combatant (matched by its combatant_id), refreshed or added
fn sc_pull_combat(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = sc_for_manager(c, slug)?;
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|i| *i != 0);
    let Some(cs_id) = cs_id else { return Some(crate::idpages::refusal(404)) };
    let cs = match row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) { Some(v) => v, None => return Some(crate::idpages::refusal(404)) };
    let combatants = match obj_list(cs.get("combatants_json")) { Some(v) => v, None => return None };
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let Value::Array(mut elements) = canonical_json(raw)? else { return None };
    // by_combatant_id: the LAST token with that id wins, as a dict built in order keeps it
    let mut by_cid: Vec<(String, usize)> = vec![];
    for (i, e) in elements.iter().enumerate() {
        if e.get("type").and_then(|v| v.as_str()) != Some("token") || !py_truthy(e.get("combatant_id")) {
            continue;
        }
        let cid = e.get("combatant_id")?.as_str()?.to_string();
        by_cid.retain(|(k, _)| *k != cid);
        by_cid.push((cid, i));
    }
    let dim = |k: &str, d: f64| sc.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).map_or(d, |v| v as f64);
    let (cx, cy) = (dim("canvas_width", 2000.0) / 2.0, dim("canvas_height", 1500.0) / 2.0);
    let mut new_count = 0i64;
    for cb in &combatants {
        let id = match cb.get("id").and_then(|v| v.as_str()) { Some(v) => v.to_string(), None => continue };
        let conditions = cond_list(cb)?;
        if let Some(&(_, i)) = by_cid.iter().find(|(k, _)| *k == id) {
            let t = elements[i].as_object_mut()?;
            for key in ["name", "hp", "max_hp"] {
                if let Some(v) = cb.get(key) {
                    t.insert(key.into(), v.clone());
                } else {
                    let keep = t.get(key).cloned().unwrap_or(Value::Null);
                    t.insert(key.into(), keep);
                }
            }
            t.insert("conditions".into(), conditions);
        } else {
            let source = cb.get("source").cloned().unwrap_or(json!("manual"));
            let src = source.as_str();
            let mut m = Map::new();
            m.insert("id".into(), json!(format!("{:08x}", rand::random::<u32>())));
            m.insert("type".into(), json!("token"));
            m.insert("x".into(), json!(cx + ((new_count % 5) * 45 - 90) as f64));
            m.insert("y".into(), json!(cy + ((new_count / 5) * 45 - 45) as f64));
            m.insert("r".into(), json!(20));
            m.insert("layer".into(), json!("Tracks"));
            m.insert("combatant_id".into(), json!(id));
            m.insert("source".into(), source.clone());
            m.insert("pc_id".into(), cb.get("pc_id").cloned().unwrap_or(Value::Null));
            m.insert("entity_id".into(), cb.get("entity_id").cloned().unwrap_or(Value::Null));
            m.insert("name".into(), cb.get("name").cloned().unwrap_or(json!("Combatant")));
            m.insert("color".into(), json!(match src { Some("pc") => "#4488ff", Some("entity") => "#e63946", _ => "#888888" }));
            m.insert("hp".into(), cb.get("hp").cloned().unwrap_or(json!(0)));
            m.insert("max_hp".into(), cb.get("max_hp").cloned().unwrap_or(json!(0)));
            m.insert("conditions".into(), conditions);
            m.insert("visible_to_players".into(), json!(matches!(src, Some("pc" | "entity"))));
            elements.push(Value::Object(m));
            new_count += 1;
        }
    }
    let list = Value::Array(elements);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&nd_render::py_dumps(&list)))])?;
    let sid = sc.get("id")?.as_i64()?;
    let wid = sc.get("world_id")?.as_i64()?;
    orm::bump_scene(&c.db, sid, wid)?;
    scene_sync_combat_to_tokens(c, cs.get("id")?.as_i64()?)?;
    json_response(&json!({"elements": list}))
}

/// `schematic_push_combat`: each token's hp / max_hp / conditions back onto its combatant
fn sc_push_combat(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = sc_for_manager(c, slug)?;
    let cs_id = match sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|i| *i != 0) { Some(v) => v, None => return Some(crate::idpages::refusal(404)) };
    let cs = match row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) { Some(v) => v, None => return Some(crate::idpages::refusal(404)) };
    let elements = obj_list(sc.get("elements_json")).unwrap_or_default();
    let mut combatants = obj_list(cs.get("combatants_json")).unwrap_or_default();
    // by_id: every combatant needs a (string) id; the last of equal ids wins
    let mut ids = vec![];
    for cb in &combatants {
        if let Some(id) = cb.get("id").and_then(|v| v.as_str()) {
            ids.push(id.to_string());
        }
    }
    let mut synced = vec![];
    for el in &elements {
        if el.get("type").and_then(|v| v.as_str()) != Some("token") || !py_truthy(el.get("combatant_id")) {
            continue;
        }
        let cid = el.get("combatant_id")?.as_str()?;
        let Some(i) = ids.iter().rposition(|k| k == cid) else { continue };
        let conditions = cond_list(el)?;
        let cb = &mut combatants[i];
        for key in ["hp", "max_hp"] {
            let v = el.get(key).cloned().unwrap_or_else(|| cb.get(key).cloned().unwrap_or(Value::Null));
            cb.insert(key.into(), v);
        }
        cb.insert("conditions".into(), conditions);
        synced.push(cb.get("name").cloned().unwrap_or(Value::Null));
    }
    let list = Value::Array(combatants.into_iter().map(Value::Object).collect());
    orm::update(&c.db, "combat_sessions", cs.get("id")?.as_i64()?, &[("combatants_json", s(&nd_render::py_dumps(&list)))])?;
    let cs = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs.get("id")?.as_i64()?)?;
    let rev = cs.get("rev").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
    orm::update(&c.db, "combat_sessions", cs.get("id")?.as_i64()?, &[("rev", Sql::Integer(rev))])?;
    orm::signal(&c.db, cs.get("world_id")?.as_i64()?, "combat")?;
    let _ = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, sc.get("world_id")?.as_i64()?);
    json_response(&json!({"synced": synced}))
}

fn sc_rename(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let name = strip(f.get("name")?);
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    if name.is_empty() {
        return Some(bad400("Name can't be blank"));
    }
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("name", s(&name))])?;
    redirect(&format!("/maps/schematic/{slug}"))
}

/// `schematic_delete` of a drawn schematic (an uploaded HTML one's file: Python's): the row, its background picture and its embedded images
fn sc_delete(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    if py_truthy(sc.get("is_html")) && py_truthy(sc.get("html_file")) {
        return None;
    }
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    let Ok(Value::Array(elements)) = serde_json::from_str::<Value>(raw) else { return None };
    let dir = c.cfg.db_path.parent()?.join("uploads").join("schematics");
    if py_truthy(sc.get("image_url")) {
        for ext in [".webp", ".jpg", ".jpeg", ".png", ".gif", ".avif"] {
            let img = dir.join(format!("{slug}{ext}"));
            if img.exists() {
                c.removals.push(img);
            }
        }
    }
    for el in &elements {
        if let Some(href) = el.get("href").and_then(|v| v.as_str()).filter(|h| h.starts_with("/uploads/schematics/embeds/")) {
            let name = href.rsplit('/').next()?;
            if name.is_empty() || name == ".." || name == "." {
                return None;
            }
            let f = dir.join("embeds").join(name);
            if f.exists() {
                c.removals.push(f);
            }
        }
    }
    let schematic_id = sc.get("id")?.as_i64()?;
    if let Some(group) = schematic_floor_group(&c.db, schematic_id) {
        let wid = sc.get("world_id")?.as_i64()?;
        let others: Vec<(i64, String, Option<String>)> = {
            let mut st = c.db.prepare_cached(
                "SELECT s.id, s.slug, s.elements_json FROM schematic_floors f
                 JOIN schematics s ON s.id = f.schematic_id
                 WHERE f.world_id = ?1 AND f.group_id = ?2 AND s.id != ?3",
            ).ok()?;
            let rows = st.query_map(rusqlite::params![wid, group, schematic_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            }).ok()?;
            rows.filter_map(|r| r.ok()).collect()
        };
        for (other_id, _, raw) in others {
            let Some(raw) = raw else { continue };
            let Ok(Value::Array(mut other_elements)) = serde_json::from_str::<Value>(&raw) else { continue };
            if crate::map_floors::remove_portals_to(&mut other_elements, slug) {
                orm::update(
                    &c.db,
                    "schematics",
                    other_id,
                    &[("elements_json", s(&nd_render::py_dumps(&Value::Array(other_elements))))],
                )?;
                orm::bump_scene(&c.db, other_id, wid)?;
            }
        }
    }
    c.db.execute("DELETE FROM schematic_floors WHERE schematic_id = ?1", [schematic_id]).ok()?;
    c.db.execute("DELETE FROM cartographer_links WHERE world_id = ?1 AND kind = 'schematic' AND slug = ?2",
        rusqlite::params![sc.get("world_id")?.as_i64()?, slug]).ok()?;
    c.db.execute("DELETE FROM cartographer_playable WHERE schematic_id = ?1", [schematic_id]).ok()?;
    // Map events belong to the map: SQLite may hand this id to the next map, which must not inherit them.
    let _ = c.db.execute("DELETE FROM main.entity_map_links WHERE world_id = ?1 AND kind = 'schematic' AND ref = ?2",
        rusqlite::params![sc.get("world_id")?.as_i64()?, slug]);
    for table in ["map_events", "map_event_flags", "map_event_sessions", "map_event_touch", "map_event_log"] {
        let _ = c.db.execute(&format!("DELETE FROM main.{table} WHERE schematic_id = ?1"), [schematic_id]);
    }
    c.db.execute("DELETE FROM main.schematics WHERE id = ?1", [schematic_id]).ok()?;
    redirect("/maps")
}

/// `map_rooms._int`: a JSON whole number (a bool is not one); Err for a number past i64 (Python's)
fn room_int(v: Option<&Value>) -> Result<Option<i64>, ()> {
    match v {
        Some(Value::Number(n)) if n.is_i64() => Ok(n.as_i64()),
        Some(Value::Number(n)) if n.is_u64() => Err(()),
        _ => Ok(None),
    }
}

/// `map_rooms.clean_rooms` for a drawing (the refusals, and anything Python spells or rounds its own way: None)
pub(crate) fn clean_rooms(d: &Map<String, Value>) -> Option<Value> {
    if d.is_empty() {
        return Some(json!({}));
    }
    let cell = wall_num(d.get("cell")).filter(|c| (8.0..=400.0).contains(c))?;
    let ox = wall_num(d.get("ox")).unwrap_or(0.0);
    let oy = wall_num(d.get("oy")).unwrap_or(0.0);
    let (cols, rows) = (room_int(d.get("cols")).ok()??, room_int(d.get("rows")).ok()??);
    if !((1..=400).contains(&cols) && (1..=400).contains(&rows)) || cols * rows > 40000 {
        return None;
    }
    let (ox, oy) = (ox.max(0.0).min(cell), oy.max(0.0).min(cell));
    let mut spaces: Vec<Value> = vec![];
    let mut ids: Vec<i64> = vec![];
    if let Some(Value::Array(list)) = d.get("spaces") {
        for sp in list.iter().take(80) {
            let Some(sp) = sp.as_object() else { continue };
            let Some(sid) = room_int(sp.get("id")).ok()? else { continue };
            if !(1..=9999).contains(&sid) || ids.contains(&sid) {
                continue;
            }
            let name = keepsake_text(sp.get("name"), 60)?;
            let name = if name.is_empty() { format!("Room {sid}") } else { name };
            let kind = match sp.get("kind").and_then(|v| v.as_str()) {
                Some(k) if ["hall", "tavern", "bedroom", "kitchen", "storage", "corridor", "cell", "shrine", "library", "armory", "cave", "outdoor", "other"].contains(&k) => k,
                _ => "other",
            };
            ids.push(sid);
            spaces.push(json!({"id": sid, "name": name, "kind": kind}));
        }
    }
    let raw = d.get("cells")?.as_array()?;
    if raw.len() % 2 != 0 {
        return None;
    }
    let (mut runs, mut total): (Vec<i64>, i64) = (vec![], 0);
    for pair in raw.chunks(2) {
        let (sid, n) = (room_int(pair.first()).ok()??, room_int(pair.get(1)).ok()??);
        if n < 1 || sid < 0 {
            return None;
        }
        total = total.checked_add(n)?;
        if total > cols * rows {
            return None;
        }
        let sid = if sid != 0 && !ids.contains(&sid) { 0 } else { sid };
        if runs.len() >= 2 && runs[runs.len() - 2] == sid {
            *runs.last_mut()? += n;
        } else {
            runs.push(sid);
            runs.push(n);
        }
    }
    if total != cols * rows {
        return None;
    }
    let mut marks: Vec<Value> = vec![];
    let mut seen: Vec<(i64, i64, String)> = vec![];
    if let Some(Value::Array(list)) = d.get("marks") {
        for m in list.iter().take(5000) {
            let Some(m) = m.as_array().filter(|m| m.len() == 4) else { continue };
            let (Some(x), Some(y)) = (room_int(m.first()).ok()?, room_int(m.get(1)).ok()?) else { continue };
            let (Some(axis), Some(kind)) = (m[2].as_str(), m[3].as_str()) else { continue };
            if !(axis == "h" || axis == "v") || !["door", "window", "secret", "open"].contains(&kind) {
                continue;
            }
            if !((0..=cols).contains(&x) && (0..=rows).contains(&y)) || (axis == "h" && x >= cols) || (axis == "v" && y >= rows) {
                continue;
            }
            let key = (x, y, axis.to_string());
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            marks.push(json!([x, y, axis, kind]));
        }
    }
    let used: Vec<i64> = runs.iter().step_by(2).copied().filter(|s| *s != 0).collect();
    spaces.retain(|sp| sp["id"].as_i64().is_some_and(|i| used.contains(&i)));
    let mut out = Map::new();
    out.insert("cell".into(), json!(py_round(cell, 2)?));
    out.insert("ox".into(), json!(py_round(ox, 2)?));
    out.insert("oy".into(), json!(py_round(oy, 2)?));
    out.insert("cols".into(), json!(cols));
    out.insert("rows".into(), json!(rows));
    if d.get("clear") == Some(&Value::Bool(true)) {
        out.insert("clear".into(), json!(true));
    }
    out.insert("cells".into(), json!(runs));
    out.insert("spaces".into(), Value::Array(spaces));
    out.insert("marks".into(), Value::Array(marks));
    Some(Value::Object(out))
}

/// `rooms_detect`: the enclosed rooms of the stored walls as room-tool state (nothing stored); a map without a square grid and the
/// detector's refusals are Python's
fn sc_rooms_detect(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let cfg = sc_load(&sc, "grid_config_json", false)?;
    let grid = sc.get("grid_type").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("none");
    let Some(cell) = wall_num(cfg.get("cell_size")).filter(|c| *c > 0.0).filter(|_| grid == "square") else {
        return Some(bad400("Finding rooms needs a square grid: switch the map to a square grid first."));
    };
    let off = |k: &str| -> Option<f64> {
        match cfg.get(k) {
            v if !py_truthy(v) => Some(0.0),
            Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
            _ => None, // `%` of a string or a bool: Python's
        }
    };
    let (ox, oy) = (off("offset_x")?, off("offset_y")?);
    let Value::Array(stored) = sc_load(&sc, "walls_json", true)? else { return None };
    let (walls, _) = clean_walls(&stored, &sc)?;
    let dim = |k: &str, d: f64| sc.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).map_or(d, |v| v as f64);
    match crate::rooms::detect(&walls, dim("canvas_width", 2000.0), dim("canvas_height", 1500.0), cell, ox, oy)? {
        crate::rooms::Detected::Refused => None,
        crate::rooms::Detected::Rooms(state, info) => {
            let state = clean_rooms(state.as_object()?)?;
            json_response(&json!({"state": state, "info": info}))
        }
    }
}

/// The ValueErrors `map_rooms.clean_rooms` raises, in its order: Some(Some(message)) = Python's 400, Some(None) = no refusal, None = unsure
fn rooms_refusal(d: &Map<String, Value>) -> Option<Option<String>> {
    if d.is_empty() {
        return Some(None);
    }
    let cell_ok = wall_num(d.get("cell")).is_some_and(|c| (8.0..=400.0).contains(&c));
    if !cell_ok {
        return Some(Some("cell must be a size between 8 and 400 px".into()));
    }
    let (cols, rows) = (room_int(d.get("cols")).ok()?, room_int(d.get("rows")).ok()?);
    let (Some(cols), Some(rows)) = (cols, rows) else {
        return Some(Some("the room grid must be at most 400 squares a side and 40000 squares in all".into()));
    };
    if !((1..=400).contains(&cols) && (1..=400).contains(&rows)) || cols * rows > 40000 {
        return Some(Some("the room grid must be at most 400 squares a side and 40000 squares in all".into()));
    }
    let raw = match d.get("cells") {
        Some(Value::Array(a)) if a.len() % 2 == 0 => a,
        _ => return Some(Some("cells must be a list of [id, run, ...] pairs".into())),
    };
    let mut total: i64 = 0;
    for pair in raw.chunks(2) {
        let (sid, n) = (room_int(pair.first()).ok()?, room_int(pair.get(1)).ok()?);
        let (Some(sid), Some(n)) = (sid, n) else { return Some(Some("cells must hold whole numbers".into())) };
        if n < 1 || sid < 0 {
            return Some(Some("cells must hold whole numbers".into()));
        }
        total = total.checked_add(n)?;
        if total > cols * rows {
            return Some(Some("cells hold more squares than the grid has".into()));
        }
    }
    if total != cols * rows {
        return Some(Some("cells hold fewer squares than the grid has".into()));
    }
    Some(None)
}

/// `GET /maps/schematic/<slug>/walls.json` (app/routers/map_walls.py `walls_get`): every wall (secret doors too), the fog settings and every
/// light, for the editor
fn sc_walls_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let walls = sc_load(&sc, "walls_json", true)?;
    let fog = clean_fog(sc_load(&sc, "fog_json", false)?.as_object()?)?;
    let (lights, _) = clean_lights(sc_load(&sc, "lights_json", true)?.as_array()?, &sc)?;
    json_response(&json!({"walls": walls, "fog": fog, "lights": lights}))
}

/// `GET /maps/schematic/<slug>/rooms.json` (`rooms_get`): the room-drawing tool's state, {} when nothing is drawn
fn sc_rooms_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let stored = sc_load(&sc, "rooms_json", false)?;
    json_response(&clean_rooms(stored.as_object()?)?)
}

/// `GET /maps/schematic/<slug>/preview.svg` (app/main.py `schematic_preview_svg`): the elements drawn as a small SVG for the /maps list card,
/// the background picture inlined. Values Python would print its own way (inf / nan, a non-text label) are Python's.
fn sc_preview_svg(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    use base64::Engine;
    let Ok(sch) = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)) else {
        return Some(crate::idpages::refusal(404));
    };
    let wid = sch.get("world_id")?.as_i64()?;
    if !c.p.is_gm && Some(wid) != c.world_id() {
        return None; // another world's view rights: Python's
    }
    let world = c.db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok()?;
    if !crate::pages::section_ok(&c.p, Some(&world), "maps")? {
        return Some(crate::idpages::refusal(403));
    }
    let dim = |k: &str, d: i64| sch.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(d);
    let (cw, ch) = (dim("canvas_width", 2000), dim("canvas_height", 1500));
    let svg_resp = |body: String, cache: &str| Response::builder().header(header::CONTENT_TYPE, "image/svg+xml").header(header::CACHE_CONTROL, cache)
        .header("x-nd-served-by", "gateway").body(Body::from(body)).ok();
    if !crate::pages::edit_level(&c.p, &world, "maps")? && map_is_strict(&sch)? {
        return svg_resp(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {cw} {ch}\"><rect width=\"100%\" height=\"100%\" fill=\"#16161d\"/></svg>"), "private, no-cache");
    }
    let bg = sch.get("canvas_bg").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("dark");
    let bg_color = if bg == "dark" || bg == "grid-dark" { "#16161d" } else { "#f5f2ea" };
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let fl = |f: f64| -> Option<String> { f.is_finite().then(|| nd_render::py_float_repr(f)) };
    // `_n(v, d)`: float(v), or the default d AS GIVEN when float() refuses (so a default 4 prints "4", a converted 4 prints "4.0")
    let num = |v: Option<&Value>, d: f64, dlit: &str| -> Option<(f64, String)> {
        let dflt = Some((d, dlit.to_string()));
        let conv = |f: f64| f.is_finite().then(|| (f, nd_render::py_float_repr(f)));
        match v {
            None | Some(Value::Null) => dflt,
            Some(Value::Bool(b)) => conv(if *b { 1.0 } else { 0.0 }),
            Some(Value::Number(n)) => conv(n.as_f64()?),
            Some(Value::String(s)) => match s.trim().parse::<f64>() {
                Ok(f) if f.is_finite() && !s.trim().is_empty() && !s.contains('_') => conv(f),
                Ok(_) => None, // "inf", "nan", "1_0": Python's spelling
                Err(_) => dflt,
            },
            Some(_) => dflt,
        }
    };
    // str(x) of a stored value
    let pystr = |v: &Value| -> Option<String> {
        match v {
            Value::String(s) => Some(s.clone()),
            Value::Bool(b) => Some(if *b { "True" } else { "False" }.into()),
            Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
            Value::Number(n) => fl(n.as_f64()?),
            _ => None,
        }
    };
    let truthy = |v: Option<&Value>| crate::edits::py_truthy_pub(v);
    let or = |v: Option<&Value>, d: &str| -> Option<String> { if truthy(v) { pystr(v?) } else { Some(d.to_string()) } };
    let mut parts: Vec<String> = vec![];
    let image_url = sch.get("image_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !image_url.is_empty() {
        let uploads = c.cfg.db_path.parent()?.join("uploads");
        let rel = image_url.split_once("/uploads/").map_or(image_url.as_str(), |(_, r)| r);
        if let (Ok(src), Ok(root)) = (uploads.join(rel).canonicalize(), uploads.canonicalize()) {
            if src.starts_with(&root) && src.is_file() && std::fs::metadata(&src).ok()?.len() <= 4 * 1024 * 1024 {
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                let mime = match ext.as_str() {
                    "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", "avif" => "image/avif",
                    "svg" => "image/svg+xml", "bmp" => "image/bmp", "tif" | "tiff" => "image/tiff", "ico" => "image/vnd.microsoft.icon",
                    _ => "image/png",
                };
                let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&src).ok()?);
                parts.push(format!("<image href=\"data:{mime};base64,{data}\" x=\"0\" y=\"0\" width=\"{cw}\" height=\"{ch}\" preserveAspectRatio=\"none\"/>"));
            }
        }
    }
    let raw = sch.get("elements_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let elements: Vec<Value> = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        Ok(_) => return None, // a non-list: Python's TypeError
        Err(_) => vec![],
    };
    for e in elements.iter().take(600) {
        let Value::Object(e) = e else { continue };
        let et = or(e.get("type"), "")?.to_lowercase();
        let stroke = esc(&or(e.get("stroke"), "#888888")?);
        let sw = num(e.get("strokeW"), 2.0, "2")?.1;
        let fill = esc(&or(e.get("fill"), "none")?);
        let op = num(e.get("opacity"), 1.0, "1.0")?.0;
        let op_attr = if op != 1.0 { format!(" opacity=\"{}\"", fl(op.min(1.0).max(0.0))?) } else { String::new() };
        let n = |k: &str, d: f64, dl: &str| -> Option<String> { Some(num(e.get(k), d, dl)?.1) };
        match et.as_str() {
            "rect" => parts.push(format!("<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{sw}\" rx=\"{}\"{op_attr}/>",
                n("x", 0.0, "0.0")?, n("y", 0.0, "0.0")?, n("w", 50.0, "50")?, n("h", 50.0, "50")?, n("rx", 4.0, "4")?)),
            "circle" => parts.push(format!("<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{sw}\"{op_attr}/>",
                n("cx", 0.0, "0.0")?, n("cy", 0.0, "0.0")?, n("rx", 30.0, "30")?, n("ry", 30.0, "30")?)),
            "line" | "arrow" => {
                let (x1, y1, x2, y2) = (num(e.get("x1"), 0.0, "0.0")?.0, num(e.get("y1"), 0.0, "0.0")?.0, num(e.get("x2"), 0.0, "0.0")?.0, num(e.get("y2"), 0.0, "0.0")?.0);
                if et == "arrow" {
                    let ang = (y2 - y1).atan2(x2 - x1);
                    for off in [-2.5f64, 2.5] {
                        parts.push(format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{stroke}\" stroke-width=\"{sw}\"/>",
                            fl(x2)?, fl(y2)?, fl(x2 - 10.0 * (ang + off).cos())?, fl(y2 - 10.0 * (ang + off).sin())?));
                    }
                }
                parts.push(format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{stroke}\" stroke-width=\"{sw}\"{op_attr}/>", fl(x1)?, fl(y1)?, fl(x2)?, fl(y2)?));
            }
            "poly" | "pencil" => {
                let pts = if truthy(e.get("points")) { e.get("points") } else { e.get("pts") };
                if let Some(Value::Array(pts)) = pts {
                    if pts.len() >= 2 {
                        let mut out = vec![];
                        for p in pts {
                            if let Value::Array(p) = p {
                                if p.len() >= 2 {
                                    out.push(format!("{},{}", num(p.first(), 0.0, "0.0")?.1, num(p.get(1), 0.0, "0.0")?.1));
                                }
                            }
                        }
                        if !out.is_empty() {
                            parts.push(format!("<polyline points=\"{}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{sw}\"{op_attr}/>", out.join(" ")));
                        }
                    }
                }
            }
            "text" => {
                let label = if truthy(e.get("label")) { e.get("label") } else if truthy(e.get("text")) { e.get("text") } else { None };
                let label = match label { None => String::new(), Some(Value::String(s)) => s.clone(), Some(_) => return None };
                let size = if truthy(e.get("size")) { num(e.get("size"), 0.0, "0.0")?.1 } else { "18.0".to_string() };
                parts.push(format!("<text x=\"{}\" y=\"{}\" fill=\"{}\" font-size=\"{}\" font-family=\"sans-serif\">{}</text>",
                    n("x", 0.0, "0.0")?, n("y", 0.0, "0.0")?, if fill != "none" { fill.as_str() } else { "#dddddd" }, size, esc(&label)));
            }
            "token" | "pin" => {
                let ix = num(e.get("x"), 0.0, "0.0")?;
                let iy = num(e.get("y"), 0.0, "0.0")?;
                let cx = num(e.get("cx"), ix.0, &ix.1)?;
                let cy = num(e.get("cy"), iy.0, &iy.1)?;
                let r = num(e.get("r"), 14.0, "14")?;
                let tcolor = esc(&or(e.get("color"), "#c05050")?);
                parts.push(format!("<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{tcolor}\" stroke=\"#111\" stroke-width=\"2\"/>", cx.1, cy.1, r.1));
                let name = if truthy(e.get("name")) { e.get("name") } else { e.get("label") };
                if truthy(name) {
                    parts.push(format!("<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" fill=\"#dddddd\" font-size=\"14\" font-family=\"sans-serif\">{}</text>",
                        cx.1, fl(cy.0 + r.0 + 12.0)?, esc(&pystr(name?)?)));
                }
            }
            _ => {}
        }
    }
    let name = esc(sch.get("name").and_then(|v| v.as_str()).unwrap_or(""));
    let label = if parts.is_empty() && image_url.is_empty() {
        format!("<text x=\"{}\" y=\"{}\" text-anchor=\"end\" font-size=\"20\" font-family=\"sans-serif\" fill=\"#666666\">{name}</text>", cw - 16, ch - 14)
    } else {
        String::new()
    };
    svg_resp(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {cw} {ch}\" preserveAspectRatio=\"xMidYMid meet\"><rect width=\"{cw}\" height=\"{ch}\" fill=\"{bg_color}\"/>{}{label}</svg>", parts.concat()), "private, max-age=60")
}

fn sc_rooms(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let body = match body {
        Value::Null => Map::new(),
        Value::Array(a) if a.is_empty() => Map::new(),
        Value::Object(o) => o,
        _ => return Some(bad400("rooms must be an object")),
    };
    if let Some(msg) = rooms_refusal(&body)? {
        return Some(bad400(&msg));
    }
    let state = clean_rooms(&body)?;
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("rooms_json", s(&nd_render::py_dumps(&state)))])?;
    json_response(&json!({"rooms": state, "warnings": []}))
}

fn sc_lights(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let Some(list) = body.get("lights").and_then(|w| w.as_array()) else { return Some(bad400("lights must be a list")) };
    let (lights, warnings) = clean_lights(list, &sc)?;
    let v = Value::Array(lights);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("lights_json", s(&nd_render::py_dumps(&v)))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"lights": v, "warnings": warnings}))
}

fn sc_light(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let Some(id) = body.get("id").and_then(|v| v.as_str()).map(str::to_string) else { return Some(bad400("id required")) };
    let Value::Object(body) = body else { return None };
    let Value::Array(stored) = sc_load(&sc, "lights_json", true)? else { return None };
    let (mut lights, _) = clean_lights(&stored, &sc)?;
    let Some(l) = lights.iter_mut().find(|l| l["id"] == json!(id)) else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No such light")) };
    let l = l.as_object_mut()?;
    let on = match body.get("on") {
        Some(Value::Bool(b)) => *b,
        _ => !l["on"].as_bool()?,
    };
    l.insert("on".into(), json!(on));
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("lights_json", s(&nd_render::py_dumps(&Value::Array(lights))))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"id": id, "on": on}))
}

fn sc_fog(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let Value::Object(body) = body else { return Some(bad400("JSON object required")) };
    let cur = clean_fog(sc_load(&sc, "fog_json", false)?.as_object()?)?;
    let mut new = cur.clone();
    for key in ["enabled", "strict"] {
        if let Some(v) = body.get(key) {
            let Some(b) = v.as_bool() else { return Some(bad400(&format!("{key} must be true or false"))) };
            new.insert(key.into(), json!(b));
        }
    }
    if body.contains_key("range") {
        let mut one = Map::new();
        one.insert("range".into(), body["range"].clone());
        new.insert("range".into(), clean_fog(&one)?["range"].clone());
    }
    for key in ["darkness", "personal"] {
        if let Some(v) = body.get(key) {
            if !v.is_number() {
                return Some(bad400(&format!("{key} must be a number")));
            }
            new.insert(key.into(), v.clone());
        }
    }
    if body.get("reset") == Some(&Value::Bool(true)) {
        new.insert("epoch".into(), json!(cur["epoch"].as_i64()? + 1));
    }
    let new = clean_fog(&new)?;
    let v = Value::Object(new);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("fog_json", s(&nd_render::py_dumps(&v)))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&v)
}

fn sc_physics_graph(sc: &Map<String, Value>, walls_override: Option<&Value>) -> Option<crate::map_physics::PhysicsGraph> {
    let rooms = sc_load(sc, "rooms_json", false)?;
    let walls = match walls_override {
        Some(walls) => walls.clone(),
        None => sc_load(sc, "walls_json", true)?,
    };
    Some(crate::map_physics::derive_graph(&rooms, &walls))
}

fn sc_physics_state(sc: &Map<String, Value>) -> crate::map_physics::PhysicsState {
    let raw = sc.get("physics_json").and_then(Value::as_str);
    crate::map_physics::PhysicsState::safe_normalize_json(raw)
}

/// One automatic, bounded physics tick after a topology-changing door/window/container action.
/// It is called only while the stored state is enabled; its revision and tick still
/// participate in stale-write checks for later GM requests.
fn sc_auto_physics_tick(c: &mut Ctx, sc: &Map<String, Value>, walls_override: Option<&Value>) -> Option<()> {
    auto_physics_tick_db(&c.db, sc, walls_override)
}

/// The same tick for callers that have a connection but no request context (map events opening a door).
pub(crate) fn auto_physics_tick_db(db: &Connection, sc: &Map<String, Value>, walls_override: Option<&Value>) -> Option<()> {
    let mut state = sc_physics_state(sc);
    let graph = sc_physics_graph(sc, walls_override)?;
    state.synchronize_rooms(&graph);
    if state.enabled {
        crate::map_physics::tick(&mut state, &graph, 1).ok()?;
        let json = nd_render::py_dumps(&state.to_value());
        orm::update(db, "schematics", sc.get("id")?.as_i64()?, &[("physics_json", s(&json))])?;
    }
    Some(())
}

fn physics_room_id(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_string())
        }
        Value::Number(n) if n.is_i64() => n.as_i64().map(|n| n.to_string()),
        Value::Number(n) if n.is_u64() => n.as_u64().map(|n| n.to_string()),
        _ => None,
    }
}

fn sc_physics_stale(body: &Map<String, Value>, current: i64) -> Option<Result<(), Response<Body>>> {
    let requested = match body.get("revision").or_else(|| body.get("rev")).or_else(|| body.get("base_revision")) {
        Some(requested) => requested,
        None => return Some(Err(bad400("revision is required"))),
    };
    let requested = match requested {
        Value::Number(n) if n.is_i64() => n.as_i64()?.max(0),
        _ => return Some(Err(bad400("revision must be a whole number"))),
    };
    if requested != current {
        return Some(Err(crate::ai_more::detail(StatusCode::CONFLICT, "Stale physics revision")));
    }
    Some(Ok(()))
}

/// `GET /maps/schematic/<slug>/physics.json` (and `/physics`) — GM / Assistant only.
fn sc_physics_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let graph = sc_physics_graph(&sc, None)?;
    let mut state = sc_physics_state(&sc);
    state.synchronize_rooms(&graph);
    json_response(&crate::map_physics::to_value(&state, &graph))
}

/// `POST /maps/schematic/<slug>/physics` with action set/tick/reset.
fn sc_physics(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = if c.body.iter().all(|b| b.is_ascii_whitespace()) {
        Value::Object(Map::new())
    } else {
        match sc_body(c)? { Ok(body) => body, Err(r) => return Some(r) }
    };
    let Value::Object(body) = body else { return Some(bad400("JSON object required")) };

    let action = body.get("action").or_else(|| body.get("op")).or_else(|| body.get("mode"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if c.uri.path().ends_with("/physics/set") {
                "set".to_string()
            } else if c.uri.path().ends_with("/physics/tick") {
                "tick".to_string()
            } else if c.uri.path().ends_with("/physics/reset") {
                "reset".to_string()
            } else if body.get("reset") == Some(&Value::Bool(true)) {
                "reset".to_string()
            } else if body.contains_key("enabled") || body.contains_key("rooms") || body.contains_key("states")
                || body.contains_key("room_states") || body.contains_key("room_id") || body.contains_key("room")
            {
                "set".to_string()
            } else {
                "tick".to_string()
            }
        });
    if !matches!(action.as_str(), "set" | "tick" | "reset") {
        return Some(bad400("action must be set, tick or reset"));
    }

    let graph = sc_physics_graph(&sc, None)?;
    let mut state = sc_physics_state(&sc);
    state.synchronize_rooms(&graph);
    if let Some(stale) = sc_physics_stale(&body, state.revision) {
        if let Err(response) = stale {
            return Some(response);
        }
    }

    if action == "set" {
        if let Some(enabled) = body.get("enabled") {
            let Some(enabled) = enabled.as_bool() else { return Some(bad400("enabled must be true or false")) };
            state.enabled = enabled;
        }
        let room_patch = body.get("rooms")
            .or_else(|| body.get("states"))
            .or_else(|| body.get("room_states"));
        if let Some(patch) = room_patch {
            let known: std::collections::BTreeSet<String> = graph.nodes.iter().map(|node| node.id.clone()).collect();
            if let Err(message) = state.apply_rooms(patch, &known) {
                return Some(bad400(&message));
            }
        }
        if let Some(room_id) = body.get("room_id").and_then(physics_room_id) {
            if !graph.nodes.iter().any(|node| node.id == room_id) {
                return Some(bad400(&format!("Unknown physics room id: {room_id}")));
            }
            let mut patch = Map::new();
            for key in ["water", "fire", "gas", "heat", "pressure"] {
                if let Some(value) = body.get(key) {
                    patch.insert(key.to_string(), value.clone());
                }
            }
            let mut room = state.rooms.get(&room_id).cloned().unwrap_or_default();
            if let Err(message) = room.apply_patch(&patch) {
                return Some(bad400(&message));
            }
            state.rooms.insert(room_id, room);
        }
        if let Some(Value::Object(room) ) = body.get("room") {
            let room_id = room.get("id").or_else(|| room.get("room_id")).and_then(physics_room_id);
            if let Some(room_id) = room_id {
                if !graph.nodes.iter().any(|node| node.id == room_id) {
                    return Some(bad400(&format!("Unknown physics room id: {room_id}")));
                }
                let mut patch = room.clone();
                patch.remove("id");
                patch.remove("room_id");
                let mut state_room = state.rooms.get(&room_id).cloned().unwrap_or_default();
                if let Err(message) = state_room.apply_patch(&patch) {
                    return Some(bad400(&message));
                }
                state.rooms.insert(room_id, state_room);
            }
        }
        state.synchronize_rooms(&graph);
        state.bump_revision();
    } else if action == "tick" {
        let steps = body.get("steps").cloned().unwrap_or(json!(1));
        let steps = match crate::map_physics::normalize_steps(&steps) {
            Ok(steps) => steps,
            Err(message) => return Some(bad400(&message)),
        };
        if let Err(message) = crate::map_physics::tick(&mut state, &graph, steps) {
            return Some(bad400(&message));
        }
    } else {
        if let Some(enabled) = body.get("enabled") {
            let Some(enabled) = enabled.as_bool() else { return Some(bad400("enabled must be true or false")) };
            state.enabled = enabled;
        }
        state.reset(&graph);
    }

    let stored = nd_render::py_dumps(&state.to_value());
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("physics_json", s(&stored))])?;
    let wid = sc.get("world_id")?.as_i64()?;
    orm::touch(&c.db, wid)?;
    orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, wid)?;
    let mut answer = crate::map_physics::to_value(&state, &graph).as_object()?.clone();
    answer.insert("ok".into(), json!(true));
    answer.insert("action".into(), json!(action));
    json_response(&Value::Object(answer))
}

fn sc_door(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::Door, body) {
        Some(target) => target,
        None => return Some(bad400("wall_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::Door, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
        return Some(response);
    }

    let wall_id = target.id.clone();
    let unlock = body.get("unlock").and_then(Value::as_bool).unwrap_or(false);
    if body.contains_key("unlock") && body.get("unlock").is_some_and(|v| !v.is_boolean()) {
        return Some(bad400("unlock must be true or false"));
    }
    let want = match body.get("state") {
        None => None,
        Some(Value::String(state)) if matches!(state.as_str(), "open" | "closed") => Some(state.clone()),
        Some(Value::String(state)) if state == "broken" && c.p.is_gm => Some("broken".to_string()),
        Some(Value::String(_)) => return Some(bad400("state must be open, closed or broken")),
        Some(_) => return Some(bad400("state must be open, closed or broken")),
    };
    let Value::Array(mut walls) = sc_load(&sc, "walls_json", true)? else { return None };
    for wall in walls.iter_mut() {
        let wall = wall.as_object_mut()?;
        if wall.get("id").and_then(|v| v.as_str()) != Some(wall_id.as_str()) {
            continue;
        }
        let kind = wall.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(kind, "door" | "window" | "secret") {
            return Some(crate::idpages::refusal(404));
        }
        if !sc_interaction_wall_visible(c, &sc, &elements, wall) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That door is not visible"));
        }
        let state = want.clone().unwrap_or_else(|| {
            let old = wall.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
            match (kind, old) {
                ("window", _) => "closed".to_string(),
                (_, "open") => "closed".to_string(),
                (_, "broken") => "broken".to_string(),
                _ => "open".to_string(),
            }
        });
        if state == "broken" && !c.p.is_gm {
            return Some(bad400("Use the break interaction to break a door"));
        }
        if state == "open" && wall.get("locked").is_some_and(|v| py_truthy(Some(v))) {
            if !unlock {
                return Some(crate::ai_more::detail(StatusCode::CONFLICT, "Door is locked"));
            }
            if c.p.is_gm {
                wall.remove("locked");
            } else {
                return Some(crate::ai_more::detail(StatusCode::CONFLICT, "Door is locked"));
            }
        }
        if unlock && c.p.is_gm {
            wall.remove("locked");
        }
        let old_state = wall.get("state").and_then(|v| v.as_str()).unwrap_or("closed").to_string();
        wall.insert("state".into(), json!(state));
        let sid = sc.get("id")?.as_i64()?;
        let walls_value = Value::Array(walls.clone());
        orm::update(&c.db, "schematics", sid, &[("walls_json", s(&nd_render::py_dumps(&walls_value)))])?;
        let mut new_rev = scene_rev(&sc);
        if old_state != state {
            sc_auto_physics_tick(c, &sc, Some(&walls_value));
            if let Some(rev) = orm::bump_scene(&c.db, sid, sc.get("world_id")?.as_i64()?) {
                new_rev = rev;
            }
        }
        sc.insert("scene_rev".into(), json!(new_rev));
        let result = json!({"wall_id": wall_id, "state": state, "scene_rev": new_rev, "ok": true});
        sc_interaction_audit(c, &sc, crate::interactions::Action::Door, &target, &revisions, StatusCode::OK, &result);
        return json_response(&result);
    }
    Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No such door"))
}

/// Player/GM interaction that breaks a wall-mounted door/window or a breakable
/// container element. It is idempotent: breaking an already-broken target
/// returns the same result and never drops loot or entity data.
fn sc_break(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let wid = sc.get("world_id")?.as_i64()?;
    let body = match sc_body(c)? { Ok(body) => body, Err(r) => return Some(r) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or("");

    if kind == "wall" || kind == "door" || kind == "window" {
        let target = body.get("wall_id").and_then(|v| v.as_str()).map(str::to_string)?;
        let target = crate::interactions::Target {
            kind: crate::interactions::TargetKind::Wall,
            id: target,
        };
        if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::Break, &target, &revisions)? {
            return Some(response);
        }
        if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
            return Some(response);
        }
        let Value::Array(mut walls) = sc_load(&sc, "walls_json", true)? else { return None };
        let mut found = false;
        let mut changed = false;
        for wall in walls.iter_mut() {
            let Some(w) = wall.as_object_mut() else { continue };
            if w.get("id").and_then(|v| v.as_str()) == Some(target.id.as_str()) {
                let wall_kind = w.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                if !matches!(wall_kind, "door" | "window" | "secret") {
                    return Some(bad400("Only doors and windows can be broken"));
                }
                if w.get("breakable") != Some(&Value::Bool(true)) {
                    return Some(bad400("That door or window is not breakable"));
                }
                if !sc_interaction_wall_visible(c, &sc, &elements, w) {
                    return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That door or window is not visible"));
                }
                let old_state = w.get("state").and_then(|v| v.as_str()).unwrap_or("closed").to_string();
                w.insert("state".into(), json!("broken"));
                w.insert("breakable".into(), json!(true));
                w.remove("locked");
                found = true;
                if old_state != "broken" {
                    changed = true;
                    // The caller below bumps scene once; the physics helper updates
                    // physics_json in the same transaction when it is enabled.
                    sc_auto_physics_tick(c, &sc, Some(&Value::Array(walls.clone())));
                }
                break;
            }
        }
        if !found {
            return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No such door or window"));
        }
        let sid = sc.get("id")?.as_i64()?;
        orm::update(&c.db, "schematics", sid, &[("walls_json", s(&nd_render::py_dumps(&Value::Array(walls.clone()))))])?;
        let mut new_rev = scene_rev(&sc);
        if changed {
            if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
                new_rev = rev;
            }
        }
        sc.insert("scene_rev".into(), json!(new_rev));
        let result = json!({"kind":"wall","wall_id":target.id,"state":"broken","scene_rev":new_rev,"ok":true});
        sc_interaction_audit(c, &sc, crate::interactions::Action::Break, &target, &revisions, StatusCode::OK, &result);
        return json_response(&result);
    }

    if kind == "element" || kind == "container" {
        let target = body.get("element_id").and_then(|v| v.as_str()).map(str::to_string)?;
        let target = crate::interactions::Target {
            kind: crate::interactions::TargetKind::Element,
            id: target,
        };
        if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::Break, &target, &revisions)? {
            return Some(response);
        }
        if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
            return Some(response);
        }
        let mut found = false;
        let mut changed = false;
        let strict_elements = elements.clone();
        for element in elements.iter_mut() {
            let Some(el) = element.as_object_mut() else { continue };
            if el.get("id").and_then(|v| v.as_str()) != Some(target.id.as_str()) {
                continue;
            }
            let label = el.get("label").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let text = el.get("text").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let container = el.get("breakable").and_then(|v| v.as_bool()) == Some(true)
                || el.get("container").and_then(|v| v.as_bool()) == Some(true)
                || ["container","chest","crate","barrel","cabinet","box"].iter().any(|name| label.contains(name) || text.contains(name));
            if !container {
                return Some(bad400("Only breakable containers can be broken"));
            }
            if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
                return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That container is not visible"));
            }
            let was_broken = el.get("broken").and_then(|v| v.as_bool()) == Some(true)
                || el.get("state").and_then(|v| v.as_str()) == Some("broken");
            el.insert("broken".into(), json!(true));
            el.insert("breakable".into(), json!(true));
            el.insert("hp".into(), json!(0));
            if !was_broken {
                changed = true;
                sc_auto_physics_tick(c, &sc, None);
            }
            found = true;
            break;
        }
        if !found {
            return Some(crate::idpages::refusal(404));
        }
        let text = nd_render::py_dumps(&Value::Array(elements));
        let sid = sc.get("id")?.as_i64()?;
        orm::update(&c.db, "schematics", sid, &[("elements_json", s(&text))])?;
        let mut new_rev = scene_rev(&sc);
        if changed {
            if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
                new_rev = rev;
            }
        }
        sc.insert("scene_rev".into(), json!(new_rev));
        let result = json!({"kind":"element","element_id":target.id,"broken":true,"scene_rev":new_rev,"ok":true});
        sc_interaction_audit(c, &sc, crate::interactions::Action::Break, &target, &revisions, StatusCode::OK, &result);
        return json_response(&result);
    }

    Some(bad400("kind must be wall, door, window, element or container"))
}

fn sc_interaction_sync_combat(c: &Ctx, sc: &Map<String, Value>, elements: &[Value]) -> Option<i64> {
    let wid = sc.get("world_id")?.as_i64()?;
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)?;
    let mut combat = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
    let (changed, combat_text) = scene_sync_tokens_to_combat(c, sc, elements, &combat)?;
    if changed {
        orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&combat_text))])?;
        let rev = combat_touch(c, &combat)?;
        combat = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
        let _ = orm::touch(&c.db, wid);
        return Some(combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(rev));
    }
    Some(combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(0))
}

fn sc_move_element(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::MoveElement, body) {
        Some(target) => target,
        None => return Some(bad400("element_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::MoveElement, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let (x, y) = match crate::interactions::finite_target_position(body) {
        Some(position) => position,
        None => return Some(bad400("x and y must be finite JSON numbers")),
    };
    let cw = sc.get("canvas_width").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(2000) as f64;
    let ch = sc.get("canvas_height").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1500) as f64;
    let (x, y) = (x.max(0.0).min(cw), y.max(0.0).min(ch));
    if !sc_interaction_position_visible(c, &sc, &elements, x, y) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That position is not visible"));
    }
    let wid = sc.get("world_id")?.as_i64()?;
    let own: Vec<i64> = sc_own_pcs(c, wid)?.iter().filter_map(|pc| pc.get("id").and_then(|v| v.as_i64())).collect();
    let mut found = false;
    let mut changed = false;
    let strict_elements = elements.clone();
    for element in elements.iter_mut() {
        let Some(el) = element.as_object_mut() else { continue };
        if el.get("id").and_then(|v| v.as_str()) != Some(target.id.as_str()) {
            continue;
        }
        let own_token = el.get("type").and_then(|v| v.as_str()) == Some("token")
            && el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|pc| own.contains(&pc));
        if !c.p.is_gm && !own_token && !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That element is not visible"));
        }
        if py_truthy(el.get("locked")) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "This element is locked"));
        }
        if !c.p.is_gm {
            let own_token = el.get("type").and_then(|v| v.as_str()) == Some("token")
                && el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|pc| own.contains(&pc));
            let player_movable = el.get("movable_by_players").and_then(|v| v.as_bool()).unwrap_or(false)
                || el.get("player_movable").and_then(|v| v.as_bool()).unwrap_or(false)
                || el.get("movable").and_then(|v| v.as_bool()).unwrap_or(false);
            if !own_token && !player_movable {
                return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "You cannot move that element"));
            }
        }
        if let Some(old) = el.get("x").and_then(Value::as_f64) {
            if old != x {
                changed = true;
            }
            el.insert("x".into(), json!(x));
        } else if el.get("x").is_some() {
            el.insert("x".into(), json!(x));
            changed = true;
        }
        if let Some(old) = el.get("y").and_then(Value::as_f64) {
            if old != y {
                changed = true;
            }
            el.insert("y".into(), json!(y));
        } else if el.get("y").is_some() {
            el.insert("y".into(), json!(y));
            changed = true;
        }
        if el.get("x").is_none() && el.get("cx").is_some() {
            let old = el.get("cx").and_then(Value::as_f64).unwrap_or(x);
            if old != x {
                changed = true;
            }
            el.insert("cx".into(), json!(x));
        }
        if el.get("y").is_none() && el.get("cy").is_some() {
            let old = el.get("cy").and_then(Value::as_f64).unwrap_or(y);
            if old != y {
                changed = true;
            }
            el.insert("cy".into(), json!(y));
        }
        if el.get("x").is_none() && el.get("cx").is_none() && el.get("x1").is_some() && el.get("y1").is_some() {
            let old_x = el.get("x1").and_then(Value::as_f64).unwrap_or(x);
            let old_y = el.get("y1").and_then(Value::as_f64).unwrap_or(y);
            let dx = x - old_x;
            let dy = y - old_y;
            if dx != 0.0 || dy != 0.0 {
                changed = true;
            }
            for key_x in ["x1", "x2"] {
                if let Some(Value::Number(n)) = el.get(key_x) {
                    if let Some(v) = n.as_f64() {
                        el.insert(key_x.into(), json!(v + dx));
                    }
                }
            }
            for key_y in ["y1", "y2"] {
                if let Some(Value::Number(n)) = el.get(key_y) {
                    if let Some(v) = n.as_f64() {
                        el.insert(key_y.into(), json!(v + dy));
                    }
                }
            }
        }
        found = true;
        break;
    }
    if !found {
        return Some(crate::idpages::refusal(404));
    }
    let sid = sc.get("id")?.as_i64()?;
    let element_text = nd_render::py_dumps(&Value::Array(elements.clone()));
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&element_text))])?;
    let mut new_rev = scene_rev(&sc);
    if changed {
        if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
            new_rev = rev;
        }
    }
    let combat_rev = sc_interaction_sync_combat(c, &sc, &elements);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({
        "ok": true,
        "element_id": target.id,
        "x": x,
        "y": y,
        "scene_rev": new_rev,
        "combat_rev": combat_rev.unwrap_or(0)
    });
    sc_interaction_audit(c, &sc, crate::interactions::Action::MoveElement, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

fn sc_visibility_value(body: &Map<String, Value>) -> Option<Option<bool>> {
    for key in ["visible_to_players", "visible", "self_visible"] {
        if let Some(value) = body.get(key) {
            return match value {
                Value::Bool(value) => Some(Some(*value)),
                _ => Some(None),
            };
        }
    }
    if let Some(value) = body.get("hidden") {
        return match value {
            Value::Bool(hidden) => Some(Some(!*hidden)),
            _ => Some(None),
        };
    }
    Some(None)
}

fn sc_sync_element_visibility(c: &Ctx, sc: &Map<String, Value>, element: &Map<String, Value>, visible: bool) -> Option<i64> {
    let wid = sc.get("world_id")?.as_i64()?;
    let cid = element.get("combatant_id").and_then(|v| v.as_str())?.to_string();
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)?;
    let mut combat = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
    let mut combatants = obj_list(combat.get("combatants_json"))?;
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for combatant in &combatants {
        if let Some(id) = combatant.get("id").and_then(|v| v.as_str()) {
            *counts.entry(id.to_string()).or_insert(0) += 1;
        }
    }
    if counts.get(&cid).copied().unwrap_or(0) != 1 {
        return combat.get("rev").and_then(|v| v.as_i64());
    }
    let mut changed = false;
    for combatant in &mut combatants {
        if combatant.get("id").and_then(|v| v.as_str()) == Some(cid.as_str()) {
            if combatant.get("visible").and_then(|v| v.as_bool()) != Some(visible) {
                combatant.insert("visible".into(), json!(visible));
                changed = true;
            }
            break;
        }
    }
    if changed {
        let text = nd_render::py_dumps(&Value::Array(combatants.into_iter().map(Value::Object).collect()));
        orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&text))])?;
        let rev = combat_touch(c, &combat)?;
        let _ = orm::touch(&c.db, wid);
        return Some(rev);
    }
    combat.get("rev").and_then(|v| v.as_i64())
}

fn sc_body_visibility(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::BodyVisibility, body) {
        Some(target) => target,
        None => return Some(bad400("element_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::BodyVisibility, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let visible = match sc_visibility_value(body)? {
        Some(value) => value,
        None => return Some(bad400("visible_to_players, visible or hidden must be true or false")),
    };
    let wid = sc.get("world_id")?.as_i64()?;
    let own: Vec<i64> = sc_own_pcs(c, wid)?.iter().filter_map(|pc| pc.get("id").and_then(|v| v.as_i64())).collect();
    let strict_elements = elements.clone();
    let mut found = false;
    let mut changed = false;
    let mut combat_rev = 0i64;
    for element in elements.iter_mut() {
        let Some(el) = element.as_object_mut() else { continue };
        if el.get("id").and_then(|v| v.as_str()) != Some(target.id.as_str()) {
            continue;
        }
        if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That element is not visible"));
        }
        if !c.p.is_gm {
            let own_token = el.get("type").and_then(|v| v.as_str()) == Some("token")
                && el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|pc| own.contains(&pc));
            let body_marker = el.get("body").and_then(|v| v.as_bool()).unwrap_or(false)
                || el.get("corpse").and_then(|v| v.as_bool()).unwrap_or(false)
                || matches!(el.get("source").and_then(|v| v.as_str()), Some("body" | "corpse"));
            if !own_token && body_marker {
                let Some(cid) = el.get("combatant_id").and_then(|v| v.as_str()).map(str::to_string)
                    .or_else(|| el.get("combatant_id").and_then(|v| v.as_i64()).map(|id| id.to_string()))
                    else { return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That body is not linked to a combatant")); };
                let eligible = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)
                    .and_then(|combat_id| row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", combat_id))
                    .and_then(|combat| combat.get("combatants_json").and_then(|v| v.as_str()).map(str::to_string))
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|value| value.as_array().cloned())
                    .is_some_and(|combatants| combatants.iter().any(|combatant| {
                        let id = combatant.get("id").and_then(|v| v.as_str()).map(str::to_string)
                            .or_else(|| combatant.get("id").and_then(|v| v.as_i64()).map(|id| id.to_string()))
                            .unwrap_or_default();
                        if id != cid { return false; }
                        let status_dead = combatant.get("status").and_then(|v| v.as_str()) == Some("dead");
                        let max_hp = combatant.get("max_hp").and_then(|v| v.as_i64()).unwrap_or(0);
                        let hp = combatant.get("hp").and_then(|v| v.as_i64()).unwrap_or(max_hp);
                        let stunned = combatant.get("conditions").and_then(|v| v.as_array())
                            .is_some_and(|conditions| conditions.iter().any(|condition| condition.as_str()
                                .is_some_and(|value| value.to_ascii_lowercase().contains("stun"))));
                        status_dead || (max_hp > 0 && hp <= 0) || stunned
                    }));
                if !eligible {
                    return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That body is not dead or stunned"));
                }
            } else if !own_token && !body_marker {
                return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "You cannot change that element's visibility"));
            }
        }
        let old = el.get("visible_to_players").and_then(|v| v.as_bool()).unwrap_or(true);
        if old != visible {
            el.insert("visible_to_players".into(), json!(visible));
            changed = true;
        } else if !el.contains_key("visible_to_players") {
            el.insert("visible_to_players".into(), json!(visible));
            changed = true;
        }
        found = true;
        combat_rev = sc_sync_element_visibility(c, &sc, el, visible).unwrap_or(combat_rev);
        break;
    }
    if !found {
        return Some(crate::idpages::refusal(404));
    }
    let sid = sc.get("id")?.as_i64()?;
    let element_text = nd_render::py_dumps(&Value::Array(elements.clone()));
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&element_text))])?;
    let mut new_rev = scene_rev(&sc);
    if changed {
        if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
            new_rev = rev;
        }
    }
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({
        "ok": true,
        "element_id": target.id,
        "visible_to_players": visible,
        "scene_rev": new_rev,
        "combat_rev": combat_rev
    });
    sc_interaction_audit(c, &sc, crate::interactions::Action::BodyVisibility, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

fn sc_self_visibility(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let wid = sc.get("world_id")?.as_i64()?;
    let own = sc_own_pcs(c, wid)?;
    let requested_pc = body.get("pc_id").and_then(Value::as_i64);
    let active = sc_active_pc(c, wid, &elements)??;
    let pc_id = requested_pc.unwrap_or_else(|| active.get("id").and_then(|v| v.as_i64()).unwrap_or(0));
    if !own.iter().any(|pc| pc.get("id").and_then(|v| v.as_i64()) == Some(pc_id)) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours"));
    }
    let token_id = body.get("token_id").and_then(Value::as_str).map(str::to_string);
    let mut target_id = token_id.clone();
    if target_id.is_none() {
        target_id = elements.iter().find_map(|element| {
            let el = element.as_object()?;
            if el.get("type").and_then(|v| v.as_str()) == Some("token")
                && el.get("pc_id").and_then(|v| v.as_i64()) == Some(pc_id) {
                el.get("id").and_then(|v| v.as_str()).map(str::to_string)
            } else {
                None
            }
        });
    }
    let target_id = match target_id {
        Some(id) => id,
        None => return Some(crate::idpages::refusal(404)),
    };
    let target = crate::interactions::Target {
        kind: crate::interactions::TargetKind::Token,
        id: target_id,
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::SelfVisibility, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let visible = match sc_visibility_value(body)? {
        Some(value) => value,
        None => return Some(bad400("visible_to_players, visible or hidden must be true or false")),
    };
    let strict_elements = elements.clone();
    let mut found = false;
    let mut changed = false;
    let mut combat_rev = 0i64;
    for element in elements.iter_mut() {
        let Some(el) = element.as_object_mut() else { continue };
        if el.get("id").and_then(|v| v.as_str()) != Some(target.id.as_str()) {
            continue;
        }
        if el.get("pc_id").and_then(|v| v.as_i64()) != Some(pc_id) && !c.p.is_gm {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That token is not yours"));
        }
        if c.p.is_gm {
            // GM always may reveal or hide.
        } else if el.get("pc_id").and_then(|v| v.as_i64()) == Some(pc_id) {
            // The owner may reveal or conceal their own token even if it is
            // currently hidden from other players.
        } else if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That token is not visible"));
        }
        let old = el.get("visible_to_players").and_then(|v| v.as_bool()).unwrap_or(true);
        if old != visible {
            el.insert("visible_to_players".into(), json!(visible));
            changed = true;
        } else if !el.contains_key("visible_to_players") {
            el.insert("visible_to_players".into(), json!(visible));
            changed = true;
        }
        found = true;
        combat_rev = sc_sync_element_visibility(c, &sc, el, visible).unwrap_or(combat_rev);
        break;
    }
    if !found {
        return Some(crate::idpages::refusal(404));
    }
    let sid = sc.get("id")?.as_i64()?;
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements.clone()))))])?;
    let mut new_rev = scene_rev(&sc);
    if changed {
        if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
            new_rev = rev;
        }
    }
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({
        "ok": true,
        "token_id": target.id,
        "visible_to_players": visible,
        "scene_rev": new_rev,
        "combat_rev": combat_rev
    });
    sc_interaction_audit(c, &sc, crate::interactions::Action::SelfVisibility, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

fn sc_drop_item(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::DropItem, body) {
        Some(target) => target,
        None => return Some(bad400("lid, loot_id or name required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::DropItem, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
        return Some(response);
    }
    let wid = sc.get("world_id")?.as_i64()?;
    let pc = sc_active_pc(c, wid, &elements)??;
    if let Some(requested) = body.get("pc_id").and_then(Value::as_i64) {
        if pc.get("id").and_then(|v| v.as_i64()) != Some(requested) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours"));
        }
    }
    let qty = match body.get("qty") {
        None | Some(Value::Null) => 1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?.max(1).min(9999),
        _ => return Some(bad400("qty must be a whole number")),
    };
    let (x, y) = match crate::interactions::finite_target_position(body) {
        Some(position) => position,
        None => return Some(bad400("x and y must be finite JSON numbers")),
    };
    let cw = sc.get("canvas_width").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(2000) as f64;
    let ch = sc.get("canvas_height").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1500) as f64;
    let (x, y) = (x.max(0.0).min(cw), y.max(0.0).min(ch));
    if !sc_interaction_position_visible(c, &sc, &elements, x, y) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That position is not visible"));
    }

    let mut name = String::new();
    let mut removed_from = "equipment".to_string();
    if let Some(lid) = body.get("lid").and_then(Value::as_str).or_else(|| body.get("loot_id").and_then(Value::as_str)) {
        let mut found_party = None;
        for party_id in pc_party_ids(c, &pc)? {
            let party = row(&c.db, "SELECT * FROM parties WHERE id = ?1", party_id)?;
            let loot = load_loot(&party)?;
            if let Some(index) = loot.iter().position(|item| item.get("lid").and_then(|v| v.as_str()) == Some(lid)) {
                let mut loot = loot;
                let have = loot[index].get("qty").and_then(|v| v.as_i64()).unwrap_or(1);
                if qty > have {
                    return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("Only {have} available")));
                }
                name = loot[index].get("name").and_then(|v| v.as_str()).unwrap_or("Item").to_string();
                if qty >= have {
                    loot.remove(index);
                } else {
                    loot[index].insert("qty".into(), json!(have - qty));
                }
                let loot_text = nd_render::py_dumps(&Value::Array(
                    loot.into_iter().map(Value::Object).collect()
                ));
                orm::update(&c.db, "parties", party_id, &[("loot_json", s(&loot_text))])?;
                found_party = Some(party_id);
                removed_from = "party-loot".to_string();
                break;
            }
        }
        if found_party.is_none() {
            return Some(crate::ai_more::detail(StatusCode::CONFLICT, "That loot item no longer exists"));
        }
    } else {
        let requested_name = body.get("name").and_then(Value::as_str)
            .map(str::trim).filter(|value| !value.is_empty())
            .map(str::to_string);
        let raw = pc.get("equipment_json").and_then(|v| v.as_str()).filter(|value| !value.is_empty()).unwrap_or("[]");
        let Value::Array(mut equipment) = canonical_json(&raw)? else { return None };
        let mut found = false;
        let mut name_match = requested_name.clone();
        let mut match_index = None;
        for (index, item) in equipment.iter().enumerate() {
            let item_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let matches = name_match.as_ref().is_some_and(|wanted| strip(wanted).to_ascii_lowercase() == strip(item_name).to_ascii_lowercase());
            if !matches {
                continue;
            }
            match_index = Some(index);
            break;
        }
        if let Some(index) = match_index {
            let item_name = equipment[index].get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let have = equipment[index].get("qty").and_then(|v| v.as_i64()).unwrap_or(1).max(1);
            if qty > have {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("Only {have} available")));
            }
            name = item_name.to_string();
            if qty >= have {
                equipment.remove(index);
            } else {
                equipment[index].as_object_mut()?.insert("qty".into(), json!(have - qty));
            }
            found = true;
        }
        if !found {
            return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "That item is not in your equipment"));
        }
        let pc_id = pc.get("id")?.as_i64()?;
        orm::update(&c.db, "player_characters", pc_id, &[("equipment_json", s(&nd_render::py_dumps(&Value::Array(equipment))))])?;
    }
    if name.is_empty() {
        name = body.get("name").and_then(|v| v.as_str()).unwrap_or("Item").to_string();
    }
    name = take_chars(&strip(&name), 120);
    let mut item_id = format!("drop-{:08x}", rand::random::<u32>());
    while elements.iter().any(|element| element.get("id").and_then(|v| v.as_str()) == Some(item_id.as_str())) {
        item_id = format!("drop-{:08x}", rand::random::<u32>());
    }
    elements.push(json!({
        "id": item_id,
        "type": "token",
        "source": "item",
        "name": name,
        "qty": qty,
        "x": x,
        "y": y,
        "r": 16,
        "color": "#f0c040",
        "visible_to_players": true
    }));
    let sid = sc.get("id")?.as_i64()?;
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements.clone()))))])?;
    let mut new_rev = scene_rev(&sc);
    if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
        new_rev = rev;
    }
    orm::touch(&c.db, wid);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({
        "ok": true,
        "item_id": item_id,
        "name": name,
        "qty": qty,
        "removed_from": removed_from,
        "x": x,
        "y": y,
        "scene_rev": new_rev
    });
    sc_interaction_audit(c, &sc, crate::interactions::Action::DropItem, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

/// The viewer's characters in the map's world, oldest first
fn sc_own_pcs(c: &Ctx, wid: i64) -> Option<Vec<Map<String, Value>>> {
    let mut st = c.db.prepare_cached("SELECT * FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2 ORDER BY id").ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map([wid, c.p.user_id], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    Some(rows)
}

/// `_active_own_pc`: the viewer's character with a token on the map, else their first
fn sc_active_pc(c: &Ctx, wid: i64, elements: &[Value]) -> Option<Option<Map<String, Value>>> {
    let own = sc_own_pcs(c, wid)?;
    let on_map: Vec<&Value> = elements.iter().filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("token") && py_truthy(e.get("pc_id"))).filter_map(|e| e.get("pc_id")).collect();
    let hit = own.iter().find(|p| on_map.iter().any(|v| v.as_i64().is_some() && v.as_i64() == p.get("id").and_then(|i| i.as_i64()))).or(own.first());
    Some(hit.cloned())
}

/// `_merge_equipment_item(pc, name, qty)`: the new equipment_json (a list Python reads its own way, or a name lower() changes beyond
/// ASCII: None)
fn sc_merge_item(pc: &Map<String, Value>, name: &str, qty: i64) -> Option<String> {
    let raw = pc.get("equipment_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]").to_string();
    let Value::Array(mut eq) = canonical_json(&raw)? else { return None };
    if !eq.iter().all(|it| it.is_object()) {
        return None;
    }
    let want = strip(name).to_lowercase();
    let mut hit = None;
    for (i, it) in eq.iter().enumerate() {
        let n = match it.get("name") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(t)) => strip(t).to_lowercase(),
            Some(Value::String(t)) if t.is_empty() => String::new(),
            _ => return None,
        };
        if n == want {
            hit = Some(i);
            break;
        }
    }
    match hit {
        Some(i) => {
            let it = eq[i].as_object_mut()?;
            let have = match it.get("qty") {
                None | Some(Value::Null) | Some(Value::Bool(false)) => 0,
                Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
                _ => return None,
            };
            it.insert("qty".into(), json!(have + qty));
        }
        None => eq.push(json!({"name": name, "qty": qty, "weight": 0, "equipped": false, "notes": ""})),
    }
    Some(nd_render::py_dumps(&Value::Array(eq)))
}

fn sc_find<'a>(elements: &'a mut [Value], token_id: &str, source: Option<&str>) -> Option<&'a mut Map<String, Value>> {
    elements.iter_mut().filter_map(|e| e.as_object_mut()).find(|e| {
        e.get("id").and_then(|i| i.as_str()) == Some(token_id) && e.get("type").and_then(|t| t.as_str()) == Some("token")
            && source.is_none_or(|s| e.get("source").and_then(|v| v.as_str()) == Some(s))
    })
}

/// `not el.get("visible_to_players", True)` / `el.get("locked")`: the token is hidden from players or locked
fn sc_closed(el: &Map<String, Value>) -> bool {
    el.get("visible_to_players").is_some_and(|v| !py_truthy(Some(v))) || py_truthy(el.get("locked"))
}

fn sc_patch_token(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (slug, token_id) = key.split_once('/')?;
    let found = c.db.query_row("SELECT id FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| r.get::<_, i64>(0));
    if found.is_err() {
        return Some(crate::idpages::refusal(404));
    }
    let mut sc = if c.p.is_gm || c.is_assistant() {
        sc_for_manager(c, slug)?
    } else {
        sc_for_player(c, slug)?.0
    };
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let Value::Array(mut elements) = canonical_json(raw)? else { return None };
    let b = c.json()?;
    let revisions = match sc_interaction_revisions(c, &sc, &b)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = crate::interactions::Target {
        kind: crate::interactions::TargetKind::Token,
        id: token_id.to_string(),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let combat_rev = revisions.combat_rev;
    let strict_elements = elements.clone();
    let el = sc_find(&mut elements, token_id, None)?;
    let wid = sc.get("world_id")?.as_i64()?;
    let is_gm = c.p.is_gm;
    let own: Vec<i64> = if is_gm {
        vec![]
    } else {
        sc_own_pcs(c, wid)?.iter().filter_map(|p| p.get("id").and_then(|i| i.as_i64())).collect()
    };
    if !c.p.is_gm {
        if el.get("pc_id").and_then(|v| v.as_i64()).is_none_or(|p| !own.contains(&p)) || sc_closed(el) {
            return None;
        }
    }
    let own_token = el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|pc| own.contains(&pc));
    if !is_gm && !own_token && !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That token is not visible"));
    }
    if let Some(x) = b.get("x") {
        let n = match x { Value::Number(n) => n.as_f64(), _ => None }?;
        if !n.is_finite() { return None; }
        el.insert("x".into(), json!(n.max(0.0).min(sc.get("canvas_width").and_then(|v| v.as_i64()).unwrap_or(2000) as f64)));
    }
    if let Some(y) = b.get("y") {
        let n = match y { Value::Number(n) => n.as_f64(), _ => None }?;
        if !n.is_finite() { return None; }
        el.insert("y".into(), json!(n.max(0.0).min(sc.get("canvas_height").and_then(|v| v.as_i64()).unwrap_or(1500) as f64)));
    }
    if let (Some(x), Some(y)) = (el.get("x").and_then(Value::as_f64), el.get("y").and_then(Value::as_f64)) {
        if !sc_interaction_position_visible(c, &sc, &strict_elements, x, y) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That position is not visible"));
        }
    }
    if let Some(v) = b.get("name") {
        if !c.p.is_gm { return Some(bad400("Only GM may change token names")); }
        if let Some(s) = v.as_str() { el.insert("name".into(), json!(take_chars(&nd_render::text::py_split_join(s), 120))); }
        else { return None; }
    }
    if let Some(v) = b.get("hp") {
        if !c.p.is_gm { return Some(bad400("Only GM may change token HP")); }
        if v.is_i64() || v.is_u64() { el.insert("hp".into(), v.clone()); } else { return None; }
    }
    if let Some(v) = b.get("max_hp") {
        if !c.p.is_gm { return Some(bad400("Only GM may change token HP")); }
        if v.is_i64() || v.is_u64() { el.insert("max_hp".into(), v.clone()); } else { return None; }
    }
    if let Some(v) = b.get("conditions") {
        if !c.p.is_gm { return Some(bad400("Only GM may change token conditions")); }
        if let Value::Array(a) = v {
            let clean: Vec<Value> = a.iter().filter_map(|v| v.as_str().map(|s| json!(s))).collect();
            el.insert("conditions".into(), Value::Array(clean));
        } else { return None; }
    }
    let mut cs = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)
        .and_then(|id| row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", id));
    if let Some(sent) = combat_rev {
        if let Some(ref combat) = cs {
            if sent != combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(0) {
                return stale_scene_response(&sc, Some(combat), "This encounter changed while you were editing it.");
            }
        }
    }
    let element_text = nd_render::py_dumps(&Value::Array(elements.clone()));
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&element_text))])?;
    if let Some(combat) = cs.as_mut() {
        let (changed, combat_text) = scene_sync_tokens_to_combat(c, &sc, &elements, combat)?;
        if changed {
            let cid = combat.get("id")?.as_i64()?;
            orm::update(&c.db, "combat_sessions", cid, &[("combatants_json", s(&combat_text))])?;
            combat_touch(c, combat)?;
            *combat = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cid)?;
        }
    }
    let rev = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("scene_rev".into(), json!(rev));
    if let Some(combat) = cs.as_ref() {
        out.insert("combat_rev".into(), json!(combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(0)));
    }
    out.insert("scene_changed".into(), json!(true));
    sc.insert("scene_rev".into(), json!(rev));
    sc_interaction_audit(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions, StatusCode::OK, &Value::Object(out.clone()));
    json_response(&Value::Object(out))
}

fn sc_move_token(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = c.json()?;
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let revisions = match sc_interaction_revisions(c, &sc, &b)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::MoveToken, &b) {
        Some(target) => target,
        None => return Some(bad400("token_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let token = match b.get("token_id") {
        Some(Value::String(t)) if !t.is_empty() => t.clone(),
        _ => return Some(bad400("token_id required")),
    };
    let num = |k: &str| -> Option<f64> {
        match b.get(k) {
            Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
            _ => None,
        }
    };
    let x = match num("x") { Some(v) => v, None => return Some(bad400("x must be a finite JSON number")) };
    let y = match num("y") { Some(v) => v, None => return Some(bad400("y must be a finite JSON number")) };
    let cw = sc.get("canvas_width").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(2000) as f64;
    let ch = sc.get("canvas_height").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1500) as f64;
    if x == 0.0 || y == 0.0 {
        if x.is_sign_negative() || y.is_sign_negative() {
            return Some(bad400("Coordinates must not be negative"));
        }
    }
    let fx = x.max(0.0).min(cw);
    let fy = y.max(0.0).min(ch);
    if !sc_interaction_position_visible(c, &sc, &elements, fx, fy) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That position is not visible"));
    }
    let wid = sc.get("world_id")?.as_i64()?;
    let own: Vec<i64> = if c.p.is_gm { vec![] } else { sc_own_pcs(c, wid)?.iter().filter_map(|p| p.get("id").and_then(|i| i.as_i64())).collect() };
    let is_gm = c.p.is_gm;
    let strict_elements = elements.clone();
    let el = sc_find(&mut elements, &token, None)?;
    if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That token is not visible"));
    }
    if !is_gm {
        let mine = el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|p| own.contains(&p)) && !el.get("pc_id").is_some_and(|v| v.is_f64());
        if !mine || sc_closed(el) {
            return None;
        }
    }
    let pc_id = el.get("pc_id").and_then(Value::as_i64);
    let token_radius = el.get("r").and_then(Value::as_f64).unwrap_or(20.0);
    let (from_x, from_y) = (
        el.get("x").and_then(Value::as_f64).unwrap_or(fx),
        el.get("y").and_then(Value::as_f64).unwrap_or(fy),
    );
    el.insert("x".into(), Value::Number(serde_json::Number::from_f64(fx)?));
    el.insert("y".into(), Value::Number(serde_json::Number::from_f64(fy)?));
    if let Some(pc_id) = pc_id {
        if let Some((destination_slug, destination_x, destination_y)) =
            crate::map_floors::portal_destination(&elements, pc_id, from_x, from_y, fx, fy, token_radius)
        {
            let source_group = schematic_floor_group(&c.db, sc.get("id")?.as_i64()?);
            let destination = c.db.query_row(
                "SELECT * FROM schematics WHERE slug = ?1 AND world_id = ?2 AND is_html = 0",
                rusqlite::params![destination_slug, wid],
                |r| crate::layout::row_map(r),
            ).ok();
            if let (Some(source_group), Some(destination)) = (source_group, destination) {
                let destination_id = destination.get("id").and_then(Value::as_i64)?;
                let same_group = schematic_floor_group(&c.db, destination_id).as_deref() == Some(source_group.as_str());
                if same_group {
                    if let Some(mut destination_elements) = parse_elements_json(&destination) {
                        let moved_token = elements.iter()
                            .find(|e| e.get("id").and_then(Value::as_str) == Some(token.as_str()))
                            .cloned()?;
                        let mut moved_token = moved_token;
                        moved_token["x"] = json!(destination_x);
                        moved_token["y"] = json!(destination_y);
                        crate::map_floors::remove_pc_tokens(&mut destination_elements, pc_id, &token);
                        destination_elements.push(moved_token);
                        crate::map_floors::remove_pc_tokens(&mut elements, pc_id, &token);
                        let source_text = nd_render::py_dumps(&Value::Array(elements.clone()));
                        let destination_text = nd_render::py_dumps(&Value::Array(destination_elements));
                        let sid = sc.get("id")?.as_i64()?;
                        orm::update(&c.db, "schematics", sid, &[("elements_json", s(&source_text))])?;
                        orm::update(&c.db, "schematics", destination_id, &[("elements_json", s(&destination_text))])?;
                        if let Some(cs_id) = sc.get("combat_session_id").and_then(Value::as_i64).filter(|id| *id != 0) {
                            if let Some(cs) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) {
                                let Value::Array(source_elements) = serde_json::from_str::<Value>(&source_text).ok()? else { return None };
                                let (changed, combat_text) = scene_sync_tokens_to_combat(c, &sc, &source_elements, &cs)?;
                                if changed {
                                    orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&combat_text))])?;
                                    let fresh = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
                                    combat_touch(c, &fresh)?;
                                }
                            }
                        }
                        let source_rev = orm::bump_scene(&c.db, sid, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
                        orm::bump_scene(&c.db, destination_id, wid)?;
                        sc.insert("scene_rev".into(), json!(source_rev));
                        let result = json!({
                            "ok": true,
                            "transition": {
                                "slug": destination_slug,
                                "url": format!("/maps/schematic/{destination_slug}/view"),
                                "x": destination_x,
                                "y": destination_y
                            },
                            "scene_rev": source_rev
                        });
                        sc_interaction_audit(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions, StatusCode::OK, &result);
                        return json_response(&result);
                    }
                }
            }
        }
    }
    let elements_text = nd_render::py_dumps(&Value::Array(elements));
    let sid = sc.get("id")?.as_i64()?;
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&elements_text))])?;
    if let Some(cs_id) = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0) {
        if let Some(cs) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) {
            let Value::Array(elements) = serde_json::from_str::<Value>(&elements_text).ok()? else { return None };
            let (changed, combat_text) = scene_sync_tokens_to_combat(c, &sc, &elements, &cs)?;
            if changed {
                orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&combat_text))])?;
                let fresh = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
                combat_touch(c, &fresh)?;
            }
        }
    }
    let new_rev = orm::bump_scene(&c.db, sid, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({"ok": true, "scene_rev": new_rev});
    sc_interaction_audit(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

fn sc_pickup(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = c.json()?;
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let revisions = match sc_interaction_revisions(c, &sc, &b)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::PickupItem, &b) {
        Some(target) => target,
        None => return Some(bad400("token_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::PickupItem, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
        return Some(response);
    }
    let token = target.id.clone();
    let wid = sc.get("world_id")?.as_i64()?;
    let pc = sc_active_pc(c, wid, &elements)??;
    if let Some(requested) = b.get("pc_id").and_then(Value::as_i64) {
        if pc.get("id").and_then(|v| v.as_i64()) != Some(requested) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours"));
        }
    }
    let strict_elements = elements.clone();
    let el = match sc_find(&mut elements, &token, Some("item")) {
        Some(e) => e,
        None => return Some(crate::idpages::refusal(404)),
    };
    if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That item is not visible"));
    }
    if let (Some(x), Some(y)) = (el.get("x").and_then(Value::as_f64), el.get("y").and_then(Value::as_f64)) {
        if !sc_interaction_position_visible(c, &sc, &strict_elements, x, y) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That item is not visible"));
        }
    }
    if el.get("visible_to_players").map(|v| crate::edits::py_truthy_pub(Some(v))).unwrap_or(true) == false {
        return Some(crate::idpages::refusal(403));
    }
    if py_truthy(el.get("locked")) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "This item is locked"));
    }
    let qty = match el.get("qty") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 1,
        Some(Value::Number(n)) if n.as_i64() == Some(0) => 1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return Some(bad400("Item quantity must be a whole number")),
    };
    if qty < 1 || qty > 9999 {
        return Some(bad400("Item quantity is out of range"));
    }
    let name = match el.get("name") {
        None | Some(Value::Null) => "Item".to_string(),
        Some(Value::String(t)) if t.is_empty() => "Item".to_string(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    let eq = match sc_merge_item(&pc, &name, qty) {
        Some(t) => t,
        None => { eprintln!("PU: merge declined name={name}"); return None; }
    };
    elements.retain(|e| e.get("id").and_then(|i| i.as_str()) != Some(token.as_str()));
    orm::update(&c.db, "player_characters", pc.get("id")?.as_i64()?, &[("equipment_json", s(&eq))])?;
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements))))])?;
    let new_rev = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({"ok": true, "name": name, "qty": qty, "scene_rev": new_rev});
    sc_interaction_audit(c, &sc, crate::interactions::Action::PickupItem, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

/// `float(v or 0)` for a JSON number (text float() reads: Python's)
fn py_float_or0(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Some(0.0),
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(t)) if t.is_empty() => Some(0.0),
        _ => None,
    }
}

fn sc_buy(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = c.json()?;
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let revisions = match sc_interaction_revisions(c, &sc, &b)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::BuyItem, &b) {
        Some(target) => target,
        None => return Some(bad400("token_id and stock_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::BuyItem, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
        return Some(response);
    }
    let token = b.get("token_id").filter(|v| py_truthy(Some(v)))?.as_str()?.to_string();
    let stock_id = b.get("stock_id").filter(|v| py_truthy(Some(v)))?.as_str()?.to_string();
    let wid = sc.get("world_id")?.as_i64()?;
    let pc = sc_active_pc(c, wid, &elements)??;
    if let Some(requested) = b.get("pc_id").and_then(Value::as_i64) {
        if pc.get("id").and_then(|v| v.as_i64()) != Some(requested) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours"));
        }
    }
    let strict_elements = elements.clone();
    let el = match sc_find(&mut elements, &token, Some("merchant")) {
        Some(e) => e,
        None => return Some(crate::idpages::refusal(404)),
    };
    if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That merchant is not visible"));
    }
    if let (Some(x), Some(y)) = (el.get("x").and_then(Value::as_f64), el.get("y").and_then(Value::as_f64)) {
        if !sc_interaction_position_visible(c, &sc, &strict_elements, x, y) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That merchant is not visible"));
        }
    }
    if el.get("visible_to_players").map(|v| crate::edits::py_truthy_pub(Some(v))).unwrap_or(true) == false {
        return Some(crate::idpages::refusal(403));
    }
    if py_truthy(el.get("locked")) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "This merchant is locked"));
    }
    let inv = match el.get_mut("inventory") {
        Some(Value::Array(a)) => a,
        _ => return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "That item is out of stock")),
    };
    if !inv.iter().all(|r| r.is_object()) {
        return None;
    }
    let stock = match inv.iter_mut().find(|r| r.get("id").and_then(|i| i.as_str()) == Some(stock_id.as_str())) {
        Some(Value::Object(o)) => o,
        _ => return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "That item is out of stock")),
    };
    let qty = match stock.get("qty") {
        None => -1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        Some(Value::Bool(false)) | Some(Value::Null) => -1, // qty or -1: falsy is -1, "endless"
        _ => return Some(bad400("Stock quantity must be a whole number or -1")),
    };
    if qty != -1 && qty <= 0 {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "That item is out of stock"));
    }
    // float(stock.get("price") or 0): a numeric text float() reads ("3"), 0 for falsy; text float()
    // raises on is Python's 500 (decline)
    let price = match stock.get("price") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 0.0,
        Some(Value::String(t)) if t.is_empty() => 0.0,
        Some(v) => match py_float(Some(v)) {
            Err(_) => return None,
            Ok(None) => return None,
            Ok(Some(f)) if f.is_finite() => f,
            Ok(Some(_)) => return None,
        },
        Some(_) => return None,
    };
    if price < 0.0 {
        return Some(bad400("Price must not be negative"));
    }
    let abbr_raw = match stock.get("currency_abbr") {
        None | Some(Value::Null) => "CR".to_string(),
        Some(Value::String(t)) if t.is_empty() => "CR".to_string(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    let abbr = strip(&abbr_raw).to_lowercase();
    let raw_cur = pc.get("currency_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]").to_string();
    let Value::Array(mut currency) = canonical_json(&raw_cur)? else { return None };
    if !currency.iter().all(|e| e.is_object()) {
        return None;
    }
    let mut idx = None;
    for (i, e) in currency.iter().enumerate() {
        let a = match e.get("abbr") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(t)) => strip(t).to_lowercase(),
            _ => return None,
        };
        if a == abbr {
            idx = Some(i);
            break;
        }
    }
    let Some(entry) = currency.get_mut(idx?)?.as_object_mut() else {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("Your character doesn't have {abbr_raw}")));
    };
    let have = py_float_or0(entry.get("value"))?;
    if have < price {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Insufficient funds"));
    }
    let left = have - price;
    entry.insert("value".into(), Value::Number(serde_json::Number::from_f64(left)?));
    let entry_abbr = entry.get("abbr").cloned().unwrap_or(Value::Null);
    if qty != -1 {
        stock.insert("qty".into(), json!(qty - 1));
    }
    let item_name = stock.get("name").cloned().unwrap_or(Value::Null);
    let merge_name = match &item_name {
        Value::Null => "Item".to_string(),
        Value::String(t) if t.is_empty() => "Item".to_string(),
        Value::String(t) => t.clone(),
        _ => return None,
    };
    let mut pc2 = pc.clone();
    let cur_text = nd_render::py_dumps(&Value::Array(currency));
    pc2.insert("currency_json".into(), json!(cur_text));
    let eq = sc_merge_item(&pc2, &merge_name, 1)?;
    orm::update(&c.db, "player_characters", pc.get("id")?.as_i64()?, &[("currency_json", s(&cur_text)), ("equipment_json", s(&eq))])?;
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements))))])?;
    let new_rev = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({"ok": true, "item": {"name": item_name, "qty": 1}, "currency": {"abbr": entry_abbr, "value": left}, "scene_rev": new_rev});
    sc_interaction_audit(c, &sc, crate::interactions::Action::BuyItem, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

// ── the character hub's turn controls (app/routers/character_hub.py, app/combat_turns.py) ──

/// `combat_turns._init` / `_tie`: int(v or 0), 0 when int() refuses; None for text int() reads its own way
fn turn_num(v: Option<&Value>) -> Option<i64> {
    Some(match v {
        None | Some(Value::Null) => 0,
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i,
            None => {
                let f = n.as_f64()?;
                if !f.is_finite() || f.abs() > 1e15 {
                    return None;
                }
                f.trunc() as i64
            }
        },
        Some(Value::String(t)) => match py_int_text(t) {
            Ok(i) => i,
            Err(PyErr::Value) => 0,
            Err(_) => return None,
        },
        Some(_) => 0,
    })
}

/// `combat_ai_tactics`' roster for the model: (the user message, the ruleset's label, fluid initiative); None for an encounter whose
/// combatants this port would describe differently (odd types: Python's)
pub(crate) fn combat_ai_roster(cs: Map<String, Value>) -> Option<(Vec<String>, String, String, bool)> {
    let f = Fight::load(cs)?;
    let hp_label = f.rules["hp_label"].as_str()?.to_string();
    let label = f.rules["label"].as_str()?.to_string();
    let simple = |v: &Value| match v { Value::String(s) => Some(s.clone()), Value::Number(n) if n.is_i64() => Some(n.to_string()), Value::Null => Some("None".into()),
        Value::Bool(b) => Some(if *b { "True".into() } else { "False".into() }), _ => None };
    let get_or = |c: &Value, k: &str, d: &str| -> Option<String> { match c.get(k) { None => Some(d.to_string()), Some(v) => simple(v) } };
    let active = f.current()?.map(|i| f.combatants[i].get("id").cloned().unwrap_or(Value::Null));
    let acted = f.acted();
    let mut roster = vec![];
    for c in f.combatants.iter().take(20) {
        let side = if c.get("source").and_then(|v| v.as_str()) == Some("pc") { "PLAYER CHARACTER" } else { "NPC/monster" };
        let mut bits = vec![format!("{hp_label} {}/{}", get_or(c, "hp", "?")?, get_or(c, "max_hp", "?")?)];
        if py_truthy(c.get("temp_hp")) {
            bits.push(format!("temp {}", simple(&c["temp_hp"])?));
        }
        if py_truthy(c.get("max_shock")) {
            bits.push(format!("Shock {}/{}", get_or(c, "shock", "0")?, simple(&c["max_shock"])?));
        }
        match c.get("res") {
            v if !py_truthy(v) => {}
            Some(Value::Object(res)) => {
                for (rid, r) in res {
                    if let Value::Object(r) = r {
                        let rl = match r.get("label") { v if !py_truthy(v) => rid.clone(), Some(v) => simple(v)?, None => rid.clone() };
                        let num = |k: &str| match r.get(k) { None => Some("0".to_string()), Some(v) => simple(v) };
                        bits.push(format!("{rl} {}/{}", num("cur")?, num("max")?));
                    }
                }
            }
            _ => return None,
        }
        if py_truthy(c.get("armor")) {
            bits.push(format!("armor {}", simple(&c["armor"])?));
        }
        let mut conds: Vec<(String, i64)> = vec![];
        match c.get("conditions") {
            v if !py_truthy(v) => {}
            Some(Value::Array(a)) => {
                for x in a {
                    let Value::String(x) = x else { return None };
                    match conds.iter_mut().find(|(k, _)| k == x) { Some(e) => e.1 += 1, None => conds.push((x.clone(), 1)) }
                }
            }
            _ => return None,
        }
        if !conds.is_empty() {
            bits.push(format!("conditions: {}", conds.iter().map(|(k, v)| if *v > 1 { format!("{k} x{v}") } else { k.clone() }).collect::<Vec<_>>().join(", ")));
        }
        if f.out(c)? {
            bits.push("OUT (cannot act)".into());
        }
        let id = c.get("id").cloned().unwrap_or(Value::Null);
        if active.as_ref() == Some(&id) {
            bits.push("ACTING NOW".into());
        } else if f.fluid && id.as_str().is_some_and(|i| acted.iter().any(|a| a == i)) {
            bits.push("already acted this round".into());
        }
        if !f.fluid {
            bits.push(format!("initiative {}", get_or(c, "initiative", "0")?));
        }
        if py_truthy(c.get("notes")) {
            bits.push(format!("GM note: {}", simple(&c["notes"])?.chars().take(120).collect::<String>()));
        }
        roster.push(format!("- {} [{side}]: {}", get_or(c, "name", "?")?, bits.join("; ")));
    }
    let name = match f.cs.get("name") { Some(v) => simple(v)?, None => "None".into() };
    let round = match f.cs.get("round_num") { Some(v) => simple(v)?, None => "None".into() };
    let header = format!("Fight: {name}\nRound {round}\n");
    Some((roster, header, label, f.fluid))
}

/// An encounter as the turn helpers read it
pub(crate) struct Fight {
    cs: Map<String, Value>,
    combatants: Vec<Value>,
    rules: Value,
    turn: Map<String, Value>,
    fluid: bool,
}

impl Fight {
    fn load(cs: Map<String, Value>) -> Option<Fight> {
        let combatants: Vec<Value> = match serde_json::from_str::<Value>(cs.get("combatants_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
            Ok(Value::Array(a)) => a.into_iter().filter(|x| x.is_object()).collect(),
            Ok(_) => vec![],
            Err(_) => return None,
        };
        let raw = match serde_json::from_str::<Value>(cs.get("turn_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}")) {
            Ok(Value::Object(o)) => o,
            Ok(_) | Err(_) => Map::new(),
        };
        let s_or_null = |k: &str| raw.get(k).filter(|v| v.is_string()).cloned().unwrap_or(Value::Null);
        let acted: Vec<Value> = raw.get("acted").and_then(|a| a.as_array()).map(|a| a.iter().filter(|x| x.is_string()).cloned().collect()).unwrap_or_default();
        let mode = match raw.get("mode").and_then(|m| m.as_str()) { Some(m @ ("initiative" | "fluid")) => m, _ => "" };
        let mut turn = Map::new();
        turn.insert("active_id".into(), s_or_null("active_id"));
        turn.insert("acted".into(), Value::Array(acted));
        turn.insert("picker".into(), s_or_null("picker"));
        turn.insert("mode".into(), json!(mode));
        let all = nd_render::app::data().get("combat_rulesets")?;
        let rules = all.get(cs.get("ruleset").and_then(|v| v.as_str()).unwrap_or("")).unwrap_or(&all["generic"]).clone();
        let fluid = match mode { "fluid" => true, "initiative" => false, _ => rules["fluid"].as_bool()? };
        Some(Fight { cs, combatants, rules, turn, fluid })
    }

    fn order(&self) -> Option<Vec<usize>> {
        let mut keys = vec![];
        for (i, c) in self.combatants.iter().enumerate() {
            keys.push((-turn_num(c.get("initiative"))?, -turn_num(c.get("tiebreak"))?, i));
        }
        keys.sort();
        Some(keys.into_iter().map(|k| k.2).collect())
    }

    fn active_idx(&self) -> i64 {
        self.cs.get("active_idx").and_then(|v| v.as_i64()).unwrap_or(0)
    }

    fn round(&self) -> i64 {
        self.cs.get("round_num").and_then(|v| v.as_i64()).filter(|r| *r != 0).unwrap_or(1)
    }

    /// `current_index`
    fn current(&self) -> Option<Option<usize>> {
        if self.combatants.is_empty() {
            return Some(None);
        }
        if self.fluid {
            let aid = self.turn["active_id"].as_str();
            return Some(aid.and_then(|a| self.combatants.iter().position(|c| c.get("id").and_then(|i| i.as_str()) == Some(a))));
        }
        let n = self.combatants.len() as i64;
        Some(Some(self.order()?[self.active_idx().rem_euclid(n) as usize]))
    }

    fn find_pc(&self, pc_id: i64) -> Option<usize> {
        self.combatants.iter().position(|c| c.get("pc_id").and_then(|v| v.as_i64()) == Some(pc_id) && !c.get("pc_id").is_some_and(|v| v.is_f64()))
    }

    fn out(&self, c: &Value) -> Option<bool> {
        combat_is_out(c, &self.rules)
    }

    fn acted(&self) -> Vec<String> {
        self.turn["acted"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
    }

    /// `advance`: (new round, new active_idx); the turn state is updated in place
    fn advance(&mut self) -> Option<(i64, i64)> {
        let mut round = self.round();
        if self.fluid {
            let who = self.turn["active_id"].as_str().map(str::to_string);
            let mut acted = self.acted();
            if let Some(w) = &who {
                if !acted.contains(w) {
                    acted.push(w.clone());
                }
            }
            let mut all = true;
            for c in &self.combatants {
                if !self.out(c)? {
                    let id = c.get("id");
                    if !acted.iter().any(|a| id.and_then(|i| i.as_str()) == Some(a.as_str())) {
                        all = false;
                    }
                }
            }
            if all {
                acted.clear();
                round += 1;
            }
            let picker = match who { Some(w) => json!(w), None => self.turn["picker"].clone() };
            self.turn.insert("acted".into(), json!(acted));
            self.turn.insert("picker".into(), picker);
            self.turn.insert("active_id".into(), Value::Null);
            return Some((round, self.active_idx()));
        }
        if self.combatants.is_empty() {
            return Some((round + 1, self.active_idx()));
        }
        let order = self.order()?;
        let n = self.combatants.len() as i64;
        let mut nxt = self.active_idx() + 1;
        let mut found = false;
        for _ in 0..=n {
            if nxt >= n {
                nxt = 0;
                round += 1;
            }
            if !self.out(&self.combatants[order[nxt as usize]])? {
                found = true;
                break;
            }
            nxt += 1;
        }
        if !found {
            nxt = 0;
        }
        Some((round, nxt))
    }

    fn turn_json(&self) -> String {
        nd_render::py_dumps(&json!({"active_id": self.turn["active_id"], "acted": self.turn["acted"], "picker": self.turn["picker"], "mode": self.turn["mode"]}))
    }
}

/// `str(c.get("name") or "")[:60]`
fn short_name(c: &Value) -> Option<String> {
    Some(take_chars(&cs_text(c.get("name"), "").ok()?, 60))
}

/// `_combat_now(db, pc)` for the encounter `f` holding the character at `mine`
pub(crate) fn hub_combat_now(f: &Fight, pc_id: i64, mine: usize) -> Option<Value> {
    let me = &f.combatants[mine];
    let my_init = turn_num(me.get("initiative"))?;
    let mut out = Map::new();
    out.insert("round".into(), json!(f.round()));
    out.insert("fluid".into(), json!(f.fluid));
    out.insert("next_is_me".into(), json!(false));
    out.insert("my_initiative".into(), json!(my_init));
    out.insert("can_roll_initiative".into(), json!(!f.fluid && my_init == 0));
    out.insert("name".into(), Value::Null);
    out.insert("choose".into(), json!([]));
    let is_me = |c: &Value| c.get("pc_id").and_then(|v| v.as_i64()) == Some(pc_id);
    let is_pc = |c: &Value| c.get("source").and_then(|v| v.as_str()) == Some("pc");
    if f.fluid {
        let cur = f.current()?.map(|i| &f.combatants[i]);
        let picker = f.turn["picker"].as_str();
        if let Some(cur) = cur {
            let turn = if is_me(cur) { "me" } else if is_pc(cur) { "pc" } else { "enemy" };
            out.insert("turn".into(), json!(turn));
            out.insert("name".into(), if turn == "pc" { json!(short_name(cur)?) } else { Value::Null });
        } else if picker.is_some() && picker == me.get("id").and_then(|i| i.as_str()) {
            out.insert("turn".into(), json!("choose"));
            let acted = f.acted();
            let mut choose = vec![];
            for c in &f.combatants {
                let id = c.get("id").and_then(|i| i.as_str());
                if is_pc(c) && c.get("visible") != Some(&Value::Bool(false)) && !id.is_some_and(|i| acted.iter().any(|a| a == i))
                    && c.get("id") != me.get("id") && !f.out(c)? {
                    if c.get("visible").is_some_and(|v| !py_truthy(Some(v))) {
                        continue;
                    }
                    choose.push(json!({"id": c.get("id"), "name": short_name(c)?}));
                }
            }
            out.insert("choose".into(), json!(choose));
        } else {
            let pk = f.combatants.iter().find(|c| picker.is_some() && c.get("id").and_then(|i| i.as_str()) == picker);
            out.insert("turn".into(), json!("choosing"));
            out.insert("name".into(), match pk { Some(p) if is_pc(p) => json!(short_name(p)?), _ => Value::Null });
        }
        return Some(Value::Object(out));
    }
    let order = f.order()?;
    let n = f.combatants.len() as i64;
    let pos = f.active_idx().rem_euclid(n);
    let cur = &f.combatants[order[pos as usize]];
    let nxt = &f.combatants[order[((pos + 1) % n) as usize]];
    let (turn, name) = if is_me(cur) { ("me", Value::Null) } else if is_pc(cur) { ("pc", json!(short_name(cur)?)) } else { ("enemy", Value::Null) };
    out.insert("turn".into(), json!(turn));
    out.insert("name".into(), name);
    out.insert("next_is_me".into(), json!(is_me(nxt) && turn != "me"));
    Some(Value::Object(out))
}

/// `_owned_pc`: the caller's own character, in a world they may still use
fn hub_owned_pc(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id)?;
    if pc.get("owner_user_id").and_then(|v| v.as_i64()) != Some(c.p.user_id) {
        return None;
    }
    let wid = pc.get("world_id")?.as_i64()?;
    if !c.p.is_gm {
        let member: Option<i64> = c.db.query_row("SELECT id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1", [wid, c.p.user_id], |r| r.get(0)).ok();
        member?;
    }
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", wid)?;
    Some(pc)
}

/// `_pc_encounter`: the freshest encounter of the last 12 hours with this character in it, and its place there
fn hub_encounter(c: &Ctx, pc: &Map<String, Value>) -> Option<Option<(Fight, usize)>> {
    hub_encounter_db(&c.db, pc)
}

/// `_pc_encounter`: the live encounter (touched in the last 12 hours, newest first) this character is in, and its place there
pub(crate) fn hub_encounter_db(db: &Connection, pc: &Map<String, Value>) -> Option<Option<(Fight, usize)>> {
    let since = orm::stamp_after(-12 * 3600);
    let mut st = db.prepare_cached("SELECT * FROM combat_sessions WHERE world_id = ?1 AND updated_at >= ?2 ORDER BY updated_at DESC LIMIT 8").ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map(rusqlite::params![pc.get("world_id")?.as_i64()?, since], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    let pid = pc.get("id")?.as_i64()?;
    for cs in rows {
        let f = Fight::load(cs)?;
        if let Some(i) = f.find_pc(pid) {
            return Some(Some((f, i)));
        }
    }
    Some(None)
}

/// Writes the fight's turn state, round and active index, and bumps its revision (`combat_turns.touch`)
fn hub_save_fight(c: &Ctx, f: &Fight, round: i64, active_idx: i64) -> Option<()> {
    let id = f.cs.get("id")?.as_i64()?;
    let mut set: Vec<(&str, Sql)> = vec![("round_num", Sql::Integer(round)), ("active_idx", Sql::Integer(active_idx))];
    if f.fluid {
        set.insert(0, ("turn_json", s(&f.turn_json()))); // an initiative-order fight's turn state is never written
    }
    orm::update(&c.db, "combat_sessions", id, &set)?;
    combat_touch(c, &f.cs)?;
    orm::touch(&c.db, f.cs.get("world_id")?.as_i64()?)?;
    Some(())
}

fn hub_after(c: &Ctx, pc: &Map<String, Value>, cs_id: i64) -> Option<Response<Body>> {
    let pid = pc.get("id")?.as_i64()?;
    let cs = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
    let round = cs.get("round_num").cloned().unwrap_or(Value::Null);
    let now = match hub_encounter(c, pc)? {
        Some((f, i)) => hub_combat_now(&f, pid, i)?,
        None => Value::Null,
    };
    json_response(&json!({"ok": true, "round": round, "combat": now}))
}

/// `hub_roll_initiative`: Speed (Dexterity + Intuition) + d10 into the live encounter and the shared dice log, once
fn hub_roll_initiative(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    if !pc_maxima(&c.db, &pc)?.4 {
        return None;
    }
    let (mut f, mine) = hub_encounter(c, &pc)??;
    if f.fluid || turn_num(f.combatants[mine].get("initiative"))? != 0 {
        return None;
    }
    let name = pc.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if !name.chars().all(|ch| (' '..='~').contains(&ch)) {
        return None; // _clean_label's printability: Python's
    }
    let stats = stat_values(&pc)?;
    let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
    let speed = get("dex") + get("itu");
    if speed < 0 {
        return None;
    }
    let notation = if speed != 0 { format!("1d10+{speed}") } else { "1d10".to_string() };
    let rolled = crate::writes::roll(&notation, &mut rand::thread_rng())?;
    let label: String = format!("Initiative \u{2014} {name}").trim().chars().take(80).collect();
    let user_name: Option<String> = c.db.query_row("SELECT display_name FROM users WHERE id = ?1", [c.p.user_id], |r| r.get(0)).ok()?;
    let user_name = user_name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into());
    let wid = pc.get("world_id")?.as_i64()?;
    let (stored, iso) = crate::writes::timestamps(std::time::SystemTime::now());
    c.db.execute("INSERT INTO main.dice_rolls (world_id, user_id, user_name, notation, label, breakdown, total, created_at, group_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        rusqlite::params![wid, c.p.user_id, user_name, notation, label, rolled.breakdown_json, rolled.total, stored, crate::grp::new_row_group(&c.db, Some(wid))]).ok()?;
    let roll_id = c.db.last_insert_rowid();
    orm::signal(&c.db, wid, "dice")?;
    // combat_turns.set_initiative: the same combatant stays active after the re-sort
    let holder = f.current()?;
    f.combatants[mine].as_object_mut()?.insert("initiative".into(), json!(rolled.total.max(1)));
    let mut set: Vec<(&str, Sql)> = vec![("combatants_json", s(&nd_render::py_dumps(&Value::Array(f.combatants.clone()))))];
    if let Some(h) = holder {
        let at = f.order()?.iter().position(|i| *i == h)? as i64;
        set.push(("active_idx", Sql::Integer(at)));
    }
    orm::update(&c.db, "combat_sessions", f.cs.get("id")?.as_i64()?, &set)?;
    combat_touch(c, &f.cs)?;
    orm::touch(&c.db, wid)?;
    let breakdown: Value = serde_json::from_str(&rolled.breakdown_json).ok()?;
    json_response(&json!({"initiative": rolled.total, "roll": {"id": roll_id, "user_name": user_name, "notation": notation, "label": label,
        "breakdown": breakdown, "total": rolled.total, "created_at": format!("{iso}Z")}}))
}

fn hub_end_turn(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let (mut f, _) = hub_encounter(c, &pc)??;
    let pid = pc.get("id")?.as_i64()?;
    if f.current()? != f.find_pc(pid) {
        return None;
    }
    let (round, idx) = f.advance()?;
    hub_save_fight(c, &f, round, idx)?;
    hub_after(c, &pc, f.cs.get("id")?.as_i64()?)
}

fn hub_pass_turn(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let (mut f, mine) = hub_encounter(c, &pc)??;
    if !f.fluid || !f.turn["active_id"].is_null() || f.turn["picker"].is_null() || f.turn.get("picker") != f.combatants[mine].get("id") {
        return None;
    }
    let body = match serde_json::from_slice::<Value>(c.body) {
        Ok(Value::Object(o)) => o,
        _ if plain_numbers(c.body) => Map::new(),
        _ => return None,
    };
    let choice = cs_text(body.get("next"), "").ok()?;
    if choice == "gm" {
        f.turn.insert("picker".into(), Value::Null);
    } else {
        let target = f.combatants.iter().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(choice.as_str()))?;
        if target.get("source").and_then(|v| v.as_str()) != Some("pc") || f.acted().contains(&choice) || f.out(target)? {
            return None;
        }
        f.turn.insert("active_id".into(), json!(choice));
        f.turn.insert("picker".into(), Value::Null);
    }
    let (round, idx) = (f.round(), f.active_idx());
    hub_save_fight(c, &f, round, idx)?;
    hub_after(c, &pc, f.cs.get("id")?.as_i64()?)
}

// ── the GM cockpit's saved workspace (app/routers/cockpit.py) ──

/// `str(v or "")`; None for a value str() spells its own way (a float, a list ...)
fn py_str_or_empty(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(t)) => Some(t.clone()),
        v if !py_truthy(v) => Some(String::new()),
        Some(Value::Bool(true)) => Some("True".into()),
        Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
        _ => None,
    }
}

/// Python's `int(v)` for a JSON value: Some(Ok(n)), Some(Err(())) for its TypeError / ValueError, None where it might read the value
/// its own way (Unicode digits, underscores) or the value is past what this counts
fn json_py_int(v: Option<&Value>) -> Option<Result<i128, ()>> {
    Some(match v {
        None | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => Err(()),
        Some(Value::Bool(b)) => Ok(*b as i128),
        Some(Value::Number(n)) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => Ok(i as i128),
            (None, Some(u)) => Ok(u as i128),
            _ => {
                let f = n.as_f64()?;
                if !f.is_finite() || f.abs() > 1e30 {
                    return None;
                }
                Ok(f.trunc() as i128)
            }
        },
        Some(Value::String(t)) => {
            if !t.is_ascii() || t.contains('_') {
                return None;
            }
            let w = t.trim_matches(re_space);
            let digits = w.strip_prefix(['+', '-']).unwrap_or(w);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                Err(())
            } else if digits.len() > 30 {
                return None;
            } else {
                Ok(w.parse::<i128>().ok()?)
            }
        }
    })
}

/// `_clamp_int(v, lo, hi, default)`
fn clamp_int(v: Option<&Value>, lo: i64, hi: i64, default: i64) -> Option<i64> {
    Some(match json_py_int(v)? {
        Err(()) => default,
        Ok(n) => n.min(hi as i128).max(lo as i128) as i64,
    })
}

/// `_sanitize_vp`
fn cockpit_vp(raw: Option<&Value>) -> Option<Option<Value>> {
    let Some(Value::Object(r)) = raw else { return Some(None) };
    let (Ok(w), Ok(h)) = (json_py_int(r.get("w"))?, json_py_int(r.get("h"))?) else { return Some(None) };
    Some(((200..=20000).contains(&w) && (150..=20000).contains(&h)).then(|| json!({"w": w as i64, "h": h as i64})))
}

/// The `\s` of a str pattern, for ASCII
fn re_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1f')
}

fn cockpit_panels(raw: Option<&Value>) -> Option<Vec<Value>> {
    const TYPES: [&str; 21] = ["map", "wmap", "dice", "party", "quests", "entity", "ecard", "notes", "ai", "ai_chat", "combat", "tables", "calendar",
        "gallery", "audio", "video", "imagestudio", "find", "timer", "page", "campaign"];
    let list = raw?.as_array()?;
    if list.len() > 24 {
        return None;
    }
    let mut out = vec![];
    for p in list {
        let Some(p) = p.as_object() else { continue };
        let ptype = match p.get("type") {
            Some(Value::String(t)) if TYPES.contains(&t.as_str()) => t.as_str(),
            Some(Value::Array(_) | Value::Object(_)) => return None,
            _ => continue,
        };
        let ref_ = py_str_or_empty(p.get("ref"))?;
        if ptype == "page" {
            let ok = ref_.starts_with('/') && !ref_.starts_with("//") && ref_.len() <= 120 && !ref_.chars().any(|ch| re_space(ch) || ch == '\\');
            if !ok {
                continue;
            }
        }
        let accent = py_str_or_empty(p.get("accent"))?;
        let accent_ok = accent.is_empty() || (accent.len() == 7 && accent.starts_with('#') && accent[1..].bytes().all(|b| b.is_ascii_hexdigit()));
        let mut data = Map::new();
        if let Some(Value::Object(d)) = p.get("data") {
            data.insert("text".into(), json!(take_chars(&py_str_or_empty(d.get("text"))?, 8000)));
            if ptype == "timer" {
                if let Some(Value::Object(t)) = d.get("timer") {
                    let minutes = clamp_int(t.get("minutes"), 1, 600, 5)?;
                    data.insert("timer".into(), json!({
                        "mode": if t.get("mode").and_then(|v| v.as_str()) == Some("up") { "up" } else { "down" },
                        "minutes": minutes, "running": py_truthy(t.get("running")), "done": py_truthy(t.get("done")),
                        "endAt": clamp_int(t.get("endAt"), 0, 4_102_444_800_000, 0)?, "startAt": clamp_int(t.get("startAt"), 0, 4_102_444_800_000, 0)?,
                        "remainMs": clamp_int(t.get("remainMs"), 0, 36_000_000, minutes * 60_000)?, "elapsedMs": clamp_int(t.get("elapsedMs"), 0, 360_000_000, 0)?}));
                }
            }
            let zoom = clamp_int(d.get("zoom"), 50, 200, 100)?;
            if zoom != 100 {
                data.insert("zoom".into(), json!(zoom));
            }
        }
        let mut e = Map::new();
        e.insert("id".into(), json!(take_chars(&py_str_or_empty(p.get("id"))?, 40)));
        e.insert("type".into(), json!(ptype));
        e.insert("ref".into(), json!(take_chars(&ref_, 120)));
        e.insert("title".into(), json!(take_chars(&py_str_or_empty(p.get("title"))?, 120)));
        e.insert("x".into(), json!(clamp_int(p.get("x"), 0, 8000, 0)?));
        e.insert("y".into(), json!(clamp_int(p.get("y"), 0, 8000, 0)?));
        e.insert("w".into(), json!(clamp_int(p.get("w"), 160, 8000, 420)?));
        e.insert("h".into(), json!(clamp_int(p.get("h"), 120, 8000, 300)?));
        e.insert("z".into(), json!(clamp_int(p.get("z"), 0, 100000, 0)?));
        e.insert("collapsed".into(), json!(py_truthy(p.get("collapsed"))));
        e.insert("accent".into(), json!(if accent_ok { accent } else { String::new() }));
        e.insert("data".into(), Value::Object(data));
        if p.get("parked") == Some(&Value::Bool(true)) {
            e.insert("parked".into(), json!(true));
        }
        if let Some(Value::Object(l)) = p.get("lap") {
            e.insert("lap".into(), json!({"x": clamp_int(l.get("x"), 0, 8000, 0)?, "y": clamp_int(l.get("y"), 0, 8000, 0)?,
                "w": clamp_int(l.get("w"), 160, 8000, 420)?, "h": clamp_int(l.get("h"), 120, 8000, 300)?, "z": clamp_int(l.get("z"), 0, 100000, 0)?,
                "collapsed": py_truthy(l.get("collapsed")), "parked": py_truthy(l.get("parked"))}));
        }
        out.push(Value::Object(e));
    }
    Some(out)
}

fn cockpit_layout(raw: Option<&Value>) -> Option<Value> {
    let empty = Map::new();
    let r = match raw {
        Some(Value::Object(o)) => o,
        _ => &empty,
    };
    let mut out = Map::new();
    out.insert("panels".into(), Value::Array(cockpit_panels(r.get("panels"))?));
    for key in ["vp", "lvp"] {
        if let Some(v) = cockpit_vp(r.get(key))? {
            out.insert(key.into(), v);
        }
    }
    Some(Value::Object(out))
}

/// `cockpit_save_workspace` (GM only): the current arrangement and the named presets, sanitized; the refusals stay Python's
fn cockpit_save_workspace(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let wid = c.world_id()?;
    let body = c.json()?;
    let mut presets = Map::new();
    match body.get("presets") {
        None | Some(Value::Null) => {}
        Some(Value::Object(o)) => {
            for (name, layout) in o.iter().take(12) {
                let name = take_chars(&strip(name), 40);
                if name.is_empty() {
                    continue;
                }
                presets.insert(name, cockpit_layout(Some(layout))?);
            }
        }
        _ => return None,
    }
    let ws = json!({"current": cockpit_layout(body.get("current"))?, "presets": presets});
    let dumped = nd_render::py_dumps(&ws);
    if dumped.len() > 128 * 1024 {
        return None;
    }
    orm::update(&c.db, "worlds", wid, &[("cockpit_ws_json", s(&dumped))])?;
    json_response(&json!({"ok": true}))
}

// ── the character hub: handouts seen, companions (app/routers/character_hub.py) ──

/// `_json_body_raw`: the body as an object (anything else: Python's 400)
fn hub_body(c: &Ctx) -> Option<Map<String, Value>> {
    c.json()
}

fn hub_handouts_seen(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let newest: Option<i64> = c.db.query_row("SELECT id FROM world_handouts WHERE world_id = ?1 ORDER BY id DESC LIMIT 1", [pc.get("world_id")?.as_i64()?], |r| r.get(0)).ok();
    set_pc_pref(c, &pc, "handouts_seen", newest.map(|n| json!(n)))?;
    json_response(&json!({"ok": true}))
}

/// `_place_rows(world)`: the ids of the pages this world offers players (the navigation bar's visibility, as the PLAYER role)
fn hub_place_ids(w: &Map<String, Value>) -> Option<Vec<String>> {
    Some(hub_places(w)?.into_iter().filter_map(|(_, r)| r.get("id")?.as_str().map(str::to_string)).collect())
}

/// `_place_rows(world)`: [(group, {id, label, icon, href})] for every page the world offers players
pub(crate) fn hub_places(w: &Map<String, Value>) -> Option<Vec<(&'static str, Value)>> {
    const SKIP: [&str; 7] = ["characters", "cockpit", "schedule", "androidapp", "character_sheets", "editor", "studio_console"];
    let wtext = |k: &str| w.get(k).and_then(|v| v.as_str());
    let mut out = vec![];
    for item in nd_render::app::build_catalog(Some(w))? {
        let id = item.get("id")?.as_str()?;
        let cond = item.get("condition").and_then(|v| v.as_str());
        if SKIP.contains(&id) || matches!(cond, Some("dreamlands_enabled") | Some("king_in_yellow_enabled")) {
            continue;
        }
        match item.get("player_section").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            Some(section) => {
                if nd_perm::sections::section_level(false, Some("player"), wtext("section_access_json"), wtext("custom_kinds_json"), section)? == "none" {
                    continue;
                }
            }
            None if nd_render::app::truthy(item.get("gm_only")) => continue,
            None => {}
        }
        if let Some(cond) = cond {
            if !nd_render::app::truthy(w.get(cond)) {
                continue;
            }
        }
        let href = item.get("href")?.as_str()?;
        let slug = w.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        let href = format!("{href}{}w={slug}", if href.contains('?') { "&" } else { "?" });
        out.push((if id.starts_with("kind_") { "kinds" } else { "tools" },
            json!({"id": id, "label": item.get("label"), "icon": item.get("icon"), "href": href})));
    }
    Some(out)
}

/// `hub_pin_toggle`: pin or unpin one page ({id}); the refusals (a page not open to players, too many pins) stay Python's
fn hub_pin_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let page = match body.get("id") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => t.clone(),
        Some(_) => return None,
    };
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", pc.get("world_id")?.as_i64()?)?;
    let valid = hub_place_ids(&w)?;
    let stored = match pc_prefs(&c.db, ids[0])?.get("pins") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return None,
    };
    let mut pins: Vec<String> = stored.iter().filter_map(|v| v.as_str()).filter(|v| valid.iter().any(|x| x == v)).map(str::to_string).collect();
    if let Some(i) = pins.iter().position(|p| *p == page) {
        pins.remove(i);
    } else {
        if !valid.contains(&page) || pins.len() >= 8 {
            return None;
        }
        pins.push(page);
    }
    set_pc_pref(c, &pc, "pins", (!pins.is_empty()).then(|| json!(pins)))?;
    json_response(&json!({"pins": pins}))
}

/// `hub_rest` (`apply_pc_rest`): a Rest on the character's own system's rules - N&D: +half PP and MP, all Shock; a custom system its
/// Rest rules on its custom fields - with the once-per-Rest feats back, and the snapshot for Undo
fn hub_rest(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let kind = match body.get("kind") {
        None => "long".to_string(),
        Some(Value::String(k)) if k == "short" || k == "long" => k.clone(),
        _ => return None,
    };
    let (.., native) = pc_maxima(&c.db, &pc)?;
    let tpl = crate::sheets::pc_template(&c.db, &pc)?;
    // _rest_kinds: N&D has one Rest ("long"); a custom system the kinds it defines
    let kinds: Vec<&str> = if native { vec!["long"] } else {
        ["short", "long"].into_iter().filter(|k| tpl.as_ref().is_some_and(|t| t.spec.get("rest").and_then(|r| r.as_object()).is_some_and(|_| !t.rest_ops(k).is_empty()))).collect()
    };
    if !kinds.contains(&kind.as_str()) {
        return None;
    }
    let (result, entry) = pc_rest(c, &pc, &kind)??;
    char_log(c, &pc, "rest", if kind == "short" { "Took a short rest" } else { "Took a rest" }, &json!({}))?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"kind": kind, "result": result, "snapshot": entry}))
}

/// `apply_pc_rest(db, pc, kind)`: a Rest on one character by its own system's rules - Some(None) when its system has no Rest rules,
/// Some(Some((result, snapshot entry))) once written (not committed)
fn pc_rest(c: &Ctx, pc: &Map<String, Value>, kind: &str) -> Option<Option<(Map<String, Value>, Map<String, Value>)>> {
    let pid = pc.get("id")?.as_i64()?;
    let (_, shock, pp, mp, native) = pc_maxima(&c.db, pc)?;
    let tpl = crate::sheets::pc_template(&c.db, pc)?;
    let ops = tpl.as_ref().map(|t| t.rest_ops(kind)).unwrap_or_default();
    if !native && ops.is_empty() {
        return Some(None);
    }
    // _refresh_feats_after_rest
    if let Some(used) = pc_prefs(&c.db, pid)?.get("feat_used").filter(|v| py_truthy(Some(v))) {
        let used = used.as_object()?;
        if used.values().any(|v| v == "rest") {
            let keep: Map<String, Value> = used.iter().filter(|(_, v)| *v != "rest").map(|(k, v)| (k.clone(), v.clone())).collect();
            set_pc_pref(c, pc, "feat_used", (!keep.is_empty()).then(|| Value::Object(keep)))?;
        }
    }
    let (id, name) = (pc.get("id").cloned(), pc.get("name").cloned());
    let mut entry = Map::new();
    entry.insert("id".into(), json!(id));
    entry.insert("name".into(), json!(name));
    let mut result = entry.clone();
    let mut set: Vec<(&str, Sql)> = vec![];
    if native {
        let (cur_pp, cur_mp, cur_shock) = (col_int(&pc, "pp_current"), col_int(&pc, "mp_current"), col_int(&pc, "shock_current"));
        let (new_pp, new_mp) = (pp.min(cur_pp + pp.div_euclid(2)), mp.min(cur_mp + mp.div_euclid(2)));
        entry.insert("pp_current".into(), json!(cur_pp));
        entry.insert("mp_current".into(), json!(cur_mp));
        entry.insert("shock_current".into(), json!(cur_shock));
        set.extend([("pp_current", Sql::Integer(new_pp)), ("mp_current", Sql::Integer(new_mp)), ("shock_current", Sql::Integer(shock))]);
        for (k, v) in [("pp_current", new_pp), ("pp_max", pp), ("mp_current", new_mp), ("mp_max", mp), ("shock_current", shock)] {
            result.insert(k.into(), json!(v));
        }
    }
    if !ops.is_empty() {
        let t = tpl.as_ref()?;
        let raw = pc.get("custom_fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}").to_string();
        entry.insert("custom_fields_json".into(), json!(raw));
        let cf = t.apply_rest(&crate::sheets::custom_fields(pc)?, kind)?;
        set.push(("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf.clone())))));
        result.insert("tracks".into(), Value::Array(t.tracks(&cf, true)?));
    }
    orm::update(&c.db, "player_characters", pid, &set)?;
    Some(Some((result, entry)))
}

/// `party_rest` (`apply_party_rest`): a Rest for every member of a party of the active world, each by its own system (full edit tier)
fn party_rest(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (party, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    // parse_json failing reads as {}: a long Rest
    let body = if c.body.is_empty() { Map::new() } else {
        match serde_json::from_slice::<Value>(c.body) {
            Ok(Value::Object(o)) if plain_numbers(c.body) => o,
            Ok(Value::Object(_)) => return None,
            Ok(_) => Map::new(),
            Err(_) => {
                let t = String::from_utf8_lossy(c.body);
                if t.contains("NaN") || t.contains("Infinity") { return None; }
                Map::new()
            }
        }
    };
    let kind = match body.get("kind") {
        None => "long".to_string(),
        Some(Value::String(k)) if k == "short" || k == "long" => k.clone(),
        _ => return None, // the 400: Python's
    };
    let ids_list = int_list(party.get("member_pc_ids_json"))?;
    let (mut applied, mut snapshot) = (vec![], vec![]);
    if !ids_list.is_empty() {
        let list = ids_list.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let mut st = c.db.prepare_cached(&format!("SELECT * FROM player_characters WHERE id IN ({list}) ORDER BY id")).ok()?;
        let pcs: Vec<Map<String, Value>> = st.query_map([], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        drop(st);
        for pc in pcs {
            if let Some((r, e)) = pc_rest(c, &pc, &kind)? {
                applied.push(Value::Object(r));
                snapshot.push(Value::Object(e));
            }
        }
    }
    orm::touch(&c.db, party.get("world_id")?.as_i64()?)?;
    json_response(&json!({"applied": applied, "snapshot": snapshot, "kind": kind}))
}

/// `party_rest_undo` (app/routers/parties.py): put back what `party_rest` changed - only member PCs, only the fields a Rest of their
/// system can change (the same snapshot restore `hub_rest_undo` does), malformed entries skipped, never applied
fn party_rest_undo(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (party, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    // parse_json's two refusals: a body json.loads fails on is Python's "Invalid JSON body"; a body it reads (a list) has no
    // "snapshot" list -> "snapshot must be a list". A body the two readers disagree on is Python's.
    let body = match json_body_refusal_as(c.body, "Invalid JSON body", "snapshot must be a list")? {
        Some(r) => return Some(r),
        None => serde_json::from_slice::<Value>(c.body).unwrap_or(Value::Null),
    };
    let Some(snapshot) = body.get("snapshot").filter(|v| v.is_array()).and_then(|v| v.as_array()) else {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "snapshot must be a list"));
    };
    let members: Value = match party.get("member_pc_ids_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()) {
        Some(t) => match serde_json::from_str(t) {
            Ok(v) => v,
            Err(_) => return None, // a stored list json.loads fails on: Python 500s
        },
        None => json!([]),
    };
    let member_ids = match members {
        Value::Array(a) => {
            // a float member id (5.0) matches pc 5 in Python's set; the port does not, so that stored list is Python's
            if a.iter().any(|m| m.is_number() && m.as_i64().is_none()) {
                return None;
            }
            a
        }
        _ => return None, // a stored list json.loads reads as a non-list: Python's set() of it is not ported
    };
    let mut restored: i64 = 0;
    for entry in snapshot {
        let Some(e) = entry.as_object() else { continue };
        let Some(pid) = e.get("id").and_then(|v| v.as_i64()) else {
            if e.get("id").map_or(false, |v| v.is_boolean()) {
                return None; // isinstance(bool, int) is Python's; decline rather than match a bool to 1
            }
            continue;
        };
        if !member_ids.iter().any(|m| m.as_i64() == Some(pid)) {
            continue;
        }
        let Ok(pc) = c.db.query_row("SELECT * FROM player_characters WHERE id = ?1", [pid], |r| crate::layout::row_map(r)) else {
            continue;
        };
        restore_snapshot(c, &pc, e)?;
        restored += 1;
    }
    orm::touch(&c.db, party.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true, "restored": restored}))
}

/// `restore_pc_snapshot` on one character row: the PP / MP / Shock columns the entry carries, and - when its system has Rest rules -
/// the custom fields they touch, back to the entry's values (a key the Rest saved is unsaved again). Returns None when something the
/// two JSON readers or the sheet port see differently is inside; Python answers that entry's request instead.
fn restore_snapshot(c: &Ctx, pc: &Map<String, Value>, e: &Map<String, Value>) -> Option<()> {
    let mut set = vec![];
    for col in ["pp_current", "mp_current", "shock_current"] {
        let v = match e.get(col) {
            None => continue,
            Some(Value::Null) | Some(Value::Bool(false)) => 0,
            Some(Value::Bool(true)) => 1,
            Some(Value::Number(n)) => match n.as_i64() {
                Some(i) => i,
                None => {
                    let f = n.as_f64()?.trunc();
                    if !f.is_finite() || f.abs() > 9e15 {
                        return None;
                    }
                    f as i64
                }
            },
            Some(_) => return None, // int("12") and friends: Python's setattr accepts more; forwarded
        };
        set.push((col, Sql::Integer(v.max(0))));
    }
    let tpl: Option<crate::sheets::Tpl> = crate::sheets::pc_template(&c.db, pc)?;
    if let (Some(Value::String(raw)), Some(t)) = (e.get("custom_fields_json"), &tpl) {
        if raw.chars().count() <= 200_000 {
            if let Ok(Value::Object(before)) = serde_json::from_str::<Value>(raw) {
                let mut cf = crate::sheets::custom_fields(pc)?;
                for key in t.rest_touched_keys() {
                    match before.get(&key) {
                        None => {
                            cf.shift_remove(&key);
                        }
                        Some(v @ Value::Number(_)) => {
                            cf.insert(key, v.clone());
                        }
                        Some(v @ Value::String(t)) if t.chars().count() <= 100 => {
                            cf.insert(key, v.clone());
                        }
                        Some(Value::Bool(_)) => return None, // isinstance(bool, int): Python's
                        Some(_) => {}
                    }
                }
                set.push(("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf)))));
            } else if raw.contains("NaN") || raw.contains("Infinity") {
                return None;
            }
        }
    }
    if !set.is_empty() {
        let pid = pc.get("id")?.as_i64()?;
        orm::update(&c.db, "player_characters", pid, &set)?;
    }
    Some(())
}

/// `hub_rest_undo` (`restore_pc_snapshot`): PP, MP and Shock put back, and - on a custom system - only the custom fields its Rest can
/// change
fn hub_rest_undo(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let snap = body.get("snapshot")?.as_object()?;
    if snap.get("id")?.as_i64()? != ids[0] || matches!(snap.get("id"), Some(Value::Bool(_))) || !snap.get("id")?.is_i64() {
        return None;
    }
    let mut set = vec![];
    for col in ["pp_current", "mp_current", "shock_current"] {
        let v = match snap.get(col) {
            None => continue,
            Some(Value::Null) | Some(Value::Bool(false)) => 0,
            Some(Value::Bool(true)) => 1,
            Some(Value::Number(n)) => match n.as_i64() {
                Some(i) => i,
                None => {
                    let f = n.as_f64()?.trunc();
                    if !f.is_finite() || f.abs() > 9e15 {
                        return None;
                    }
                    f as i64
                }
            },
            Some(_) => return None,
        };
        set.push((col, Sql::Integer(v.max(0))));
    }
    let tpl = crate::sheets::pc_template(&c.db, &pc)?;
    if let (Some(Value::String(raw)), Some(t)) = (snap.get("custom_fields_json"), &tpl) {
        if raw.chars().count() <= 200_000 {
            if let Ok(Value::Object(before)) = serde_json::from_str::<Value>(raw) {
                let mut cf = crate::sheets::custom_fields(&pc)?;
                for key in t.rest_touched_keys() {
                    match before.get(&key) {
                        None => {
                            cf.shift_remove(&key);
                        }
                        Some(v @ Value::Number(_)) => {
                            cf.insert(key, v.clone());
                        }
                        Some(v @ Value::String(t)) if t.chars().count() <= 100 => {
                            cf.insert(key, v.clone());
                        }
                        Some(Value::Bool(_)) => return None, // isinstance(bool, int): Python's
                        Some(_) => {}
                    }
                }
                set.push(("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf)))));
            } else if raw.contains("NaN") || raw.contains("Infinity") {
                return None;
            }
        }
    }
    orm::update(&c.db, "player_characters", ids[0], &set)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true}))
}

/// `char_extras.undo_spec`: the entry's undo as an object with an op, else empty
pub(crate) fn log_undo_spec(e: &Map<String, Value>) -> Map<String, Value> {
    let raw = e.get("undo_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(o)) if py_truthy(o.get("op")) => o,
        _ => Map::new(),
    }
}

/// `_undo_key`; None = a spec Python reads its own way (a non-string op, values that are not an object)
pub(crate) fn log_undo_key(spec: &Map<String, Value>) -> Option<String> {
    let op = match spec.get("op") {
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    Some(match op.as_str() {
        "currency" => match spec.get("abbr") {
            None | Some(Value::Null) => "currency:".into(),
            Some(Value::String(a)) => format!("currency:{}", a.to_lowercase()),
            Some(_) => return None,
        },
        "cf" | "cols" => {
            let mut keys: Vec<String> = match spec.get("values") {
                Some(Value::Object(o)) => o.keys().cloned().collect(),
                v if !py_truthy(v) => vec![],
                _ => return None,
            };
            keys.sort();
            format!("{op}:{}", keys.join(","))
        }
        _ => op,
    })
}

/// A JSON whole number Python's `isinstance(v, int)` takes (a bool is Python's: forwarded)
fn log_int(v: Option<&Value>) -> Option<Option<i64>> {
    match v {
        Some(Value::Bool(_)) => None,
        Some(Value::Number(n)) if n.is_i64() => Some(n.as_i64()),
        Some(Value::Number(n)) if n.is_u64() => None,
        _ => Some(None),
    }
}

/// `hub_log_undo` (`char_extras.undo`) for the numbers, coins, conditions and resource columns; the refusals, and the equipment /
/// advance / custom-field undos, stay Python's
fn hub_log_undo(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let e = row(&c.db, "SELECT * FROM character_log WHERE id = ?1", ids[1])?;
    if e.get("character_id")?.as_i64()? != ids[0] || py_truthy(e.get("undone")) {
        return None;
    }
    let spec = log_undo_spec(&e);
    let key = log_undo_key(&spec)?;
    // can_undo: nothing later (and not undone) changed the same thing
    let mut st = c.db.prepare_cached("SELECT undo_json FROM character_log WHERE character_id = ?1 AND id > ?2 AND undone = 0").ok()?;
    let later: Vec<Option<String>> = st.query_map([ids[0], ids[1]], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    for raw in later {
        let mut m = Map::new();
        m.insert("undo_json".into(), raw.map_or(Value::Null, Value::String));
        let sp = log_undo_spec(&m);
        if !sp.is_empty() && log_undo_key(&sp)? == key {
            return None;
        }
    }
    let value = spec.get("value");
    let mut set: Vec<(&str, Sql)> = vec![];
    let mut unuse: Option<String> = None;
    match key.split(':').next()? {
        op @ ("hp" | "shock" | "pp" | "mp" | "xp" | "level") => {
            let v = log_int(value)?.filter(|v| *v >= 0)?;
            let col = match op {
                "hp" => "current_hp",
                "shock" => "shock_current",
                "pp" => "pp_current",
                "mp" => "mp_current",
                o => o,
            };
            set.push((col, Sql::Integer(v)));
        }
        "currency" => {
            let v = log_int(value)??;
            let mut coins = match pc.get("currency_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).map(serde_json::from_str::<Value>) {
                None => vec![],
                Some(Ok(Value::Array(a))) => a,
                _ => return None,
            };
            let want = key.strip_prefix("currency:")?.to_string();
            let low = |c: &Map<String, Value>, k: &str| -> Option<String> {
                match c.get(k) {
                    None | Some(Value::Null) => Some(String::new()),
                    Some(Value::String(t)) => Some(t.to_lowercase()),
                    Some(x) if !py_truthy(Some(x)) => Some(String::new()),
                    _ => None,
                }
            };
            let mut hit = None;
            for (i, coin) in coins.iter().enumerate() {
                let Some(o) = coin.as_object() else { continue };
                if low(o, "abbr")? == want || low(o, "label")? == want {
                    hit = Some(i);
                    break;
                }
            }
            coins[hit?].as_object_mut()?.insert("value".into(), json!(v));
            set.push(("currency_json", s(&nd_render::py_dumps(&Value::Array(coins)))));
        }
        "conditions" => {
            let list = value?.as_array()?;
            let mut out = vec![];
            for v in list.iter().take(12) {
                out.push(json!(v.as_str()?.chars().take(40).collect::<String>()));
            }
            if list.iter().skip(12).any(|v| !v.is_string()) {
                return None;
            }
            set.push(("conditions_json", s(&nd_render::py_dumps(&Value::Array(out)))));
        }
        "cols" => {
            let values = spec.get("values")?.as_object()?;
            for (col, v) in values {
                let col = ["pp_current", "mp_current", "shock_current", "current_hp"].into_iter().find(|x| x == col)?;
                if let Some(n) = log_int(Some(v))?.filter(|n| *n >= 0) {
                    set.push((col, Sql::Integer(n)));
                }
            }
            match spec.get("unuse") {
                v if !py_truthy(v) => {}
                Some(Value::String(t)) => unuse = Some(t.clone()),
                _ => return None,
            }
        }
        _ => return None,
    }
    // the dict of values keeps its last write per column, as setattr does
    orm::update(&c.db, "player_characters", ids[0], &set)?;
    if let Some(k) = unuse {
        let used = pc_prefs(&c.db, ids[0])?.get("feat_used").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!({}));
        let mut used = used.as_object()?.clone();
        used.shift_remove(&k);
        set_pc_pref(c, &pc, "feat_used", (!used.is_empty()).then(|| Value::Object(used)))?;
    }
    orm::update(&c.db, "character_log", ids[1], &[("undone", Sql::Integer(1))])?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true}))
}

/// `_hub_pc`: (pc, is_owner) for the owning player, or a GM looking in
fn hub_viewer_pc(c: &Ctx, id: i64) -> Option<(Map<String, Value>, bool)> {
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id)?;
    let owner = pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id);
    if !owner && !c.p.is_gm {
        return None;
    }
    let wid = pc.get("world_id")?.as_i64()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", wid)?;
    if !c.p.is_gm {
        let member: Option<i64> = c.db.query_row("SELECT id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1", [wid, c.p.user_id], |r| r.get(0)).ok();
        member?;
    }
    Some((pc, owner))
}

/// `_clean_keepsake_text`: " ".join(str(value or "").split())[:limit]; None for a value str() would spell its own way
fn keepsake_text(v: Option<&Value>, limit: usize) -> Option<String> {
    let t = match v {
        Some(Value::String(t)) => t.as_str(),
        v if !py_truthy(v) => "",
        _ => return None,
    };
    if t.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch) || ch == '\u{85}') {
        return None;
    }
    Some(take_chars(&t.split_whitespace().collect::<Vec<_>>().join(" "), limit))
}

/// `strftime("%Y-%m-%dT%H:%M:%SZ")` of a stored DATETIME (row_map's {"__dt__": ...})
fn py_utc_z(v: Option<&Value>) -> Value {
    match v.and_then(|x| x.get("__dt__").unwrap_or(x).as_str()).filter(|t| t.len() >= 19) {
        Some(t) => json!(format!("{}Z", t[..19].replacen(' ', "T", 1))),
        None => Value::Null,
    }
}

fn keepsake_out(k: &Map<String, Value>) -> Value {
    let txt = |key: &str| k.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    json!({"id": k.get("id"), "kind": k.get("kind"), "url": txt("url"), "text": txt("text"), "name": k.get("name"), "description": txt("description"),
           "by": k.get("saved_by"), "own": py_truthy(k.get("own")), "at": py_utc_z(k.get("created_at"))})
}

/// `hub_keepsake_add` for a handout shown to the table, or a GM's raw file / text; private notes and Session Log media stay Python's
fn hub_keepsake_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (pc, owner) = hub_viewer_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let src = body.get("source")?.as_object()?;
    let wid = pc.get("world_id")?.as_i64()?;
    let (kind, url, text, default_name) = match src.get("type").and_then(|v| v.as_str())? {
        "handout" => {
            let hid = match src.get("id") {
                Some(Value::Number(n)) => n.as_i64()?,
                _ => return None,
            };
            let h = row(&c.db, "SELECT * FROM world_handouts WHERE id = ?1", hid)?;
            if h.get("world_id")?.as_i64()? != wid {
                return None;
            }
            let label = h.get("label").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("Handout").to_string();
            ("image".to_string(), h.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(), String::new(), label)
        }
        "raw" if c.p.is_gm => match src.get("kind").and_then(|v| v.as_str())? {
            "text" => {
                let t = match src.get("text") {
                    Some(Value::String(t)) => t.trim().to_string(),
                    _ => return None,
                };
                if t.is_empty() || t.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch) || ch == '\u{85}') {
                    return None;
                }
                ("text".to_string(), String::new(), take_chars(&t, 4000), String::new())
            }
            what @ ("image" | "video" | "audio") => {
                let u = match src.get("url") {
                    Some(Value::String(t)) => t.trim().to_string(),
                    _ => return None,
                };
                if !u.starts_with("/uploads/") || u.contains("..") || u.chars().count() > 500 || u.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch) || ch == '\u{85}') {
                    return None;
                }
                let tail = u.rsplit('/').next()?.to_string();
                (what.to_string(), u, String::new(), tail)
            }
            _ => return None,
        },
        _ => return None,
    };
    let name = Some(keepsake_text(body.get("name"), 120)?).filter(|n| !n.is_empty()).or_else(|| keepsake_text(Some(&json!(default_name)), 120)).filter(|n| !n.is_empty())?;
    let description = keepsake_text(body.get("description"), 400)?;
    let n: i64 = c.db.query_row("SELECT COUNT(*) FROM character_keepsakes WHERE character_id = ?1", [ids[0]], |r| r.get(0)).ok()?;
    if n >= 100 {
        return None;
    }
    let by = if c.p.is_gm && !owner { "gm" } else { "player" };
    let id = orm::insert(&c.db, "character_keepsakes", &[("world_id", Sql::Integer(wid)), ("character_id", Sql::Integer(ids[0])), ("kind", s(&kind)), ("url", s(&url)),
        ("text", s(&text)), ("name", s(&name)), ("description", s(&description)), ("saved_by", s(by))])?;
    json_response(&keepsake_out(&row(&c.db, "SELECT * FROM character_keepsakes WHERE id = ?1", id)?))
}

/// `hub_keepsake_upload`: a player's OWN picture, song or video kept on their character, within the world's per-kind limit (checked before
/// the file is written); the owner only
fn hub_keepsake_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let (f, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    let fname = pick.filename(c)?.to_string();
    let ext = py_suffix_lower(&fname)?;
    let (kind, col) = if IMAGE_EXTS.contains(&ext.as_str()) {
        ("image", "personal_images_max")
    } else if [".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"].contains(&ext.as_str()) {
        ("audio", "personal_audio_max")
    } else if [".mp4", ".m4v", ".ogv", ".mov"].contains(&ext.as_str()) {
        ("video", "personal_video_max")
    } else {
        return None;
    };
    let wid = pc.get("world_id")?.as_i64()?;
    let stored: Option<i64> = c.db.query_row(&format!("SELECT {col} FROM worlds WHERE id = ?1"), [wid], |r| r.get(0)).ok()?;
    let cap = stored.map_or(match kind { "image" => 30, "audio" => 10, _ => 5 }, |n| n.clamp(0, 500));
    let have: i64 = c.db.query_row("SELECT COUNT(*) FROM character_keepsakes WHERE character_id = ?1 AND own = 1 AND kind = ?2",
        rusqlite::params![ids[0], kind], |r| r.get(0)).ok()?;
    if cap == 0 || have >= cap {
        return None;
    }
    let url = if kind == "image" {
        save_picture(c, &pick, "portraits", true)??
    } else {
        let (url, saved) = save_inline_av(c, &pick)??;
        if saved != kind {
            return None;
        }
        url
    };
    let text = |k: &str, cap: usize| keepsake_text(f.get(k).map(|v| json!(v)).as_ref(), cap);
    let stem = py_path_parts(if fname.is_empty() { "file" } else { &fname })?.0;
    let label = Some(text("name", 120)?).filter(|t| !t.is_empty())
        .or_else(|| keepsake_text(Some(&json!(stem)), 120).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| "My file".to_string());
    let description = text("description", 400)?;
    let id = orm::insert(&c.db, "character_keepsakes", &[("world_id", Sql::Integer(wid)), ("character_id", Sql::Integer(ids[0])), ("kind", s(kind)),
        ("url", s(&url)), ("name", s(&label)), ("description", s(&description)), ("saved_by", s("player")), ("own", Sql::Integer(1))])?;
    json_response(&keepsake_out(&row(&c.db, "SELECT * FROM character_keepsakes WHERE id = ?1", id)?))
}

fn hub_keepsake_of(c: &Ctx, ids: &[i64]) -> Option<Map<String, Value>> {
    hub_viewer_pc(c, ids[0])?;
    let k = row(&c.db, "SELECT * FROM character_keepsakes WHERE id = ?1", ids[1])?;
    (k.get("character_id")?.as_i64()? == ids[0]).then_some(k)
}

fn hub_keepsake_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let k = hub_keepsake_of(c, ids)?;
    let body = hub_body(c)?;
    let mut set = vec![];
    if body.contains_key("name") {
        let name = keepsake_text(body.get("name"), 120).filter(|n| !n.is_empty())?;
        set.push(("name", s(&name)));
    }
    if body.contains_key("description") {
        set.push(("description", s(&keepsake_text(body.get("description"), 400)?)));
    }
    orm::update(&c.db, "character_keepsakes", ids[1], &set)?;
    let _ = k;
    json_response(&keepsake_out(&row(&c.db, "SELECT * FROM character_keepsakes WHERE id = ?1", ids[1])?))
}

/// `hub_keepsake_delete` of a kept thing that is not the player's own upload (that one's file goes too: Python's)
fn hub_keepsake_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let k = hub_keepsake_of(c, ids)?;
    if py_truthy(k.get("own")) && k.get("url").map_or(false, |u| py_truthy(Some(u))) {
        return None;
    }
    c.db.execute("DELETE FROM character_keepsakes WHERE id = ?1", [ids[1]]).ok()?;
    json_response(&json!({"ok": true}))
}

fn hub_companions_json(c: &Ctx, pc_id: i64) -> Option<Value> {
    let mut st = c.db.prepare_cached("SELECT * FROM character_companions WHERE character_id = ?1 ORDER BY id").ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map([pc_id], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    let list: Vec<Value> = rows.iter().map(|r| json!({"id": r.get("id"), "name": r.get("name"), "kind": r.get("kind"),
        "hp": r.get("hp").and_then(|v| v.as_i64()).unwrap_or(0), "hp_max": r.get("hp_max").and_then(|v| v.as_i64()).unwrap_or(0),
        "notes": r.get("notes").and_then(|v| v.as_str()).unwrap_or("")})).collect();
    Some(json!({"companions": list}))
}

/// `_companion_int(body, key, low, high)`: int(v) clamped; None for a value int() refuses (Python's 400) or reads its own way
fn comp_int(v: Option<&Value>, low: i64, high: i64) -> Option<i64> {
    let n = match v? {
        Value::Bool(b) => *b as i64,
        Value::Number(n) => match n.as_i64() {
            Some(i) => i,
            None => {
                let f = n.as_f64()?;
                if !f.is_finite() || f.abs() > 1e15 {
                    return None;
                }
                f.trunc() as i64
            }
        },
        Value::String(t) => py_int_text(t).ok()?,
        _ => return None,
    };
    Some(n.clamp(low, high))
}

/// `_apply_companion(c, body)` on the stored row `cur`: the columns to write
fn comp_apply(cur: &Map<String, Value>, body: &Map<String, Value>) -> Option<Vec<(&'static str, Sql)>> {
    let mut set: Vec<(&'static str, Sql)> = vec![];
    if body.contains_key("name") {
        let name = take_chars(&nd_render::text::py_split_join(&cs_text(body.get("name"), "").ok()?), 80);
        if name.is_empty() {
            return None;
        }
        set.push(("name", s(&name)));
    }
    if body.contains_key("kind") {
        let k = match body.get("kind").and_then(|v| v.as_str()) {
            Some(k @ ("familiar" | "hireling" | "mount" | "vehicle" | "other")) => k,
            _ => "other",
        };
        set.push(("kind", s(k)));
    }
    if body.contains_key("notes") {
        set.push(("notes", s(&take_chars(&strip(&cs_text(body.get("notes"), "").ok()?), 600))));
    }
    let mut hp_max = cur.get("hp_max").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut hp = cur.get("hp").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut hp_set = false;
    if body.contains_key("hp_max") {
        hp_max = comp_int(body.get("hp_max"), 0, 9999)?;
        set.push(("hp_max", Sql::Integer(hp_max)));
    }
    if body.contains_key("hp") {
        hp = comp_int(body.get("hp"), 0, 9999)?;
        hp_set = true;
    }
    if body.contains_key("hp_delta") {
        hp = (hp + comp_int(body.get("hp_delta"), -9999, 9999)?).clamp(0, 9999);
        hp_set = true;
    }
    if hp_max != 0 && hp > hp_max {
        hp = hp_max;
        hp_set = true;
    }
    if hp_set {
        set.push(("hp", Sql::Integer(hp)));
    }
    Some(set)
}

fn hub_companion_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let n: i64 = c.db.query_row("SELECT COUNT(*) FROM character_companions WHERE character_id = ?1", [ids[0]], |r| r.get(0)).ok()?;
    if n >= 12 || !body.contains_key("name") {
        return None;
    }
    let mut full = Map::new();
    full.insert("kind".into(), json!("familiar"));
    for (k, v) in &body {
        full.insert(k.clone(), v.clone());
    }
    let cur = Map::new();
    let set = comp_apply(&cur, &full)?;
    let mut cols: Vec<(&str, Sql)> = vec![("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)), ("character_id", Sql::Integer(ids[0]))];
    if !set.iter().any(|(k, _)| *k == "name") {
        cols.push(("name", s("x")));
    }
    cols.extend(set);
    orm::insert(&c.db, "character_companions", &cols)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&hub_companions_json(c, ids[0])?)
}

fn hub_companion_target(c: &Ctx, key: &str) -> Option<(i64, Map<String, Value>)> {
    let (pc, cid) = key.split_once('/')?;
    let (pc, cid): (i64, i64) = (pc.parse().ok()?, cid.parse().ok()?);
    hub_owned_pc(c, pc)?;
    let row_ = row(&c.db, "SELECT * FROM character_companions WHERE id = ?1", cid)?;
    (row_.get("character_id")?.as_i64()? == pc).then_some((pc, row_))
}

fn hub_companion_edit(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (pc, cur) = hub_companion_target(c, key)?;
    let body = hub_body(c)?;
    let set = comp_apply(&cur, &body)?;
    orm::update(&c.db, "character_companions", cur.get("id")?.as_i64()?, &set)?;
    json_response(&hub_companions_json(c, pc)?)
}

fn hub_companion_remove(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (pc, cur) = hub_companion_target(c, key)?;
    c.db.execute("DELETE FROM character_companions WHERE id = ?1", [cur.get("id")?.as_i64()?]).ok()?;
    json_response(&hub_companions_json(c, pc)?)
}

// ── the character hub's journal and goals (character_hub.py hub_entry_*) ──

/// `_party_sessions(db, pc, _party_ids(db, pc))`: the sessions of the parties the character is in, newest number first (60)
fn hub_party_sessions(c: &Ctx, pc: &Map<String, Value>) -> Option<Vec<Map<String, Value>>> {
    let wid = pc.get("world_id")?.as_i64()?;
    let ids = pc_party_ids(c, pc)?;
    if ids.is_empty() {
        return Some(vec![]);
    }
    let marks: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
    let mut st = c.db.prepare_cached(&format!("SELECT * FROM game_sessions WHERE world_id = ?1 AND party_id IN ({}) ORDER BY session_num DESC LIMIT 60", marks.join(","))).ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    Some(rows)
}

/// `parties_for_pc`: the ids of the world's parties that list the character, name-ordered
fn pc_party_ids(c: &Ctx, pc: &Map<String, Value>) -> Option<Vec<i64>> {
    let wid = pc.get("world_id")?.as_i64()?;
    let pid = pc.get("id")?.as_i64()?;
    let mut st = c.db.prepare_cached("SELECT id, member_pc_ids_json FROM parties WHERE world_id = ?1 ORDER BY name").ok()?;
    let parties: Vec<(i64, Option<String>)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    let mut ids = vec![];
    for (id, raw) in parties {
        let members = match raw.filter(|t| !t.is_empty()).map(|t| serde_json::from_str::<Value>(&t)) {
            None => continue,
            Some(Ok(Value::Array(a))) => a,
            Some(Ok(_)) | Some(Err(_)) => continue,
        };
        if members.iter().any(|m| m.is_boolean()) {
            return None; // True == 1 in Python's `in`
        }
        if members.iter().any(|m| m.as_i64() == Some(pid) && !m.is_f64()) {
            ids.push(id);
        }
    }
    Some(ids)
}

/// `hub_loot_claim`: claim / unclaim a party-stash item for the character in the URL (owner only)
fn hub_loot_claim(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let action = body.get("action").and_then(|v| v.as_str()).filter(|a| *a == "claim" || *a == "unclaim")?.to_string();
    let lid = body.get("lid").and_then(|v| v.as_str()).filter(|l| !l.is_empty())?.to_string();
    let mut hit = None;
    for party_id in pc_party_ids(c, &pc)? {
        let p = row(&c.db, "SELECT * FROM parties WHERE id = ?1", party_id)?;
        let loot = load_loot(&p)?;
        if let Some(i) = loot.iter().position(|it| it.get("lid").and_then(|v| v.as_str()) == Some(lid.as_str())) {
            hit = Some((p, loot, i));
            break;
        }
    }
    let (p, mut loot, i) = hit?;
    let claimed = loot[i].get_mut("claimed_by")?.as_array_mut()?;
    let at = claimed.iter().position(|x| x.as_i64() == Some(ids[0]));
    match (action.as_str(), at) {
        ("claim", None) => claimed.push(json!(ids[0])),
        ("unclaim", Some(k)) => {
            claimed.remove(k);
        }
        _ => {}
    }
    let list = Value::Array(loot.iter().cloned().map(Value::Object).collect());
    orm::update(&c.db, "parties", p.get("id")?.as_i64()?, &[("loot_json", s(&nd_render::py_dumps(&list)))])?;
    orm::touch(&c.db, p.get("world_id")?.as_i64()?)?;
    let mut names: Vec<(i64, String)> = vec![];
    for it in &loot {
        for cid in it.get("claimed_by")?.as_array()? {
            let cid = cid.as_i64()?;
            if !names.iter().any(|(k, _)| *k == cid) {
                if let Ok(n) = c.db.query_row("SELECT name FROM player_characters WHERE id = ?1", [cid], |r| r.get::<_, String>(0)) {
                    names.push((cid, n));
                }
            }
        }
    }
    let view: Vec<Value> = loot.iter().map(|it| {
        let cl: Vec<i64> = it["claimed_by"].as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
        json!({"lid": it["lid"], "name": it["name"], "qty": it["qty"], "notes": it["notes"], "claimed": !cl.is_empty(), "mine": cl.contains(&ids[0]),
               "claimers": cl.iter().filter_map(|x| names.iter().find(|(k, _)| k == x).map(|(_, n)| n.clone())).collect::<Vec<_>>()})
    }).collect();
    json_response(&json!({"loot": view}))
}

/// A stored DateTime as Python's `.isoformat()`
pub(crate) fn py_isoformat_pub(v: Option<&Value>) -> Value {
    py_isoformat(v)
}

fn py_isoformat(v: Option<&Value>) -> Value {
    // row_map wraps DATETIME columns as {"__dt__": "..."}
    match v.and_then(|x| x.get("__dt__").unwrap_or(x).as_str()) {
        Some(t) => {
            let t = t.replacen(' ', "T", 1);
            json!(t.strip_suffix(".000000").map(str::to_string).unwrap_or(t))
        }
        None => Value::Null,
    }
}

pub(crate) fn hub_entry_out(e: &Map<String, Value>, sessions: &[Map<String, Value>]) -> Value {
    let txt = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let label = e.get("session_id").and_then(|v| v.as_i64()).and_then(|sid| sessions.iter().find(|s| s.get("id").and_then(|i| i.as_i64()) == Some(sid))).map(|s| {
        let num = s.get("session_num").and_then(|v| v.as_i64()).map_or("None".to_string(), |n| n.to_string());
        let title = s.get("title").and_then(|v| v.as_str()).unwrap_or("None");
        json!(format!("#{num} {title}"))
    });
    json!({"id": e.get("id"), "kind": e.get("kind"), "title": txt("title"), "body": txt("body"), "status": txt("status"),
           "session_id": e.get("session_id"), "session": label.unwrap_or(Value::Null),
           "created_at": py_isoformat(e.get("created_at")), "updated_at": py_isoformat(e.get("updated_at"))})
}

/// `_clean_text(body, key, limit)`: Ok(None) when absent; Err for one too long (Python's 400) or read through str() its own way
fn hub_clean(body: &Map<String, Value>, key: &str, limit: usize) -> Result<Option<String>, ()> {
    if !body.contains_key(key) {
        return Ok(None);
    }
    let v = strip(&cs_text(body.get(key), "")?);
    if v.chars().count() > limit {
        return Err(());
    }
    Ok(Some(v))
}

/// `_session_choice(body, allowed)`: Ok(None) absent, Ok(Some(0)) clear, Ok(Some(id)); Err = Python's 400
fn hub_session_choice(body: &Map<String, Value>, sessions: &[Map<String, Value>]) -> Result<Option<i64>, ()> {
    if !body.contains_key("session_id") {
        return Ok(None);
    }
    let sid = match body.get("session_id") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => return Ok(Some(0)),
        Some(Value::String(t)) if t.is_empty() => return Ok(Some(0)),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => return Ok(Some(0)),
        Some(v) => comp_int(Some(v), i64::MIN, i64::MAX).ok_or(())?,
    };
    if !sessions.iter().any(|s| s.get("id").and_then(|i| i.as_i64()) == Some(sid)) {
        return Err(());
    }
    Ok(Some(sid))
}

const GOAL_STATUSES: [&str; 4] = ["active", "achieved", "failed", "dropped"];

fn hub_entry_create(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let kind = match body.get("kind") {
        None => "journal",
        Some(Value::String(k)) if k == "journal" || k == "goal" => k.as_str(),
        _ => return None,
    };
    let title = hub_clean(&body, "title", 200).ok()?.unwrap_or_default();
    let text = hub_clean(&body, "body", 20000).ok()?.unwrap_or_default();
    if title.is_empty() && text.is_empty() {
        return None;
    }
    let sessions = hub_party_sessions(c, &pc)?;
    let (status, sid) = if kind == "goal" {
        let st = match body.get("status") {
            None => "active",
            Some(Value::String(t)) if GOAL_STATUSES.contains(&t.as_str()) => t.as_str(),
            _ => return None,
        };
        (st.to_string(), Sql::Null)
    } else {
        let ch = hub_session_choice(&body, &sessions).ok()?;
        (String::new(), ch.filter(|n| *n != 0).map_or(Sql::Null, Sql::Integer))
    };
    let id = orm::insert(&c.db, "character_journal_entries", &[("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)), ("character_id", Sql::Integer(ids[0])),
        ("kind", s(kind)), ("title", s(&title)), ("body", s(&text)), ("status", s(&status)), ("session_id", sid)])?;
    let e = row(&c.db, "SELECT * FROM character_journal_entries WHERE id = ?1", id)?;
    json_response(&hub_entry_out(&e, &sessions))
}

fn hub_owned_entry(c: &Ctx, pc_id: i64, entry_id: i64) -> Option<Map<String, Value>> {
    let e = row(&c.db, "SELECT * FROM character_journal_entries WHERE id = ?1", entry_id)?;
    (e.get("character_id")?.as_i64()? == pc_id).then_some(e)
}

fn hub_entry_update(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let e = hub_owned_entry(c, ids[0], ids[1])?;
    let body = hub_body(c)?;
    let title = hub_clean(&body, "title", 200).ok()?;
    let text = hub_clean(&body, "body", 20000).ok()?;
    let txt = |k: &str| e.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let new_title = title.or_else(|| txt("title"));
    let new_text = text.or_else(|| txt("body"));
    if new_title.as_deref().unwrap_or("").is_empty() && new_text.as_deref().unwrap_or("").is_empty() {
        return None;
    }
    let kind = e.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let mut set: Vec<(&str, Sql)> = vec![];
    if body.contains_key("status") {
        let st = body.get("status").and_then(|v| v.as_str()).filter(|t| GOAL_STATUSES.contains(t));
        if kind != "goal" || st.is_none() {
            return None;
        }
        set.push(("status", s(st?)));
    }
    let sessions = hub_party_sessions(c, &pc)?;
    if body.contains_key("session_id") {
        if kind != "journal" {
            return None;
        }
        let ch = hub_session_choice(&body, &sessions).ok()??;
        set.push(("session_id", if ch == 0 { Sql::Null } else { Sql::Integer(ch) }));
    }
    set.push(("title", new_title.map_or(Sql::Null, |t| s(&t))));
    set.push(("body", new_text.map_or(Sql::Null, |t| s(&t))));
    orm::update(&c.db, "character_journal_entries", ids[1], &set)?;
    let e = row(&c.db, "SELECT * FROM character_journal_entries WHERE id = ?1", ids[1])?;
    json_response(&hub_entry_out(&e, &sessions))
}

fn hub_entry_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    hub_owned_pc(c, ids[0])?;
    hub_owned_entry(c, ids[0], ids[1])?;
    c.db.execute("DELETE FROM character_journal_entries WHERE id = ?1", [ids[1]]).ok()?;
    json_response(&json!({"ok": true}))
}

// ── the player cockpit (app/routers/cockpit.py _player_cockpit) ──

/// `party_refs.member_ids`: the int ids of a JSON list column, bad data tolerated (a bool, which `isinstance(int)` takes: Python's)
pub(crate) fn member_ids(raw: Option<&Value>) -> Option<Vec<i64>> {
    let raw = raw.and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    Some(match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => {
            if a.iter().any(|x| x.is_boolean()) {
                return None;
            }
            a.iter().filter(|x| x.is_i64()).filter_map(|x| x.as_i64()).collect()
        }
        _ => vec![],
    })
}

/// `_member_vitals(db, pcs, resource_limit)`, sorted by name: an N&D sheet reads its columns, a custom system its vital track (no AC,
/// no level) and lists its resource tracks
pub(crate) fn member_vitals(db: &Connection, pcs: &[Map<String, Value>], limit: Option<usize>) -> Option<Vec<Value>> {
    let mut sorted: Vec<&Map<String, Value>> = pcs.iter().collect();
    sorted.sort_by(|a, b| a.get("name").and_then(|v| v.as_str()).unwrap_or("").cmp(b.get("name").and_then(|v| v.as_str()).unwrap_or("")));
    let mut out = vec![];
    for pc in sorted {
        let (hp_max_n, shock, _, _, native) = pc_maxima(db, pc)?;
        let tpl = crate::sheets::pc_template(db, pc)?;
        let cf = crate::sheets::custom_fields(pc)?;
        let mut tracks = match &tpl {
            Some(t) => t.tracks(&cf, true)?,
            None => vec![],
        };
        if let Some(l) = limit {
            tracks.truncate(l);
        }
        let conds: Vec<Value> = match serde_json::from_str::<Value>(pc.get("conditions_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
            Ok(Value::Array(a)) => a.into_iter().filter(|x| x.is_string()).take(4).collect(),
            Ok(Value::Object(_)) => return None,
            _ => vec![],
        };
        let level = pc.get("level")?.as_i64()?;
        let levelup = if level >= 20 || !native {
            false
        } else if level < 1 {
            return None; // a negative list index: Python's
        } else {
            col_int(pc, "xp") >= XP_THRESHOLDS[level.min(19) as usize]
        };
        let (hp, hp_max, hp_id, hp_label) = if native {
            (pc.get("current_hp").cloned().unwrap_or(Value::Null), hp_max_n, Value::Null, json!("HP"))
        } else {
            let vital = match &tpl {
                Some(t) => t.hp_track(&cf)?,
                None => None,
            };
            match vital {
                Some(v) => (v["current"].clone(), v["max"].as_i64()?, v["id"].clone(), v["label"].clone()),
                None => (Value::Null, 0, Value::Null, json!("HP")),
            }
        };
        let system = match (&tpl, native) {
            (Some(t), false) => t.row.get("name").cloned().unwrap_or(Value::Null),
            _ => json!(""),
        };
        out.push(json!({"id": pc.get("id"), "name": pc.get("name"), "native": native, "hp": hp, "max_hp": hp_max, "hp_label": hp_label, "hp_id": hp_id,
            "temp_hp": if native { pc.get("temp_hp").cloned().unwrap_or(Value::Null) } else { json!(0) },
            "shock": if native { json!(col_int(pc, "shock_current")) } else { Value::Null }, "shock_max": if native { json!(shock) } else { Value::Null },
            "ac": if native { pc.get("armor_class").cloned().unwrap_or(Value::Null) } else { Value::Null }, "level": if native { json!(level) } else { Value::Null },
            "system": system, "down": hp_max > 0 && hp.as_i64().unwrap_or(0) <= 0, "levelup": levelup, "conditions": conds, "resources": tracks}));
    }
    Some(out)
}

/// `GET /player-cockpit`'s data: (parties with member vitals, the viewer's characters with vitals and XP, focus, view_as)
pub fn player_cockpit_data(db: &Connection, world_id: i64, user_id: i64, is_gm: bool, as_pc: i64) -> Option<(Vec<Value>, Vec<Value>, Option<i64>, bool)> {
    let rows = |sql: &str, params: &[i64]| -> Option<Vec<Map<String, Value>>> {
        let mut st = db.prepare_cached(sql).ok()?;
        let r = st.query_map(rusqlite::params_from_iter(params.iter()), |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        Some(r)
    };
    // _viewer_pcs
    let mut owner = user_id;
    let mut mine: Option<Vec<Map<String, Value>>> = None;
    if as_pc != 0 && is_gm {
        if let Some(t) = rows("SELECT * FROM player_characters WHERE id = ?1", &[as_pc])?.into_iter().next() {
            if t.get("world_id").and_then(|v| v.as_i64()) == Some(world_id) {
                match t.get("owner_user_id").and_then(|v| v.as_i64()).filter(|o| *o != 0) {
                    None => mine = Some(vec![t]),
                    Some(o) => owner = o,
                }
            }
        }
    }
    let mine = match mine {
        Some(m) => m,
        None => rows("SELECT * FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2 ORDER BY name", &[world_id, owner])?,
    };
    let my_ids: Vec<i64> = mine.iter().filter_map(|p| p.get("id").and_then(|v| v.as_i64())).collect();
    let mut parties = vec![];
    if !my_ids.is_empty() {
        for p in rows("SELECT * FROM parties WHERE world_id = ?1 ORDER BY name", &[world_id])? {
            let ids = member_ids(p.get("member_pc_ids_json"))?;
            if !my_ids.iter().any(|i| ids.contains(i)) {
                continue;
            }
            let members = if ids.is_empty() { vec![] } else {
                let marks: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
                rows(&format!("SELECT * FROM player_characters WHERE id IN ({})", marks.join(",")), &[])?
            };
            parties.push(json!({"id": p.get("id"), "name": p.get("name"), "members": member_vitals(db, &members, Some(4))?}));
        }
    }
    let vitals = member_vitals(db, &mine, None)?;
    let my_pcs: Vec<Value> = vitals.iter().map(|v| json!({"id": v["id"], "name": v["name"]})).collect();
    let focus = (as_pc != 0 && my_pcs.iter().any(|m| m["id"].as_i64() == Some(as_pc))).then_some(as_pc);
    let view_as = match focus {
        Some(f) if is_gm => rows("SELECT * FROM player_characters WHERE id = ?1", &[f])?.first().is_some_and(|t| t.get("owner_user_id").and_then(|v| v.as_i64()) != Some(user_id)),
        _ => false,
    };
    Some((parties, my_pcs, focus, view_as))
}

// ── what the table sees of a schematic (app/schematic_payload.py player_scene, main.py _schematic_player_payload) ──

/// The player view of a schematic: everything the player view, view.json and the TV's data.json send
pub struct PlayerScene {
    pub visible: Vec<Value>,
    pub image_url: Option<String>,
    pub fog_part: Map<String, Value>,
    pub own_pc_id: Value,
    pub own_pc_ids: Vec<i64>,
    pub own_pc_currency: Value,
    pub active_combatant_id: Value,
    pub combat_round: Value,
    pub scene_rev: Value,
    pub combat_rev: Value,
    pub physics: Value,
}

/// `player_scene` + `_schematic_player_payload`; None for strict secrecy (what the party has seen is computed and recorded: Python's)
/// and for stored JSON Python reads its own way. `viewer` = (user id, is_gm); None = the TV (no own characters).
pub fn player_scene(db: &Connection, sc: &Map<String, Value>, viewer: Option<(i64, bool)>) -> Option<PlayerScene> {
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    let Value::Array(elements) = canonical_json(raw)? else { return None };
    // player_visible
    let visible: Vec<Value> = elements.iter().filter(|el| {
        let Some(o) = el.as_object() else { return false };
        !py_truthy(o.get("hidden")) && (o.get("type").and_then(|t| t.as_str()) != Some("token") || o.get("visible_to_players").map_or(true, |v| py_truthy(Some(v))))
    }).cloned().collect();
    if elements.iter().any(|el| el.as_object().is_some_and(|o| o.get("type").is_some_and(|t| t.is_array() || t.is_object()))) {
        return None;
    }
    // fog_payload
    let fog = clean_fog(sc_load(sc, "fog_json", false)?.as_object()?)?;
    let strict = fog["enabled"] == json!(true) && fog["strict"] == json!(true);
    let darkness = fog["darkness"].as_f64()?;
    let active = fog["enabled"] == json!(true) || darkness > 0.0;
    let mut walls = vec![];
    let stored_walls = sc_load(sc, "walls_json", true)?.as_array()?.clone();
    if !active {
        for w in stored_walls.iter().filter_map(|w| w.as_object()) {
            let kind = w.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if !matches!(kind, "door" | "window" | "secret") {
                continue;
            }
            if w.get("breakable") != Some(&Value::Bool(true)) {
                continue;
            }
            let state = w.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
            if kind == "secret" && state != "broken" {
                continue;
            }
            walls.push(json!({
                "id": w.get("id").cloned().unwrap_or(Value::Null),
                "pts": w.get("pts").cloned().unwrap_or(json!([])),
                "kind": if kind == "secret" { "door" } else { kind },
                "state": state,
                "breakable": true
            }));
        }
    }
    if active {
        for w in sc_load(sc, "walls_json", true)?.as_array()? {
            let Some(w) = w.as_object() else { continue };
            if w.get("kind").and_then(|v| v.as_str()) == Some("secret") {
                let (id, pts) = (w.get("id").cloned().unwrap_or(Value::Null), w.get("pts").cloned().unwrap_or(Value::Null));
                let state = w.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
                walls.push(if state == "broken" {
                    json!({"id": id, "pts": pts, "kind": "door", "state": "broken", "breakable": true})
                } else if state == "open" {
                    json!({"id": id, "pts": pts, "kind": "door", "state": "open"})
                } else {
                    json!({"id": id, "pts": pts, "kind": "wall"})
                });
            } else {
                let mut m = Map::new();
                for k in ["id", "pts", "kind", "state"] {
                    if let Some(v) = w.get(k) {
                        m.insert(k.into(), v.clone());
                    }
                }
                walls.push(Value::Object(m));
            }
        }
    }
    let mut lights = vec![];
    if darkness > 0.0 {
        let stored = sc_load(sc, "lights_json", true)?;
        let (all, _) = clean_lights(stored.as_array()?, sc)?;
        for l in all.into_iter().filter(|l| l["on"] == json!(true)) {
            let mut m = Map::new();
            for k in ["id", "x", "y", "range", "color", "intensity"] {
                m.insert(k.into(), l[k].clone());
            }
            lights.push(Value::Object(m));
        }
    }
    let mut image_url = sc.get("image_url").and_then(|v| v.as_str()).map(str::to_string);
    let mut visible = visible;
    let mut explored = None;
    let rooms = sc_load(sc, "rooms_json", false).unwrap_or(json!({}));
    let walls_for_physics = sc_load(sc, "walls_json", true).unwrap_or(json!([]));
    let physics_graph = crate::map_physics::derive_graph(&rooms, &walls_for_physics);
    let mut physics_state = crate::map_physics::PhysicsState::safe_normalize_json(
        sc.get("physics_json").and_then(Value::as_str)
    );
    physics_state.synchronize_rooms(&physics_graph);
    let mut physics_allowed = None::<std::collections::BTreeSet<String>>;
    if strict {
        // strict secrecy (app/map_strict.py): only what the party has seen; the view records newly explored squares
        let (view, record) = crate::strict::compute(sc, &elements, &fog)?;
        if let Some(rec) = record {
            let _ = db.execute("UPDATE main.schematics SET explored_json = ?1 WHERE id = ?2", rusqlite::params![rec, sc.get("id")?.as_i64()?]);
        }
        let mut allowed = std::collections::BTreeSet::new();
        for node in &physics_graph.nodes {
            if view.touches(node.x, node.y, node.x + node.w, node.y + node.h, false) {
                allowed.insert(node.id.clone());
            }
        }
        physics_allowed = Some(allowed);
        visible = crate::strict::filter_elements(visible, &view);
        walls = crate::strict::filter_walls(walls, &view)?;
        lights = crate::strict::filter_lights(lights, &view);
        let runs = view.runs();
        if image_url.as_deref().is_some_and(|u| !u.is_empty()) {
            image_url = Some(crate::strict::masked_image_url(sc.get("slug")?.as_str()?, &runs["runs"]));
        }
        explored = Some(runs);
    }
    let physics = crate::map_physics::player_overlay(
        &physics_state,
        &physics_graph,
        physics_allowed.as_ref(),
    );
    let mut fog_part = Map::new();
    fog_part.insert("fog".into(), Value::Object(fog));
    fog_part.insert("walls".into(), Value::Array(walls));
    fog_part.insert("lights".into(), Value::Array(lights));
    if let Some(e) = explored {
        fog_part.insert("explored".into(), e);
    }
    // the viewer's own characters (a player's)
    let (mut own_pc_id, mut own_pc_ids, mut own_pc_currency) = (Value::Null, vec![], json!([]));
    if let Some((uid, false)) = viewer {
        if !elements.iter().all(|e| e.is_object()) {
            return None; // _active_own_pc's e.get on a non-object: Python's error
        }
        let wid = sc.get("world_id")?.as_i64()?;
        let mut st = db.prepare_cached("SELECT * FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2 ORDER BY id").ok()?;
        let own: Vec<Map<String, Value>> = st.query_map([wid, uid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        own_pc_ids = own.iter().filter_map(|p| p.get("id").and_then(|v| v.as_i64())).collect();
        let on_map: Vec<i64> = elements.iter().filter_map(|e| e.as_object())
            .filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("token") && py_truthy(e.get("pc_id")))
            .filter_map(|e| e.get("pc_id")?.as_i64()).collect();
        if let Some(pc) = own.iter().find(|p| p.get("id").and_then(|v| v.as_i64()).is_some_and(|i| on_map.contains(&i))).or(own.first()) {
            own_pc_id = pc.get("id")?.clone();
            let raw = pc.get("currency_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
            own_pc_currency = canonical_json(raw)?;
        }
    }
    // the linked fight's active combatant
    let (mut active_combatant_id, mut combat_round) = (Value::Null, Value::Null);
    let mut combat_rev = Value::Null;
    if let Some(cs_id) = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|i| *i != 0) {
        if let Ok(cs) = db.query_row("SELECT * FROM combat_sessions WHERE id = ?1", [cs_id], |r| crate::layout::row_map(r)) {
            combat_round = cs.get("round_num").cloned().unwrap_or(Value::Null);
            combat_rev = cs.get("rev").cloned().unwrap_or(json!(0));
            let f = Fight::load(cs)?;
            if let Some(i) = f.current()? {
                active_combatant_id = f.combatants[i].get("id").cloned().unwrap_or(Value::Null);
            }
        }
    }
    let scene_rev = sc.get("scene_rev").cloned().unwrap_or(json!(0));
    Some(PlayerScene { visible, image_url, fog_part, own_pc_id, own_pc_ids, own_pc_currency,
        active_combatant_id, combat_round, scene_rev, combat_rev, physics })
}

pub fn safe_image(url: &str) -> String {
    safe_image_url(Some(&json!(url)))
}

/// `combat._candidates(world)`'s payloads: (characters, creatures) the fight pickers offer; a character on a custom system (its vital
/// track) makes it Python's
pub fn combat_candidates(db: &Connection, wid: i64) -> Option<(Vec<Value>, Vec<Value>)> {
    let rows = |sql: &str| -> Option<Vec<Map<String, Value>>> {
        let mut st = db.prepare_cached(sql).ok()?;
        let r = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        Some(r)
    };
    let mut pcs = vec![];
    for pc in rows("SELECT * FROM player_characters WHERE world_id = ?1 ORDER BY name")? {
        let (_, shock, _, _, _) = pc_maxima(db, &pc)?;
        let (hp, max_hp, res) = pc_fight_numbers(db, &pc)?;
        let conds: Vec<Value> = match serde_json::from_str::<Value>(pc.get("conditions_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
            Ok(Value::Array(a)) => a.into_iter().filter(|x| x.is_string()).collect(),
            _ => vec![],
        };
        let stats = stat_values(&pc)?;
        let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
        pcs.push(json!({"id": pc.get("id"), "name": pc.get("name"), "max_hp": max_hp, "hp": hp, "max_shock": shock,
            "shock": col_int(&pc, "shock_current"), "conditions": conds, "portrait_url": pc.get("portrait_url").and_then(|v| v.as_str()).unwrap_or(""),
            "res": res, "speed": get("dex") + get("itu")}));
    }
    let mut ents = vec![];
    for e in rows("SELECT * FROM entities WHERE world_id = ?1 AND kind IN ('character', 'creature') ORDER BY name")? {
        let pre = entity_combatant(&e)?;
        ents.push(json!({"id": e.get("id"), "name": e.get("name"), "kind": e.get("kind"), "max_hp": pre["max_hp"], "armor": pre["armor"],
            "speed": pre["init_bonus"], "image_url": e.get("image_url").and_then(|v| v.as_str()).unwrap_or("")}));
    }
    Some((pcs, ents))
}

/// The active combatant and round of a fight (`combat_turns.active_combatant_id`, `round_num`)
pub fn fight_now(db: &Connection, cs_id: i64) -> Option<Option<(Map<String, Value>, Value, Value)>> {
    let Ok(cs) = db.query_row("SELECT * FROM combat_sessions WHERE id = ?1", [cs_id], |r| crate::layout::row_map(r)) else { return Some(None) };
    let round = cs.get("round_num").cloned().unwrap_or(Value::Null);
    let f = Fight::load(cs.clone())?;
    let active = match f.current()? {
        Some(i) => f.combatants[i].get("id").cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    Some(Some((cs, active, round)))
}

/// `combat._full_state(cs)`: everything the GM's tracker holds (None for stored JSON Python reads its own way)
pub fn combat_full_state(cs: &Map<String, Value>) -> Option<Value> {
    let log = match serde_json::from_str::<Value>(cs.get("log_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => Value::Array(a),
        Ok(_) => json!([]),
        Err(_) => return None, // a NaN serde cannot read, or the [] Python falls back to: not worth telling apart
    };
    let f = Fight::load(cs.clone())?;
    let active = match f.current()? {
        Some(i) => f.combatants[i].get("id").cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    let or = |k: &str, d: i64| cs.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(d);
    Some(json!({"combatants": f.combatants, "round_num": or("round_num", 1), "active_idx": or("active_idx", 0), "active_id": active,
        "rev": or("rev", 0), "name": cs.get("name"), "ruleset": cs.get("ruleset").and_then(|v| v.as_str()).unwrap_or(""),
        "turn": Value::Object(f.turn.clone()), "log": log}))
}

/// `combat._player_state(cs)` (`combat_state.player_view`): what a player may know of a fight - enemies as "Enemy A" with a word for
/// their health, a GM-hidden combatant not mentioned (None for values Python reads its own way)
pub fn combat_player_state(cs: &Map<String, Value>) -> Option<Value> {
    let f = Fight::load(cs.clone())?;
    let order: Vec<usize> = if f.fluid { (0..f.combatants.len()).collect() } else { f.order()? };
    let active_id = match f.current()? {
        Some(i) => f.combatants[i].get("id").cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    let acted: Vec<String> = if f.fluid { f.acted() } else { vec![] };
    let picker = if f.fluid { f.turn["picker"].clone() } else { Value::Null };
    let letter = |n: usize| -> String {
        let (mut s, mut n) = (String::new(), n + 1);
        while n > 0 {
            let r = (n - 1) % 26;
            n = (n - 1) / 26;
            s.insert(0, (b'A' + r as u8) as char);
        }
        s
    };
    let (mut rows, mut enemy_n, mut seen_pick, mut shown_active) = (vec![], 0usize, Value::from(""), Value::Null);
    for &i in &order {
        let c = f.combatants[i].as_object()?;
        let id = c.get("id").cloned().unwrap_or(Value::Null);
        if id.is_array() || id.is_object() {
            return None; // `in acted` of an unhashable id: Python's error
        }
        let is_enemy = c.get("source").and_then(|v| v.as_str()) != Some("pc");
        let label = is_enemy.then(|| {
            enemy_n += 1;
            letter(enemy_n - 1)
        });
        let visible = c.get("visible").map_or(true, |v| py_truthy(Some(v)));
        if id == picker && visible && !is_enemy {
            seen_pick = match c.get("name") {
                Some(v) if py_truthy(Some(v)) => v.clone(),
                _ => json!(""),
            };
        }
        if !active_id.is_null() && id == active_id && visible {
            shown_active = active_id.clone();
        }
        if !visible {
            continue;
        }
        let (max_hp, hp) = (cs_int(c.get("max_hp"), 0, 0, i64::MAX).ok()?, cs_int(c.get("hp"), 0, 0, i64::MAX).ok()?);
        let state = if c.get("status").and_then(|v| v.as_str()) == Some("dead") || (max_hp > 0 && hp <= 0) {
            "Down"
        } else if max_hp <= 0 || hp >= max_hp {
            "Unhurt"
        } else if hp * 2 <= max_hp {
            "Bloodied"
        } else {
            "Hurt"
        };
        let is_acted = id.as_str().is_some_and(|s| acted.iter().any(|a| a == s));
        let mut row = Map::new();
        row.insert("id".into(), id.clone());
        row.insert("active".into(), json!(id == active_id));
        row.insert("acted".into(), json!(is_acted));
        row.insert("state".into(), json!(state));
        if is_enemy {
            row.insert("kind".into(), json!("enemy"));
            let name = if py_truthy(c.get("name_known")) { c.get("name").cloned().unwrap_or(Value::Null) } else { json!(format!("Enemy {}", label?)) };
            row.insert("name".into(), name);
        } else {
            row.insert("kind".into(), json!("pc"));
            row.insert("name".into(), c.get("name").cloned().unwrap_or(Value::Null));
            for (k, out) in [("hp", "hp"), ("max_hp", "max_hp"), ("shock", "shock"), ("max_shock", "max_shock")] {
                row.insert(out.into(), c.get(k).cloned().unwrap_or(json!(0)));
            }
            let conds = match c.get("conditions") {
                Some(Value::Array(a)) => Value::Array(a.clone()),
                v if !py_truthy(v) => json!([]),
                _ => return None, // list() of a string or an object: Python's
            };
            row.insert("conditions".into(), conds);
        }
        rows.push(Value::Object(row));
    }
    let or = |k: &str, d: i64| cs.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(d);
    let combatants: Vec<Value> = order.iter().map(|&i| {
        let c = &f.combatants[i];
        json!({"id": c.get("id").cloned().unwrap_or(Value::Null), "initiative": c.get("initiative").cloned().unwrap_or(json!(0))})
    }).collect();
    Some(json!({"rows": rows, "active_id": shown_active, "picker": seen_pick, "round_num": or("round_num", 1), "rev": or("rev", 0),
        "name": cs.get("name"), "ruleset": cs.get("ruleset").and_then(|v| v.as_str()).unwrap_or(""), "fluid": f.fluid,
        "combatants": combatants, "active_idx": or("active_idx", 0)}))
}

// ── the character sheet page, N&D (app/routers/characters.py character_sheet, _derived, _roll_cfg, character_hub.journey_context) ──

/// Python's `float(v)`: Ok(Some(f)) when it reads, Ok(None) for its TypeError / ValueError, Err where it might read text its own way
fn py_float(v: Option<&Value>) -> Result<Option<f64>, ()> {
    Ok(match v {
        None | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => None,
        Some(Value::Bool(b)) => Some(*b as i64 as f64),
        Some(Value::Number(n)) => Some(n.as_f64().ok_or(())?),
        Some(Value::String(t)) => {
            if !t.is_ascii() || t.contains('_') {
                return Err(());
            }
            let w = t.trim_matches(|ch: char| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1f'));
            w.parse::<f64>().ok()
        }
    })
}

/// `int(_num(v, 0))` (an infinity or NaN is Python's error)
fn num_int(v: Option<&Value>) -> Option<i64> {
    match py_float(v).ok()? {
        None => Some(0),
        Some(f) if f.is_finite() && f.abs() < 9e15 => Some(f.trunc() as i64),
        Some(_) => None,
    }
}

/// A JSON list column read by `json.loads(col or "[]")` that must be a list (anything else: Python's)
fn list_col(pc: &Map<String, Value>, col: &str) -> Option<Vec<Value>> {
    let raw = pc.get(col).and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    if crate::config::python_free() {
        // nothing to ask: a hand-made column (a dict, null, text) reads as no entries rather than failing the page
        return Some(match serde_json::from_str::<Value>(raw) {
            Ok(Value::Array(a)) => a,
            _ => vec![],
        });
    }
    match canonical_json(raw)? {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

/// `_derived(pc)`: the N&D numbers the sheet and the roster cards show; None for anything Python's would read its own way (or fail on)
pub(crate) fn derived(pc: &Map<String, Value>) -> Option<Map<String, Value>> {
    let stats = list_col(pc, "stats_json")?;
    let currency = list_col(pc, "currency_json")?;
    let equipment = list_col(pc, "equipment_json")?;
    let feats = list_col(pc, "feats_json")?;
    let attacks = list_col(pc, "attacks_json")?;
    let cyberware = list_col(pc, "cyberware_json")?;
    let conditions = list_col(pc, "conditions_json")?;
    let level = pc.get("level")?.as_i64()?;
    let xp = pc.get("xp")?.as_i64()?;
    if level < 1 {
        return None; // XP_THRESHOLDS[level - 1] with a negative index: Python's
    }
    let lvl = level.min(20);
    let xp_lo = XP_THRESHOLDS[(lvl - 1) as usize];
    let xp_hi = (lvl < 20).then(|| XP_THRESHOLDS[lvl as usize]);
    let xp_pct = match xp_hi {
        Some(hi) if hi > xp_lo => (100.0f64).min(((xp - xp_lo).max(0) as f64 * 100.0 / (hi - xp_lo) as f64).trunc()) as i64,
        _ => 100,
    };
    // total_weight: sum(_num(weight, 0) * _num(qty, 1)) - an int while nothing reads as a float
    let (mut tw, mut tw_float) = (0.0f64, false);
    for it in equipment.iter().filter_map(|i| i.as_object()) {
        let (w, q) = (py_float(it.get("weight")).ok()?, py_float(it.get("qty")).ok()?);
        tw += w.unwrap_or(0.0) * q.unwrap_or(1.0);
        tw_float |= w.is_some() || q.is_some();
    }
    let mut stat_val: Vec<(String, i64)> = vec![];
    for s in stats.iter().filter_map(|s| s.as_object()) {
        let id = match s.get("id") {
            Some(Value::String(t)) if !t.is_empty() => t.clone(),
            v if !py_truthy(v) => continue,
            Some(Value::Array(_)) | Some(Value::Object(_)) => return None,
            _ => continue, // a number id is never "str" / "dex" ...
        };
        let v = num_int(s.get("value"))?;
        stat_val.retain(|(k, _)| *k != id);
        stat_val.push((id, v));
    }
    let sv = |k: &str| stat_val.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
    let phys = sv("str") + sv("dex") + sv("bod") + sv("per");
    let ment = sv("wil") + sv("int") + sv("cha") + sv("itu");
    let max_hp = pc.get("max_hp")?.as_i64()?;
    let hp_max = if max_hp > 0 { max_hp } else { phys + 10 };
    let shock_stored = col_int(pc, "shock_max");
    let shock_max = if shock_stored > 0 { shock_stored } else { ment };
    let mut ca_used = 0.0f64;
    for c in cyberware.iter().filter_map(|c| c.as_object()) {
        ca_used += py_float(c.get("ca_cost")).ok()?.unwrap_or(0.0);
    }
    if !ca_used.is_finite() {
        return None;
    }
    let text = |k: &str| pc.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut ctx = Map::new();
    ctx.insert("stats".into(), Value::Array(stats.clone()));
    ctx.insert("currency".into(), Value::Array(currency));
    ctx.insert("secondary".into(), json!({"name": "Shock", "max": shock_max, "current": col_int(pc, "shock_current")}));
    ctx.insert("xp_lo".into(), json!(xp_lo));
    ctx.insert("xp_hi".into(), json!(xp_hi));
    ctx.insert("xp_pct".into(), json!(xp_pct));
    ctx.insert("equipment".into(), Value::Array(equipment.clone()));
    ctx.insert("feats".into(), Value::Array(feats));
    ctx.insert("attacks".into(), Value::Array(attacks));
    ctx.insert("total_weight".into(), if tw_float { json!(tw) } else { json!(0) });
    ctx.insert("cyberware".into(), Value::Array(cyberware));
    ctx.insert("ca_used".into(), json!(ca_used.trunc() as i64));
    ctx.insert("conditions".into(), Value::Array(conditions));
    ctx.insert("phys".into(), json!(phys));
    ctx.insert("ment".into(), json!(ment));
    ctx.insert("hp_max_derived".into(), json!(phys + 10));
    ctx.insert("hp_max".into(), json!(hp_max));
    ctx.insert("shock_max_derived".into(), json!(ment));
    ctx.insert("ca_derived".into(), json!(sv("wil") + sv("bod")));
    ctx.insert("speed_derived".into(), json!(sv("dex") + sv("itu")));
    ctx.insert("shock_max".into(), json!(shock_max));
    ctx.insert("shock_current".into(), json!(col_int(pc, "shock_current")));
    ctx.insert("pp_current".into(), json!(col_int(pc, "pp_current")));
    ctx.insert("mp_current".into(), json!(col_int(pc, "mp_current")));
    ctx.insert("minor_edge".into(), json!(text("minor_edge")));
    ctx.insert("major_edge".into(), json!(text("major_edge")));
    Some(ctx)
}

/// The context of `characters/sheet.html` for an N&D character without a sheet template, viewed by someone who may see it; None for
/// anything Python's own page would read its own way
pub fn character_sheet_ctx(db: &Connection, p: &crate::layout::PageCtx, pc: &Map<String, Value>) -> Option<Map<String, Value>> {
    let tpl = crate::sheets::pc_template(db, pc)?;
    let pid = pc.get("id")?.as_i64()?;
    let wid = pc.get("world_id")?.as_i64()?;
    let owner = pc.get("owner_user_id").and_then(|v| v.as_i64());
    let can_manage = p.is_gm || owner == Some(p.user_id);
    if !can_manage {
        // _can_view_character: a member of the character's world, the GM letting players see the party, an owned character
        let see: Option<i64> = db.query_row("SELECT players_see_party FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
        if see.unwrap_or(0) == 0 || owner.is_none() {
            return None;
        }
    }
    if let Some(t) = tpl.as_ref().filter(|t| t.custom()) {
        return character_custom_sheet_ctx(db, p, pc, t, can_manage);
    }
    let mut ctx = derived(pc)?;
    ctx.insert("pc".into(), Value::Object(pc.clone()));
    let level = pc.get("level")?.as_i64()?;
    let xp = pc.get("xp")?.as_i64()?;
    let equipment = ctx.get("equipment")?.as_array()?.clone();
    let stats = ctx.get("stats")?.as_array()?.clone();
    ctx.insert("chosen_template".into(), tpl.as_ref().map_or(Value::Null, |t| Value::Object(t.row.clone())));
    ctx.insert("tpl_fields".into(), match &tpl { Some(t) => Value::Array(t.enrich_fields()?), None => json!([]) });
    let cf_raw = pc.get("custom_fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}");
    ctx.insert("custom_fields".into(), canonical_json(cf_raw)?);
    ctx.insert("condition_presets".into(), match &tpl { Some(t) => t.conditions(), None => json!(["Burn", "Freeze", "Toxin", "Bleeding", "Blind", "Yellow", "Charm", "Daze", "Stunned"]) });
    ctx.insert("can_manage".into(), json!(can_manage));
    let data = nd_render::app::data();
    ctx.insert("equipment_catalog".into(), data.get("catalog_equipment")?.clone());
    ctx.insert("feats_catalog".into(), data.get("catalog_feats")?.clone());
    sheet_people_ctx(db, p, pid, wid, &mut ctx)?;
    let native = pc_maxima(db, pc)?.4;
    ctx.insert("levelup_ready".into(), json!(level < 20 && native && xp >= XP_THRESHOLDS[level.min(19) as usize]));
    ctx.insert("carry".into(), carry_info(db, pc, &equipment)?);
    // _roll_cfg (the owner's or the GM's roll sheet: Stat + d10)
    let roll = if can_manage && !native {
        match &tpl {
            Some(t) => t.pool_roll(pc, &crate::sheets::custom_fields(pc)?)?,
            None => Value::Null,
        }
    } else if can_manage {
        let names = [("str", "Strength"), ("dex", "Dexterity"), ("bod", "Body"), ("per", "Perception"), ("wil", "Willpower"), ("int", "Intellect"), ("cha", "Charisma"), ("itu", "Intuition")];
        let mut by_id: Vec<(String, i64)> = vec![];
        for x in stats.iter().filter_map(|x| x.as_object()) {
            let id = match x.get("id") {
                Some(Value::String(t)) => t.clone(),
                None | Some(Value::Null) => "None".into(),
                _ => return None,
            };
            let v = num_int(x.get("value"))?;
            by_id.retain(|(k, _)| *k != id);
            by_id.push((id, v));
        }
        let list: Vec<Value> = names.iter().map(|(k, label)| json!({"id": k, "label": label,
            "value": by_id.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v), "pool": if ["str", "dex", "bod", "per"].contains(k) { "pp" } else { "mp" }})).collect();
        json!({"mode": "stat", "pc_id": pid, "pc_name": pc.get("name"), "stats": list})
    } else {
        Value::Null
    };
    ctx.insert("roll_cfg".into(), roll);
    sheet_hub_ctx(db, p, pc, &mut ctx)?;
    Some(ctx)
}

/// The player hub's part of a character page (`journey_context`): the owner's, or a GM looking in
fn sheet_hub_ctx(db: &Connection, p: &crate::layout::PageCtx, pc: &Map<String, Value>, ctx: &mut Map<String, Value>) -> Option<()> {
    let pid = pc.get("id")?.as_i64()?;
    let wid = pc.get("world_id")?.as_i64()?;
    let owner = pc.get("owner_user_id").and_then(|v| v.as_i64());
    let rows = |sql: &str, params: &[i64]| -> Option<Vec<Value>> {
        let mut st = db.prepare_cached(sql).ok()?;
        let r = st.query_map(rusqlite::params_from_iter(params.iter()), |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        Some(r.into_iter().map(Value::Object).collect())
    };
    // the player hub (the owner's, or a GM looking in)
    let hub_mode = if owner == Some(p.user_id) { Some("owner") } else if p.is_gm { Some("gm") } else { None };
    ctx.insert("hub_enabled".into(), json!(hub_mode.is_some()));
    ctx.insert("hub_mode".into(), json!(hub_mode));
    let owner_name = match (hub_mode, owner) {
        (Some("gm"), Some(o)) => db.query_row("SELECT display_name, email FROM users WHERE id = ?1", [o], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)))
            .ok().map(|(n, e)| json!(n.filter(|t| !t.is_empty()).or(e))).unwrap_or(Value::Null),
        _ => Value::Null,
    };
    ctx.insert("hub_owner_name".into(), owner_name);
    let (mut hub_party, mut hub_loot, mut hub_roster, mut hub_ledger, mut hub_sessions) = (Value::Null, vec![], vec![], vec![], vec![]);
    if hub_mode.is_some() {
        // journey_context: the first party (by name) that lists the character
        let parties = rows("SELECT * FROM parties WHERE world_id = ?1 ORDER BY name", &[wid])?;
        let mut first = None;
        for party in parties {
            let ids = member_ids(party.get("member_pc_ids_json"))?;
            if ids.contains(&pid) {
                first = Some((party, ids));
                break;
            }
        }
        if let Some((party, ids)) = first {
            let po = party.as_object()?;
            let members: Vec<Map<String, Value>> = if ids.is_empty() { vec![] } else {
                let marks: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
                rows(&format!("SELECT * FROM player_characters WHERE id IN ({}) AND world_id = ?1", marks.join(",")), &[wid])?.into_iter().filter_map(|v| match v { Value::Object(o) => Some(o), _ => None }).collect()
            };
            let name_of = |id: i64| members.iter().find(|m| m.get("id").and_then(|v| v.as_i64()) == Some(id)).and_then(|m| m.get("name").cloned());
            for it in load_loot(po)? {
                let cl: Vec<i64> = it["claimed_by"].as_array()?.iter().filter_map(|x| x.as_i64()).collect();
                hub_loot.push(json!({"lid": it["lid"], "name": it["name"], "qty": it["qty"], "notes": it["notes"], "claimed": !cl.is_empty(), "mine": cl.contains(&pid),
                    "claimers": cl.iter().filter_map(|c| name_of(*c)).collect::<Vec<_>>()}));
            }
            let others: Vec<Map<String, Value>> = members.iter().filter(|m| m.get("id").and_then(|v| v.as_i64()) != Some(pid)).cloned().collect();
            for v in member_vitals(db, &others, Some(4))? {
                let by = others.iter().find(|m| m.get("id") == v.get("id"))?;
                let line: Vec<String> = ["race", "char_class"].iter().filter_map(|k| by.get(*k).and_then(|x| x.as_str()).filter(|t| !t.is_empty()).map(str::to_string)).collect();
                hub_roster.push(json!({"id": v["id"], "name": v["name"], "native": v["native"], "level": v["level"], "line": line.join(" · "),
                    "hp": if py_truthy(Some(&v["hp"])) { v["hp"].clone() } else { json!(0) }, "max_hp": v["max_hp"], "hp_label": v["hp_label"],
                    "down": v["down"], "conditions": v["conditions"]}));
            }
            let raw = po.get("xp_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
            match serde_json::from_str::<Value>(raw) {
                Ok(Value::Array(a)) => hub_ledger = a.into_iter().rev().take(5).collect(),
                Ok(_) => return None,
                Err(_) => {}
            }
            let sees = p.is_gm || match p.world.as_ref() {
                Some(w) => nd_perm::sections::section_level(false, p.role.as_deref(), w.get("section_access_json").and_then(|v| v.as_str()), w.get("custom_kinds_json").and_then(|v| v.as_str()), "session_log")? != "none",
                None => false,
            };
            if sees {
                hub_sessions = rows("SELECT * FROM game_sessions WHERE party_id = ?1 ORDER BY session_num DESC LIMIT 5", &[po.get("id")?.as_i64()?])?;
            }
            hub_party = party;
        }
    }
    ctx.insert("hub_party".into(), hub_party);
    ctx.insert("hub_loot".into(), Value::Array(hub_loot));
    ctx.insert("hub_roster".into(), Value::Array(hub_roster));
    ctx.insert("hub_xp_ledger".into(), Value::Array(hub_ledger));
    ctx.insert("hub_sessions".into(), Value::Array(hub_sessions));
    Some(())
}

/// The context of `characters/custom_sheet.html`: a character on a custom sheet system (its sections grouped into pages, its pool dice)
fn character_custom_sheet_ctx(db: &Connection, p: &crate::layout::PageCtx, pc: &Map<String, Value>, t: &crate::sheets::Tpl, can_manage: bool) -> Option<Map<String, Value>> {
    let pid = pc.get("id")?.as_i64()?;
    let wid = pc.get("world_id")?.as_i64()?;
    let conds = match serde_json::from_str::<Value>(pc.get("conditions_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(v) => json!(clean_conditions(&v)?),
        Err(_) => json!([]),
    };
    let fields = t.enrich_fields()?;
    // _group_by_section of the fields without binds: (section, fields) in first-seen order
    let mut sections: Vec<(String, Vec<Value>)> = vec![];
    for f in fields.iter().filter(|f| !py_truthy(f.get("binds"))) {
        let sec = match f.get("section") {
            Some(Value::String(t)) if !t.is_empty() => t.clone(),
            v if !py_truthy(v) => "Custom".to_string(),
            _ => return None,
        };
        match sections.iter_mut().find(|(n, _)| *n == sec) {
            Some((_, list)) => list.push(f.clone()),
            None => sections.push((sec, vec![f.clone()])),
        }
    }
    let names: Vec<String> = sections.iter().map(|(n, _)| n.clone()).collect();
    let cf_raw = pc.get("custom_fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}");
    let cf_value = canonical_json(cf_raw)?;
    let cf = match &cf_value { Value::Object(o) => o.clone(), _ => Map::new() };
    let mut ctx = Map::new();
    ctx.insert("pc".into(), Value::Object(pc.clone()));
    ctx.insert("can_manage".into(), json!(can_manage));
    ctx.insert("conditions".into(), conds);
    ctx.insert("condition_presets".into(), t.conditions());
    ctx.insert("chosen_template".into(), Value::Object(t.row.clone()));
    ctx.insert("sections".into(), Value::Array(sections.into_iter().map(|(n, f)| json!([n, f])).collect()));
    ctx.insert("sheet_pages".into(), t.sheet_pages(&names)?);
    ctx.insert("tpl_fields".into(), Value::Array(fields));
    ctx.insert("custom_fields".into(), cf_value);
    sheet_people_ctx(db, p, pid, wid, &mut ctx)?;
    pc.get("level")?.as_i64()?;
    ctx.insert("levelup_ready".into(), json!(false)); // levels and XP thresholds are N&D rules
    ctx.insert("roll_cfg".into(), if can_manage { t.pool_roll(pc, &cf)? } else { Value::Null });
    sheet_hub_ctx(db, p, pc, &mut ctx)?;
    Some(ctx)
}

/// The GM's owner picker (`_assignable_members`) and the linked fillable sheets
fn sheet_people_ctx(db: &Connection, p: &crate::layout::PageCtx, pid: i64, wid: i64, ctx: &mut Map<String, Value>) -> Option<()> {
    let rows = |sql: &str, params: &[i64]| -> Option<Vec<Value>> {
        let mut st = db.prepare_cached(sql).ok()?;
        let r = st.query_map(rusqlite::params_from_iter(params.iter()), |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        Some(r.into_iter().map(Value::Object).collect())
    };
    let members = if p.is_gm {
        rows("SELECT u.* FROM users u JOIN world_memberships m ON m.user_id = u.id WHERE m.world_id = ?1 AND u.is_gm = 0 ORDER BY u.display_name", &[wid])?
    } else {
        vec![]
    };
    ctx.insert("world_members".into(), Value::Array(members));
    ctx.insert("linked_sheets".into(), Value::Array(rows("SELECT * FROM character_sheets WHERE player_character_id = ?1", &[pid])?));
    Some(())
}

/// `schematic_payload.strict_view`: the View when strict secrecy is on (newly explored squares recorded), Some(None) when it is off
pub fn strict_view(db: &Connection, sc: &Map<String, Value>) -> Option<Option<crate::strict::View>> {
    let fog = clean_fog(sc_load(sc, "fog_json", false)?.as_object()?)?;
    if !(fog["enabled"] == json!(true) && fog["strict"] == json!(true)) {
        return Some(None);
    }
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    let elements = match canonical_json(raw)? {
        Value::Array(a) => a,
        _ => vec![],
    };
    let (view, record) = crate::strict::compute(sc, &elements, &fog)?;
    if let Some(rec) = record {
        let _ = db.execute("UPDATE main.schematics SET explored_json = ?1 WHERE id = ?2", rusqlite::params![rec, sc.get("id")?.as_i64()?]);
    }
    Some(Some(view))
}
/// A pre-rendered body with a content type and the gateway's header (downloads Python's StreamingResponse sends)
pub fn json_response_raw(body: &str, content_type: &str) -> Option<Response<Body>> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header("x-nd-served-by", "gateway")
        .body(Body::from(body.to_string()))
        .ok()
}

/// `adv_options` for the read routes (apis.rs)
pub fn adv_options_pub(c: &Ctx, pc: &Map<String, Value>) -> Option<Value> {
    adv_options(c, pc)
}

/// `ability_cards` for the read routes (apis.rs)
pub fn ability_cards_pub(c: &Ctx, pc: &Map<String, Value>) -> Option<Vec<Value>> {
    ability_cards(c, pc)
}

/// `session_media.viewer_media(db, gs, is_gm)`: everything of the session the viewer may see (the player side, is_gm=false,
/// is what the keepsakes tab keeps from)
pub(crate) fn viewer_media(db: &Connection, gs: &Map<String, Value>, gm: bool) -> Option<Value> {
    let wid = gs.get("world_id")?.as_i64()?;
    let visible = |r: &Map<String, Value>| gm || r.get("visible_to_players").and_then(|v| v.as_i64()).unwrap_or(0) != 0;
    let mut audio = vec![];
    for cid in sm_clip_ids(gs)? {
        if let Some(c) = row(db, "SELECT * FROM audio_clips WHERE id = ?1", cid).filter(|c| c.get("world_id").and_then(|v| v.as_i64()) == Some(wid)) {
            if visible(&c) {
                audio.push(sm_audio_dict(&c));
            }
        }
    }
    let mut videos = vec![];
    let mut images = vec![];
    for it in sm_items(gs)? {
        match it.get("kind").and_then(|k| k.as_str()) {
            Some("video") => {
                let cid = it.get("clip_id")?.as_i64()?;
                if let Some(c) = row(db, "SELECT * FROM video_clips WHERE id = ?1", cid).filter(|c| c.get("world_id").and_then(|v| v.as_i64()) == Some(wid)) {
                    if visible(&c) {
                        videos.push(sm_video_dict(&c, it.get("uid")?.as_str()?));
                    }
                }
            }
            Some("image") if gm || it.get("visible") == Some(&json!(true)) => {
                images.push(json!({"uid": it.get("uid"), "url": it.get("url"), "caption": it.get("caption"),
                    "visible_to_players": it.get("visible") == Some(&json!(true)), "own": it.get("own") == Some(&json!(true))}));
            }
            _ => {}
        }
    }
    Some(json!({"audio": audio, "videos": videos, "images": images}))
}

// ── AI attachments: the background audio-job routes (app/routers/ai.py) ───────────────────────────────────────

/// `_require_ask_ai_access`: a GM always may; a player only when their active world opted into either AI surface
fn require_ask_ai(c: &Ctx) -> Option<()> {
    if c.p.is_gm {
        return Some(());
    }
    let w = c.p.world.as_ref()?;
    let flag = |k: &str| w.get(k).and_then(|v| v.as_i64()).unwrap_or(0) != 0;
    if flag("players_can_ask_ai") || flag("players_can_use_ai_chat") {
        return Some(());
    }
    None
}

/// `_job_to_dict` for an attachment job
fn attach_job_dict(j: &Map<String, Value>) -> Value {
    json!({
        "id": j.get("id"), "purpose": j.get("purpose"), "filename": j.get("filename"),
        "status": j.get("status"), "error": j.get("error"),
        "transcript": j.get("transcript"), "attachment_url": j.get("attachment_url"),
        "created_at": crate::edits::py_isoformat_pub(j.get("created_at")),
        "updated_at": crate::edits::py_isoformat_pub(j.get("updated_at")),
    })
}

const ATTACH_IMAGE_EXTS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];
const ATTACH_DOC_EXTS: [&str; 4] = [".txt", ".md", ".markdown", ".pdf"];

/// `_attachment_kind(ext)`
fn attachment_kind(ext: &str) -> Option<&'static str> {
    if ATTACH_IMAGE_EXTS.contains(&ext) { Some("image") } else if ATTACH_DOC_EXTS.contains(&ext) { Some("document") } else if ATTACH_AUDIO_EXTS.contains(&ext) { Some("audio") } else { None }
}

/// `_effective_ai_attachment_bytes(db, kind)`: audio the saved/env audio cap, anything else MAX_AI_ATTACHMENT_BYTES (25 MB)
fn attach_cap(c: &Ctx, kind: &str) -> Option<i64> {
    if kind == "audio" { attach_audio_cap(c) } else { env_bytes("MAX_AI_ATTACHMENT_BYTES", 25 * 1024 * 1024) }
}

/// Whether a Studio API key is set (Settings, else the environment): with one, audio is transcribed by Studio - Python's
fn studio_key_set(c: &Ctx) -> bool {
    let saved: Option<String> = c.db.query_row("SELECT llm_api_key FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get::<_, Option<String>>(0)).ok().flatten();
    saved.filter(|k| !k.is_empty()).is_some() || std::env::var("UNSLOTH_API_KEY").map_or(false, |k| !k.is_empty())
}

/// `_finish_attachment_upload`: what the picker gets back. A PDF (pypdf; the gateway reads it only without Python) and an audio file with a Studio key (transcription) are Python's.
fn attach_finish(c: &Ctx, dest: &std::path::Path, ext: &str, kind: &str, original: &str) -> Option<Response<Body>> {
    let text = match kind {
        "document" => {
            if ext == ".pdf" {
                // pypdf's text (empty when it fails, as `_extract_document_text` returns): only without Python
                crate::pdftext::extract(&std::fs::read(dest).ok()?, None)?.unwrap_or_default()
            } else {
                // read_text(encoding="utf-8", errors="replace") in text mode: newlines translated to \n
                String::from_utf8_lossy(&std::fs::read(dest).ok()?).replace("\r\n", "\n").replace('\r', "\n")
            }
        }
        "audio" => {
            if studio_key_set(c) {
                return None;
            }
            String::new()
        }
        _ => String::new(),
    };
    let url = format!("/uploads/ai_attachments/{}", dest.file_name()?.to_string_lossy());
    json_response(&json!({"kind": kind, "url": url, "name": original, "text": text}))
}

/// `POST /api/ai/attachments/upload`
fn attach_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let (name, len) = { let part = one_file(c, "file")?; (part.filename.clone(), part.len as i64) };
    if name.is_empty() {
        return None; // the 400 "No file uploaded": Python's
    }
    let ext = py_suffix_lower(&name)?;
    let kind = attachment_kind(&ext)?; // the 400 with the allowed list: Python's
    if len > attach_cap(c, kind)? {
        return None;
    }
    let target = uploads_root(c)?.join("ai_attachments");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&name, &ext)?);
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    attach_finish(c, &dest, &ext, kind, &name)
}

/// `POST /api/ai/attachments/upload/chunk`
fn attach_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let cap = attach_audio_cap(c)?;
    save_chunk_in(c, "ai_attachments", cap)
}

/// `POST /api/ai/attachments/upload/complete`
fn attach_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let name = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let ext = py_suffix_lower(&name)?;
    let kind = attachment_kind(&ext)?;
    let (dir, parts, size) = chunk_parts(c, "ai_attachments", &id, total)?;
    if size as i64 > attach_cap(c, kind)? {
        return None;
    }
    let target = uploads_root(c)?.join("ai_attachments");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&name, &ext)?);
    c.created.push(dest.clone());
    reassemble(&parts, &dest)?;
    let answer = attach_finish(c, &dest, &ext, kind, &name)?;
    c.removals.push(dir);
    Some(answer)
}

/// `POST /api/ai/attachments/audio-jobs` (app/routers/ai.py `ai_attachment_audio_job_create`): store the recording and
/// start a durable transcription job (the transcribe-only path: no summarization afterwards)
pub(crate) fn attach_audio_job_create(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let id = attach_audio_job_plan(c, AttachSource::Body)?;
    crate::ai::start_audio_job_pub(id);
    json_response(&json!({"job_id": id}))
}

/// where an attachment audio job's bytes come from: the request's own file part, or the chunks .../chunk assembled
enum AttachSource { Body, Chunks }

/// The shared front of the audio-job routes: the ask-AI gate, the world, the file (or the reassembled chunks), the
/// stored recording and the pending job row - the plan's id lands in `plan_job_id`
fn attach_audio_job_plan(c: &mut Ctx, src: AttachSource) -> Option<i64> {
    require_ask_ai(c)?;
    let wid = c.world_id()?;
    let filename = match src {
        AttachSource::Body => {
            let part = one_file(c, "file")?;
            let name = part.filename.clone();
            if name.is_empty() {
                return None; // the 400 "No file uploaded": Python's
            }
            name
        }
        // .../complete reassembles the parts uploaded earlier: its own form carries the name, not a file part
        AttachSource::Chunks => {
            let f = c.form()?;
            let name = f.get("filename")?.to_string();
            if name.is_empty() {
                return None; // the 400 "No filename given": Python's
            }
            name
        }
    };
    let ext = py_suffix_lower(&filename)?;
    if !ATTACH_AUDIO_EXTS.contains(&ext.as_str()) {
        return None; // the 400 with the allowed list: Python's
    }
    let uploads = uploads_root(c)?;
    let target = uploads.join("ai_attachments");
    std::fs::create_dir_all(&target).ok()?;
    let (dest, size) = match src {
        AttachSource::Body => {
            let (len, cap) = { let part = one_file(c, "file")?; (part.len, attach_audio_cap(c)?) };
            if len as i64 > cap {
                return None; // the 413: Python's
            }
            let name = unique_upload_filename(&filename, &ext)?;
            let dest = target.join(&name);
            c.created.push(dest.clone());
            let part = one_file(c, "file")?;
            c.upload.as_ref()?.copy_part(part, &dest)?;
            (dest, len as i64)
        }
        AttachSource::Chunks => {
            let f = c.form()?;
            let upload_id = f.get("upload_id")?.clone();
            let total = crate::form::py_int(f.get("total_chunks")?)?;
            let cap = attach_audio_cap(c)?;
            let dir = uploads.join("ai_attachments").join("_chunks").join(upload_id);
            let parts: Vec<std::path::PathBuf> = (0..total).map(|i| dir.join(format!("{i:06}.part"))).collect();
            let mut size = 0i64;
            for part in &parts {
                size += std::fs::metadata(part).ok().filter(|m| m.is_file())?.len() as i64;
            }
            if size > cap || upload_id.is_empty()
                || !upload_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || upload_id.len() > 64 || !(1..=2001).contains(&total) {
                return None;
            }
            let name = unique_upload_filename(&filename, &ext)?;
            let dest = target.join(&name);
            c.created.push(dest.clone());
            let mut out = std::fs::File::create(&dest).ok()?;
            for part in &parts {
                std::io::copy(&mut std::fs::File::open(part).ok()?, &mut out).ok()?;
            }
            c.removals.push(dir);
            (dest, size)
        }
    };
    let _ = size;
    let url = format!("/uploads/ai_attachments/{}", dest.file_name()?.to_string_lossy());
    let id = orm::insert(&c.db, "audio_jobs", &[
        ("world_id", Sql::Integer(wid)),
        ("purpose", Sql::Text("attachment".into())),
        ("filename", Sql::Text(filename)),
        ("status", Sql::Text("pending".into())),
        ("created_by_user_id", Sql::Integer(c.p.user_id)),
        ("audio_path", Sql::Text(dest.to_string_lossy().to_string())),
        ("delete_after", Sql::Integer(0)),
        ("attachment_url", Sql::Text(url)),
    ])?;
    Some(id)
}

const ATTACH_AUDIO_EXTS: [&str; 9] = [".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];

/// `_effective_ai_attachment_bytes(db, "audio")`: the saved AppSettings.max_ai_attachment_mb, else the env default
fn attach_audio_cap(c: &Ctx) -> Option<i64> {
    let saved: Option<i64> = c.db.query_row("SELECT max_ai_attachment_mb FROM app_settings LIMIT 1", [], |r| r.get(0)).ok()?;
    match saved.filter(|v| *v > 0) {
        Some(mb) => Some(mb * 1024 * 1024),
        None => env_bytes("MAX_AUDIO_UPLOAD_BYTES", 3 * 1024 * 1024 * 1024),
    }
}

/// `POST /api/ai/attachments/audio-jobs/chunk`: one part of a large recording, capped like the whole file
pub(crate) fn attach_audio_job_chunk(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let f = c.form()?;
    let upload_id = f.get("upload_id")?.to_string();
    let chunk = crate::form::py_int(f.get("chunk_index")?)?;
    if upload_id.is_empty() || upload_id.len() > 64 || !upload_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') || !(0..=2000).contains(&chunk) {
        return None;
    }
    let (fname, flen) = { let part = one_file(c, "file")?; (part.filename.clone(), part.len) };
    if fname.is_empty() {
        return None;
    }
    let cap = attach_audio_cap(c)?;
    if flen as i64 > cap {
        return None;
    }
    let dir = uploads_root(c)?.join("ai_attachments").join("_chunks").join(&upload_id);
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{chunk:06}.part"));
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    json_response(&json!({"ok": true}))
}

/// `POST /api/sessions/ai/audio-jobs/chunk` (app/routers/sessions.py): one part of a session recording the GM dropped into Sessions; `/complete` reassembles them
pub(crate) fn session_audio_job_chunk(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !(c.p.is_gm || c.can_edit_section("sessions")?) {
        return None;
    }
    let f = c.form()?;
    let upload_id = f.get("upload_id")?.to_string();
    let chunk = crate::form::py_int(f.get("chunk_index")?)?;
    if upload_id.is_empty() || upload_id.len() > 64 || !upload_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') || !(0..=2000).contains(&chunk) {
        return None;
    }
    let (fname, flen) = { let part = one_file(c, "file")?; (part.filename.clone(), part.len) };
    if fname.is_empty() {
        return None;
    }
    let cap = match std::env::var("MAX_SESSION_AUDIO_BYTES") {
        Ok(v) => py_int_text(&v).ok()?,
        Err(_) => env_bytes("MAX_AUDIO_UPLOAD_BYTES", 3 * 1024 * 1024 * 1024)?,
    };
    if flen as i64 > cap {
        return None;
    }
    let dir = uploads_root(c)?.join("session_audio").join("_chunks").join(&upload_id);
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{chunk:06}.part"));
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    json_response(&json!({"ok": true}))
}

/// `POST /api/ai/attachments/audio-jobs/complete`: reassemble the parts and start the job
pub(crate) fn attach_audio_job_complete(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let id = attach_audio_job_plan(c, AttachSource::Chunks)?;
    crate::ai::start_audio_job_pub(id);
    json_response(&json!({"job_id": id}))
}

/// `GET /api/ai/attachments/audio-jobs/<id>` (app/routers/ai.py): one job of the active world - a player's own only
pub(crate) fn attach_audio_job_status(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let wid = c.world_id()?;
    let sql = if c.p.is_gm {
        "SELECT * FROM audio_jobs WHERE id = ?1 AND world_id = ?2 AND purpose = 'attachment'"
    } else {
        "SELECT * FROM audio_jobs WHERE id = ?1 AND world_id = ?2 AND purpose = 'attachment' AND created_by_user_id = ?3"
    };
    let mut st = c.db.prepare_cached(sql).ok()?;
    let j: Option<Map<String, Value>> = if c.p.is_gm {
        st.query_row(rusqlite::params![ids[0], wid], |r| crate::layout::row_map(r)).ok()
    } else {
        st.query_row(rusqlite::params![ids[0], wid, c.p.user_id], |r| crate::layout::row_map(r)).ok()
    };
    let Some(j) = j else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Not Found")) };
    json_response(&attach_job_dict(&j))
}

/// `GET /api/ai/attachments/audio-jobs`: the recent attachment jobs of the active world (a player's own only)
pub(crate) fn attach_audio_job_list(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let wid = c.world_id()?;
    let sql = if c.p.is_gm {
        "SELECT * FROM audio_jobs WHERE world_id = ?1 AND purpose = 'attachment' ORDER BY created_at DESC, id DESC LIMIT 20"
    } else {
        "SELECT * FROM audio_jobs WHERE world_id = ?1 AND purpose = 'attachment' AND created_by_user_id = ?2 ORDER BY created_at DESC, id DESC LIMIT 20"
    };
    let mut st = c.db.prepare_cached(sql).ok()?;
    let jobs: Vec<Map<String, Value>> = if c.p.is_gm {
        st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?
    } else {
        st.query_map(rusqlite::params![wid, c.p.user_id], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?
    };
    json_response(&Value::Array(jobs.iter().map(attach_job_dict).collect()))
}

/// `GET /api/ai/attachments/audio-jobs` (the recent-jobs list) routed through the Ctx machinery
fn attach_list_get(c: &mut Ctx, _slug: &str) -> Option<Response<Body>> {
    attach_audio_job_list(c, &[])
}

/// `GET /api/ai/attachments/audio-jobs/<id>` through the Ctx machinery (the id carried in the slug slot)
fn attach_status_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let id: i64 = slug.parse().ok()?;
    attach_audio_job_status(c, &[id])
}

/// `POST /maps/schematic/new` (app/main.py `schematic_new`): a fresh canvas - the name's slug (uniquified -2, -3, ...),
/// the canvas bounds 100..=20000, the row inserted, a redirect to the editor. Player-safe; the Form coercions (an int
/// field given text, a missing required name) are Python's 422s - forwarded
fn schematic_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    let name = f.get("name")?.to_string();
    let description = f.get("description").unwrap_or("").to_string();
    let py_int_form = |v: Option<&str>, default: i64| -> Option<i64> {
        match v {
            None => Some(default),
            Some(t) => {
                if t.is_empty() { return None; } // FastAPI's Form: "" for int is its 422
                crate::form::py_int(t)
            }
        }
    };
    let width = py_int_form(f.get("canvas_width"), 2000)?;
    let height = py_int_form(f.get("canvas_height"), 1500)?;
    let bg = f.get("canvas_bg").unwrap_or("dark").to_string();
    if bg.chars().any(|ch| !ch.is_ascii()) {
        return None;
    }
    // a name in another script is transliterated for the URL slug; one with no ASCII form (CJK, Arabic) gets "schematic"
    let slug = py_slug(&crate::textfold::ascii_fold(&name), 256)?;
    let slug = if slug.is_empty() { "schematic".to_string() } else { slug };
    if !(100..=20000).contains(&width) || !(100..=20000).contains(&height) {
        return None; // the 400 "Canvas width/height must be between 100 and 20000": Python's
    }
    let mut unique = slug.clone();
    let mut i = 2;
    loop {
        let taken: bool = c.db.query_row("SELECT 1 FROM schematics WHERE slug = ?1", [&unique], |r| r.get::<_, i64>(0)).map(|_| true).unwrap_or(false);
        if !taken {
            break;
        }
        unique = format!("{slug}-{i}");
        i += 1;
    }
    let id = orm::insert(&c.db, "schematics", &[
        ("world_id", Sql::Integer(wid)),
        ("name", s(&name)),
        ("slug", s(&unique)),
        ("description", if description.is_empty() { Sql::Null } else { s(&description) }),
        ("is_html", Sql::Integer(0)),
        ("canvas_width", Sql::Integer(width)),
        ("canvas_height", Sql::Integer(height)),
        ("canvas_bg", s(&bg)),
        ("elements_json", s("[]")),
        ("folder", { let fo = crate::map_folders::norm(f.get("folder").unwrap_or("")); if fo.is_empty() { Sql::Null } else { s(&fo) } }),
    ])?;
    let _ = id;
    redirect(&format!("/maps/schematic/{unique}"))
}

/// `POST /worlds/<id>/import` (app/main.py `world_import`): a world JSON export's entities restored - the embedded
/// data-URI image written back under a fresh uploads name, each entity upserted by (name, kind) with EVERY field set
/// outright (a restore reproduces the backup exactly), the redirect counting created and updated.
fn world_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = ids[0];
    // the world row itself (any world - this is a GM restore route, no active-world scoping)
    let Some(w) = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", wid) else {
        return Some(crate::idpages::refusal(404));
    };
    let slug = w.get("slug").and_then(|v| v.as_str())?.to_string();
    if !slug.is_ascii() {
        return None; // the redirect's percent-encoding of a non-ASCII slug: Python's
    }
    let part = one_file(c, "file")?;
    if part.filename.is_empty() {
        return None; // FastAPI's 422 for a missing required file: Python's
    }
    // the file's bytes: json.loads decides
    let scratch = c.uploads_scratch()?;
    c.upload.as_ref()?.copy_part(part, &scratch)?;
    let bytes = std::fs::read(&scratch).ok()?;
    let _ = std::fs::remove_file(&scratch);
    if !crate::edits::plain_numbers(&bytes) {
        return None; // a body json.loads reads differently (NaN, ...): Python's
    }
    let data: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid JSON file")),
    };
    let entities = match data.get("entities") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        _ => return None, // a non-list entities: Python's iteration failure
    };
    let uploads = cfg_uploads(c)?;
    let mut created: i64 = 0;
    let mut updated: i64 = 0;
    for item in &entities {
        let Some(o) = item.as_object() else { continue };
        let name = o.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let kind = o.get("kind").and_then(|v| v.as_str()).unwrap_or("note").to_string();
        if name.is_empty() {
            continue;
        }
        // the embedded image: a data URI written back under a fresh uploads name
        let mut image_url = match o.get("image_url") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        };
        if let Some(Value::String(img)) = o.get("image_data") {
            if img.starts_with("data:image/") {
                let Some((header, b64)) = img.split_once(',') else { return None };
                let ext_part = header.split('/').nth(1)?.split(';').next()?;
                let ext = if ext_part.starts_with('.') { ext_part.to_string() } else { format!(".{ext_part}") };
                let ext = if ALLOWED_UPLOAD_EXTS.contains(&ext.as_str()) { ext } else { ".jpg".to_string() };
                let bytes = {
                    use base64::Engine;
                    base64::engine::general_purpose::STANDARD.decode(b64).ok()  // a bad payload: Python's 500
                }?;
                let filename = unique_upload_filename(&name, &ext)?;
                std::fs::write(uploads.join(&filename), &bytes).ok()?;
                c.created.push(uploads.join(&filename));
                image_url = Some(format!("/uploads/{filename}"));
            }
        }
        let template_id = resolve_entity_template(c, wid, o);
        let custom_fields = match o.get("custom_fields_json") {
            Some(v @ Value::Object(_)) => v.clone(),
            _ => json!({}),
        };
        let cf_text = nd_render::py_dumps(&custom_fields);
        let visible = crate::edits::py_truthy_pub(o.get("visible_to_players").or(Some(&json!(true))));
        let col = |k: &str| -> Option<Sql> {
            match o.get(k) {
                None | Some(Value::Null) => Some(Sql::Null),
                Some(Value::String(s)) => Some(Sql::Text(s.clone())),
                _ => None, // a list / dict in a passthrough column: Python dies at commit - declined
            }
        };
        let existing: Option<i64> = db_query_one(&c.db,
            "SELECT id FROM entities WHERE name = ?1 AND kind = ?2 AND world_id = ?3 ORDER BY id LIMIT 1", &[&name, &kind, &wid])?;
        use rusqlite::types::Value as Sql;
        if let Some(id) = existing {
            let subtype = col("subtype")?;
            let folder = col("folder")?;
            let tags = col("tags")?;
            let summary = col("summary")?;
            let body = col("body")?;
            crate::orm::update(&c.db, "entities", id, &[
                ("subtype", subtype), ("folder", folder), ("tags", tags),
                ("summary", summary), ("body", body),
                ("image_url", image_url.clone().map_or(Sql::Null, Sql::Text)),
                ("visible_to_players", Sql::Integer(visible as i64)),
                ("template_id", template_id.map_or(Sql::Null, Sql::Integer)),
                ("custom_fields_json", Sql::Text(cf_text)),
            ])?;
            updated += 1;
        } else {
            let subtype = col("subtype")?;
            let folder = col("folder")?;
            let tags = col("tags")?;
            let summary = col("summary")?;
            let body = col("body")?;
            crate::orm::insert(&c.db, "entities", &[
                ("world_id", Sql::Integer(wid)),
                ("name", Sql::Text(name)),
                ("kind", Sql::Text(kind)),
                ("subtype", subtype), ("folder", folder), ("tags", tags),
                ("summary", summary), ("body", body),
                ("image_url", image_url.map_or(Sql::Null, Sql::Text)),
                ("visible_to_players", Sql::Integer(visible as i64)),
                ("template_id", template_id.map_or(Sql::Null, Sql::Integer)),
                ("custom_fields_json", Sql::Text(cf_text)),
            ])?;
            created += 1;
        }
    }
    redirect(&format!("/export?w={slug}&imported={created}&updated={updated}"))
}

const ALLOWED_UPLOAD_EXTS: [&str; 6] = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".avif"];

fn cfg_uploads(c: &Ctx) -> Option<std::path::PathBuf> {
    Some(c.cfg.db_path.parent()?.join("uploads"))
}

fn db_query_one(db: &rusqlite::Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Option<Option<i64>> {
    let mut st = db.prepare_cached(sql).ok()?;
    st.query_row(params, |r| r.get::<_, i64>(0)).ok().map(Some).or(Some(None))
}

/// `_resolve_entity_template` (importer.py), on a Ctx
fn resolve_entity_template(c: &Ctx, wid: i64, ent: &Map<String, Value>) -> Option<i64> {
    match ent.get("template_id") {
        Some(Value::Number(n)) if n.as_i64().is_some() => return Some(n.as_i64().unwrap()),
        Some(Value::String(s)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => return s.parse().ok(),
        _ => {}
    }
    if let Some(slug) = ent.get("template_slug").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        let id: Option<i64> = c.db.query_row("SELECT id FROM entity_templates WHERE slug = ?1", [slug], |r| r.get(0)).ok();
        if let Some(id) = id {
            return Some(id);
        }
    }
    if let Some(nm) = ent.get("template").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        // compared lower-cased in any script (SQL lower() only folds ASCII)
        let want = nm.to_lowercase();
        if let Ok(mut st) = c.db.prepare("SELECT id, name FROM entity_templates WHERE (world_id IS NULL OR world_id = ?1) ORDER BY id") {
            let rows = st.query_map(rusqlite::params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok()?.flatten().collect::<Vec<_>>();
            if let Some((id, _)) = rows.into_iter().find(|(_, n)| n.as_deref().map(str::to_lowercase).as_deref() == Some(want.as_str())) {
                return Some(id);
            }
        }
    }
    None
}

/// `GET /api/characters/<id>/hub/companions` (app/routers/character_hub.py `hub_companions`): the companions and the
/// kind list (the hub_pc gate as hub.rs applies it)
pub(crate) fn hub_companions(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    match hub_pc_row(c, ids[0])? {
        Err(()) => Some(crate::idpages::refusal(404)),
        Ok(_) => {
            // hub_companions_json returns {"companions": [...]} (the panel's shape) - this route lists them bare
            let list = hub_companions_json(c, ids[0])?.get("companions").cloned().unwrap_or(Value::Array(vec![]));
            crate::edits::json_response(&json!({
                "companions": list,
                "kinds": ["familiar", "hireling", "mount", "vehicle", "other"],
            }))
        }
    }
}

/// `_hub_pc` for a GET: the owning player, or a global GM looking in; anyone else - or no such row - Python's 404,
/// answered here (Result's Err is that 404; None declines)
fn hub_pc_row(c: &Ctx, id: i64) -> Option<Result<Map<String, Value>, ()>> {
    let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id) else {
        return Some(Err(()));
    };
    let is_owner = pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id);
    if !(is_owner || c.p.is_gm) {
        return Some(Err(()));
    }
    let wid = pc.get("world_id")?.as_i64()?;
    if !c.p.is_gm && c.db.query_row("SELECT 1 FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [wid, c.p.user_id], |_| Ok(())).is_err() {
        return Some(Err(()));
    }
    Some(Ok(pc))
}

/// `_live_audio_files` (app/routers/sessions.py): the saved raw segment paths; an unreadable list is "nothing saved"
pub(crate) fn live_audio_files(gs: &Map<String, Value>) -> Option<Vec<String>> {
    let raw = gs.get("live_audio_files_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => {
            let mut out = vec![];
            for p in a {
                match p {
                    Value::String(t) => out.push(t.clone()),
                    Value::Number(n) if n.as_i64().is_some() => out.push(n.as_i64().unwrap().to_string()),
                    Value::Bool(b) => out.push(if b { "True".into() } else { "False".into() }),
                    Value::Null => out.push("None".into()),
                    _ => return None, // str() of a list / dict: Python's repr
                }
            }
            Some(out)
        }
        Ok(_) => Some(vec![]),
        Err(_) => Some(vec![]), // tolerant of corrupt JSON, as Python is
    }
}

/// `_require_view_section` for a session's world (app/routers/sessions.py): Some(None) = allowed, Some(Some(answer)) = Python's 404 / 403,
/// None = this port cannot judge it. Judged by the membership of the RECORD'S world (not the active one): a non-member 404s, a member whose
/// level on the sessions section is "none" 403s.
pub(crate) fn session_view_gate(db: &Connection, p: &crate::layout::PageCtx, wid: i64) -> Option<Option<Response<Body>>> {
    if p.is_gm {
        return Some(None);
    }
    let role: Option<String> = db.query_row("SELECT role FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [wid, p.user_id], |r| r.get(0)).ok();
    let Some(role) = role else {
        return Some(Some(crate::idpages::refusal(404)));
    };
    let role = if role == "assistant" || role == "owner" { "assistant" } else { "player" };
    let world = db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok()?;
    let level = nd_perm::sections::section_level(false, Some(role), world.get("section_access_json").and_then(|v| v.as_str()),
        world.get("custom_kinds_json").and_then(|v| v.as_str()), "sessions")?;
    if level == "none" {
        return Some(Some(crate::idpages::refusal(403)));
    }
    Some(None)
}

/// `GET /api/sessions/<id>/live-audio` (app/routers/sessions.py `api_live_audio_list`): the raw recording's segments and
/// their total size on disk; the sessions read gate as row_world_visible applies it
pub(crate) fn live_audio_list(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let Some(gs) = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", ids[0]) else {
        return Some(crate::idpages::refusal(404));
    };
    let wid = gs.get("world_id")?.as_i64()?;
    if let Some(r) = session_view_gate(&c.db, &c.p, wid)? {
        return Some(r);
    }
    let files = live_audio_files(&gs)?;
    let uploads = c.cfg.db_path.parent()?.join("uploads");
    let mut total: i64 = 0;
    for rel in &files {
        if let Ok(md) = std::fs::metadata(uploads.join(rel)) {
            total += md.len() as i64;
        }
    }
    crate::edits::json_response(&json!({"files": files, "count": files.len(), "total_bytes": total}))
}

/// `GET /api/sessions/<id>/live-audio` / `GET /api/characters/<id>/hub/companions` through the Ctx machinery
fn live_audio_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let id: i64 = slug.parse().ok()?;
    live_audio_list(c, &[id])
}

/// `GET /api/characters/<id>/hub/companions` through the Ctx machinery
fn companions_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let id: i64 = slug.parse().ok()?;
    hub_companions(c, &[id])
}

// ── Settings saves (batch G, docs/RUST_SWITCH_OFF.md step 4's last write routes) ──────────────────────────────
// Python's side effects on its own caches (`workers.apply`, `_imaging.set_preview_format`,
// `_remake_thumbnails`, `ai.set_llm_override`) are process-internal: in mixed operation Python keeps
// serving on its cached values until its next boot/save, which is exactly the switch trade-off the plan
// documents for these routes. The DATABASE writes — what both servers read back — are byte-for-byte.

/// `POST /settings/resources` (app/main.py `settings_resources_save`): blank or "auto" = automatic; the
/// numeric fields are clamped to their bounds, out-of-range or non-numeric values fall back to automatic.
/// GM-only via the auth gate.
fn settings_resources_save(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let num = |raw: &str, lo: f64, hi: f64, float: bool| -> Option<Option<Sql>> {
        // Python's num(): a parse failure is "automatic" for that one field, not a rejection
        let t = strip(raw);
        if t.is_empty() || t == "auto" {
            return Some(None);
        }
        let parsed: Option<f64> = if float { t.parse().ok() } else { t.parse::<i64>().ok().map(|i| i as f64) };
        let v: f64 = parsed?;
        if v <= 0.0 {
            return Some(None);
        }
        Some(Some(if float {
            Sql::Real(v.min(hi).max(lo))
        } else {
            Sql::Integer((v.min(hi).max(lo)) as i64)
        }))
    };
    let iw = num(strip(f.get("res_image_workers").unwrap_or("")).as_str(), 1.0, 32.0, false)?;
    let rs = num(strip(f.get("res_render_slots").unwrap_or("")).as_str(), 1.0, 16.0, false)?;
    let gb_raw = strip(f.get("res_memory_gb").unwrap_or("")).as_str().to_string();
    let gb = num(&gb_raw, 0.5, 1024.0, true)?;
    let mem = match gb {
        Some(Sql::Real(g)) => Some(Sql::Integer((g * 1024.0) as i64)),
        _ => None,
    };
    let id: i64 = c.db.query_row("SELECT id FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get(0)).ok()?;
    let mut set: Vec<(&str, Sql)> = vec![("res_image_workers", iw.unwrap_or(Sql::Null)), ("res_render_slots", rs.unwrap_or(Sql::Null))];
    set.push(("res_memory_mb", mem.unwrap_or(Sql::Null)));
    crate::orm::update(&c.db, "app_settings", id, &set)?;
    crate::edits::redirect("/settings?tab=system")
}

/// the settings form's fields with Python's clamps: `Optional[str] = Form(None)` means a checkbox
/// (enabled iff the key is present), the numerics are clamped rather than rejected
fn hover_settings(f: &crate::form::Form) -> Option<Vec<(&'static str, Sql)>> {
    let fmt = |v: Option<&str>, allowed: [&str; 3]| -> String {
        let t = v.unwrap_or("avif");
        if allowed.contains(&t) { t.to_string() } else { "avif".to_string() }
    };
    let preview = f.get("preview_format").unwrap_or("avif");
    let preview = matches!(preview, "avif" | "webp" | "original").then(|| preview).unwrap_or("avif");
    let fnum = |v: Option<&str>, d: f64| -> f64 { v.and_then(|t| t.trim().parse().ok()).unwrap_or(d) };
    let delay = (fnum(f.get("hover_preview_delay_seconds"), 5.0).max(0.5).min(30.0) * 1000.0) as i64;
    let hide = (fnum(f.get("hover_preview_hide_delay_seconds"), 0.4).max(0.0).min(10.0) * 1000.0) as i64;
    let width = fnum(f.get("hover_preview_width_px"), 340.0).max(220.0).min(800.0) as i64;
    let height = fnum(f.get("hover_preview_max_height_px"), 420.0).max(150.0).min(1000.0) as i64;
    Some(vec![
        ("static_format", Sql::Text(fmt(f.get("static_format"), ["none", "avif", "webp"]))),
        ("animated_format", Sql::Text(fmt(f.get("animated_format"), ["none", "avif", "webp"]))),
        ("preview_format", Sql::Text(preview.to_string())),
        ("hover_preview_enabled", Sql::Integer(f.has("hover_preview_enabled") as i64)),
        ("hover_preview_delay_ms", Sql::Integer(delay)),
        ("hover_preview_hide_delay_ms", Sql::Integer(hide)),
        ("hover_preview_width_px", Sql::Integer(width)),
        ("hover_preview_max_height_px", Sql::Integer(height)),
    ])
}

/// `POST /settings` (app/main.py `settings_save`): the display / hover form. Python additionally refreshes its
/// in-memory preview-format cache and queues a thumbnail remake — process-internal work that a gateway-only
/// deployment replaces (thumbnails remake at boot / via thumb_migrate).
fn settings_save(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let id: i64 = c.db.query_row("SELECT id FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get(0)).ok()?;
    let set = hover_settings(&f)?;
    crate::orm::update(&c.db, "app_settings", id, &set)?;
    crate::edits::redirect("/settings")
}


// ── the prop library (app/routers/map_props.py) ──

/// `_cells(value, fallback)`: a footprint in squares — finite, clamped to 0.25..=40, quarter-square steps
fn prop_cells(b: &Map<String, Value>, k: &str, fallback: f64) -> Option<f64> {
    let v = match b.get(k) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => return Some(fallback),
        Some(Value::Number(n)) => n.as_f64()?,
        Some(Value::String(t)) if t.is_empty() => return Some(fallback),
        Some(v) => match py_float(Some(v)) {
            Err(_) => return Some(fallback),
            Ok(None) => return Some(fallback),
            Ok(Some(f)) => f,
        },
        _ => return Some(fallback),
    };
    if !v.is_finite() {
        return Some(fallback);
    }
    Some((v * 4.0).round_ties_even() / 4.0).map(|v| v.clamp(0.25, 40.0))
}

/// `_clean_name`: str(value or ""), whitespace-collapsed, capped at 128, "Object" when nothing is left
fn prop_clean_name(v: Option<&Value>, fallback: &str) -> String {
    let raw = match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(v) => py_str_val(v).or_else(|| match v {
            Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(v)),
            _ => None,
        }).unwrap_or_default(),
    };
    let joined = nd_render::text::py_split_join(&raw);
    let cut: String = joined.chars().take(128).collect();
    if cut.is_empty() { fallback.to_string() } else { cut }
}

/// `POST /maps/schematic/import-uvtt` (app/main.py `schematic_import_uvtt`): a new schematic from a Universal VTT file - the picture as its background, the grid set
/// to the file's squares, walls / outlines / doors as wall data, lights and the ambient brightness as lights and darkness. -> {slug, url, warnings, stats}
struct PlayableCopy {
    id: i64,
    slug: String,
    image: String,
    width: i64,
    height: i64,
    grid: String,
    expected_image: String,
    grid_type: String,
    is_html: i64,
    walls: String,
    lights: String,
    baseline_walls: Option<String>,
    baseline_lights: Option<String>,
}

fn import_uvtt(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let up = c.upload.as_ref()?;
    if up.form.0.iter().any(|(k, _)| !matches!(k.as_str(), "name" | "project" | "floor" | "mode" | "revision" | "elements")) || up.form.0.len() > 6 || up.files.len() != 1 || up.files[0].name != "file" || up.files[0].filename.is_empty() {
        return None;
    }
    let name_field = up.form.get("name").unwrap_or("").to_string();
    let filename = up.files[0].filename.clone();
    let project = up.form.get("project").unwrap_or("").to_string();
    let floor = up.form.get("floor").unwrap_or("").to_string();
    let mode = up.form.get("mode").unwrap_or("").to_string();
    let source_rev = up.form.get("revision").and_then(|v| v.parse::<i64>().ok()).filter(|v| *v >= 0);
    let Some(wid) = c.world_id() else { return Some(bad400("No world selected")) };
    if !c.can_edit_section("maps")? {
        return Some(crate::idpages::refusal(403));
    }
    let linked = !project.is_empty() || !floor.is_empty() || !mode.is_empty();
    if linked {
        if !c.p.is_gm {
            return Some(crate::idpages::refusal(403));
        }
        let valid_id = |id: &str| !id.is_empty() && id.len() <= 64
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !project.starts_with("doc_") || !valid_id(&project) || !valid_id(&floor)
            || !matches!(mode.as_str(), "create" | "ensure" | "refresh" | "geometry")
        {
            return Some(bad400("Invalid Map Maker project or floor"));
        }
        let manifest = std::fs::read(crate::cartographer::base(c.cfg).join("data").join(&project).join("manifest.json")).ok();
        if manifest.as_deref().and_then(|b| serde_json::from_slice::<Value>(b).ok())
            .and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_owned)).as_deref() != Some(&project)
        {
            return Some(bad400("Map Maker project not found"));
        }
    }
    let raw = { let up = c.upload.as_ref()?; up.read_part(&up.files[0], 80 * 1024 * 1024 + 1)? };
    let parsed = match crate::uvtt::parse_uvtt(&raw) {
        Ok(Some(p)) => p,
        Ok(None) => return None,
        Err(msg) => return Some(bad400(&msg)),
    };
    let had_alpha = parsed.image.color().has_alpha();
    let webp = crate::uvtt::encode_webp(&parsed.image, had_alpha)?;
    let mut dims = Map::new();
    dims.insert("canvas_width".into(), json!(parsed.width));
    dims.insert("canvas_height".into(), json!(parsed.height));
    let (walls, wwarn) = clean_walls(&parsed.walls, &dims)?;
    let (lights, lwarn) = clean_lights(&parsed.lights, &dims)?;
    let walls_json = nd_render::py_dumps(&Value::Array(walls.clone()));
    let lights_json = nd_render::py_dumps(&Value::Array(lights));
    if linked {
        let resolution: Value = match serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v.get("resolution").cloned()) {
            Some(r) => r,
            None => return Some(bad400("Invalid Map Maker export")),
        };
        if !crate::cartographer::compatible_playable_export(&resolution, parsed.width, parsed.height, parsed.cell) {
            return Some(bad400("Map Maker export has an incompatible origin or grid"));
        }
        let existing: Option<PlayableCopy> = {
            use rusqlite::OptionalExtension;
            c.db.query_row(
                "SELECT s.id, s.slug, COALESCE(s.image_url, ''), s.canvas_width, s.canvas_height, s.grid_config_json,
                        p.image_url, s.grid_type, COALESCE(s.is_html, 0), COALESCE(s.walls_json, '[]'),
                        COALESCE(s.lights_json, '[]'), p.walls_json, p.lights_json
                 FROM cartographer_playable p JOIN schematics s ON s.id = p.schematic_id
                 WHERE p.world_id = ?1 AND s.world_id = ?1 AND p.project_id = ?2 AND p.floor_id = ?3",
                rusqlite::params![wid, project, floor],
                |r| Ok(PlayableCopy {
                    id:r.get(0)?, slug:r.get(1)?, image:r.get(2)?, width:r.get(3)?, height:r.get(4)?,
                    grid:r.get(5)?, expected_image:r.get(6)?, grid_type:r.get(7)?, is_html:r.get(8)?,
                    walls:r.get(9)?, lights:r.get(10)?, baseline_walls:r.get(11)?, baseline_lights:r.get(12)?,
                })
            ).optional().ok()?
        };
        if mode == "create" {
            if let Some(PlayableCopy { slug, .. }) = &existing {
                return json_response(&json!({"slug":slug, "url":format!("/maps/schematic/{slug}"), "warnings":[], "existing":true}));
            }
        }
        if matches!(mode.as_str(), "refresh" | "geometry") || (mode == "ensure" && existing.is_some()) {
            let Some(copy) = existing else {
                return Some(bad400("This floor has no playable copy."));
            };
            let grid: Value = match serde_json::from_str(&copy.grid) {
                Ok(grid) => grid,
                Err(_) => return Some(bad400("The playable map's grid is invalid; its artwork cannot be safely refreshed.")),
            };
            if !crate::cartographer::compatible_playable_map(&copy.image, &copy.expected_image, (copy.width, copy.height),
                (parsed.width, parsed.height), &copy.grid_type, copy.is_html, &grid) {
                return Some(bad400("The playable map's background, dimensions or grid changed; its artwork cannot be safely refreshed."));
            }
            if matches!(mode.as_str(), "ensure" | "geometry") {
                let filename = copy.image.strip_prefix("/uploads/schematics/").filter(|name| {
                    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                });
                let Some(filename) = filename else { return Some(bad400("The playable map's background cannot be checked.")) };
                let path = uploads_root(c)?.join("schematics").join(filename);
                let same = std::fs::metadata(&path).ok().filter(|m| m.len() == webp.len() as u64)
                    .and_then(|_| std::fs::read(path).ok()).map_or(false, |bytes| bytes == webp);
                if !same {
                    return Some(bad400("The playable floor has different artwork. Refresh its artwork first."));
                }
                if mode == "ensure" {
                    if let Some(rev) = source_rev {
                        c.db.execute("UPDATE cartographer_playable SET source_rev = ?1 WHERE schematic_id = ?2",
                            rusqlite::params![rev, copy.id]).ok()?;
                    }
                    return json_response(&json!({"slug":copy.slug, "url":format!("/maps/schematic/{}",copy.slug), "warnings":[], "existing":true,
                        "width":copy.width, "height":copy.height, "image_url":copy.image}));
                }
                let same_json = |a: Option<&str>, b: &str| {
                    a.and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .zip(serde_json::from_str::<Value>(b).ok()).map_or(false, |(x, y)| x == y)
                };
                if !same_json(copy.baseline_walls.as_deref(), &copy.walls)
                    || !same_json(copy.baseline_lights.as_deref(), &copy.lights) {
                    return Some(bad400("The playable floor's walls or lights changed since import. Update them manually; no geometry was replaced."));
                }
                c.db.execute("UPDATE schematics SET walls_json = ?1, lights_json = ?2 WHERE id = ?3 AND world_id = ?4",
                    rusqlite::params![walls_json, lights_json, copy.id, wid]).ok()?;
                c.db.execute("UPDATE cartographer_playable SET walls_json = ?1, lights_json = ?2 WHERE schematic_id = ?3",
                    rusqlite::params![walls_json, lights_json, copy.id]).ok()?;
                if let Some(rev) = source_rev {
                    c.db.execute("UPDATE cartographer_playable SET source_rev = ?1 WHERE schematic_id = ?2",
                        rusqlite::params![rev, copy.id]).ok()?;
                }
                orm::bump_scene(&c.db, copy.id, wid)?;
                let mut warnings = parsed.warnings.clone();
                warnings.extend(wwarn);
                warnings.extend(lwarn);
                return json_response(&json!({"slug":copy.slug, "url":format!("/maps/schematic/{}",copy.slug), "warnings":warnings, "geometry_refreshed":true}));
            }
            let dir = uploads_root(c)?.join("schematics");
            std::fs::create_dir_all(&dir).ok()?;
            let filename = format!("cartographer-{:016x}.webp", rand::random::<u64>());
            let dest = dir.join(&filename);
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&dest).ok()?;
            c.created.push(dest);
            file.write_all(&webp).ok()?;
            let image_url = format!("/uploads/schematics/{filename}");
            c.db.execute("UPDATE schematics SET image_url = ?1 WHERE id = ?2 AND world_id = ?3",
                rusqlite::params![image_url, copy.id, wid]).ok()?;
            c.db.execute("UPDATE cartographer_playable SET image_url = ?1 WHERE schematic_id = ?2",
                rusqlite::params![image_url, copy.id]).ok()?;
            if let Some(rev) = source_rev {
                c.db.execute("UPDATE cartographer_playable SET source_rev = ?1 WHERE schematic_id = ?2",
                    rusqlite::params![rev, copy.id]).ok()?;
            }
            orm::bump_scene(&c.db, copy.id, wid)?;
            return json_response(&json!({"slug":copy.slug, "url":format!("/maps/schematic/{}",copy.slug), "warnings":parsed.warnings, "refreshed":true}));
        }
    }
    let elements_raw = up.form.get("elements").unwrap_or("").to_string();
    let rich_elements: Vec<Value> = if elements_raw.is_empty() { Vec::new() } else {
        serde_json::from_str::<Value>(&elements_raw).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default()
    }
        .into_iter()
        .filter_map(|item| {
            let o = item.as_object()?;
            let x = o.get("x").and_then(|v| v.as_f64()).filter(|n| n.is_finite())?;
            let y = o.get("y").and_then(|v| v.as_f64()).filter(|n| n.is_finite())?;
            let source = o.get("source").and_then(|v| v.as_str()).unwrap_or("manual");
            if !matches!(source, "pc" | "entity" | "item" | "merchant" | "manual") { return None; }
            let name = o.get("name").and_then(|v| v.as_str()).unwrap_or("Token");
            let name: String = nd_render::text::py_split_join(name).chars().take(120).collect();
            let id = o.get("id").and_then(|v| v.as_str()).unwrap_or("")
                .chars().filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')).take(40).collect::<String>();
            let id = if id.is_empty() { format!("{:08x}", rand::random::<u32>()) } else { id };
            let mut token = Map::new();
            token.insert("id".into(), json!(id));
            token.insert("type".into(), json!("token"));
            token.insert("x".into(), json!(x.max(0.0).min(parsed.width as f64)));
            token.insert("y".into(), json!(y.max(0.0).min(parsed.height as f64)));
            token.insert("r".into(), json!(if source == "item" { 16 } else { 20 }));
            token.insert("layer".into(), json!("Tracks"));
            token.insert("source".into(), json!(source));
            token.insert("name".into(), json!(if name.is_empty() { "Token".to_string() } else { name }));
            token.insert("color".into(), json!(match source { "pc" => "#4488ff", "entity" => "#e63946", "item" => "#f4a261", "merchant" => "#22aa66", _ => "#888888" }));
            token.insert("visible_to_players".into(), json!(o.get("visible").and_then(|v| v.as_bool()).unwrap_or(source != "manual")));
            if let Some(pc_id) = o.get("pc_id").and_then(|v| v.as_i64()).filter(|v| *v > 0) { token.insert("pc_id".into(), json!(pc_id)); }
            if let Some(entity_id) = o.get("entity_id").and_then(|v| v.as_i64()).filter(|v| *v > 0) { token.insert("entity_id".into(), json!(entity_id)); }
            if source == "item" {
                let qty = o.get("qty").and_then(|v| v.as_i64()).unwrap_or(1).clamp(1, 999);
                token.insert("qty".into(), json!(qty));
                token.insert("quantity".into(), json!(qty));
            }
            if source == "merchant" {
                let inventory = o.get("inventory").and_then(|v| v.as_array()).cloned().unwrap_or_default()
                    .into_iter().filter_map(|row| {
                        let r = row.as_object()?;
                        let name = r.get("name").and_then(|v| v.as_str())?.trim();
                        if name.is_empty() { return None; }
                        let mut stock = Map::new();
                        stock.insert("id".into(), json!(r.get("id").and_then(|v| v.as_str()).unwrap_or("").chars().take(40).collect::<String>()));
                        stock.insert("name".into(), json!(name));
                        stock.insert("entity_id".into(), r.get("entity_id").cloned().unwrap_or(Value::Null));
                        stock.insert("price".into(), r.get("price").cloned().unwrap_or(json!(0)));
                        stock.insert("currency_abbr".into(), r.get("currency_abbr").cloned().unwrap_or(json!("CR")));
                        let qty = r.get("qty").and_then(|v| v.as_i64()).unwrap_or(-1);
                        stock.insert("qty".into(), json!(qty));
                        Some(Value::Object(stock))
                    }).take(100).collect::<Vec<_>>();
                token.insert("inventory".into(), json!(inventory));
                token.insert("locked".into(), json!(false));
            }
            Some(Value::Object(token))
        })
        .collect();
    // title: the name, else the file's stem with _ and - as spaces; white space folded, 120 characters at most
    let base_title = if !name_field.is_empty() { name_field } else { let (stem, _) = py_path_parts(&filename)?; stem.replace('_', " ").replace('-', " ") };
    let title: String = nd_render::text::py_split_join(&base_title).chars().take(120).collect();
    let title = if title.is_empty() { "Imported map".to_string() } else { title };
    let slug = py_slug(&title, usize::MAX)?;
    let slug = if slug.is_empty() { "imported-map".to_string() } else { slug };
    let mut unique = slug.clone();
    let mut i = 2;
    loop {
        let taken: bool = c.db.query_row("SELECT 1 FROM schematics WHERE slug = ?1", [&unique], |r| r.get::<_, i64>(0)).map(|_| true).unwrap_or(false);
        if !taken {
            break;
        }
        unique = format!("{slug}-{i}");
        i += 1;
    }
    let dir = uploads_root(c)?.join("schematics");
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{unique}.webp"));
    c.created.push(dest.clone());
    std::fs::write(&dest, &webp).ok()?;
    let mut fog_in = Map::new();
    fog_in.insert("darkness".into(), json!(parsed.darkness));
    let fog = clean_fog(&fog_in)?;
    let grid = json!({"cell_size": parsed.cell, "offset_x": 0, "offset_y": 0, "unit_per_cell": 5, "unit_label": "ft"});
    let schematic_id = orm::insert(&c.db, "schematics", &[
        ("world_id", Sql::Integer(wid)), ("name", s(&title)), ("slug", s(&unique)), ("is_html", Sql::Integer(0)),
        ("canvas_width", Sql::Integer(parsed.width)), ("canvas_height", Sql::Integer(parsed.height)), ("canvas_bg", s("dark")), ("elements_json", s(&nd_render::py_dumps(&Value::Array(rich_elements.clone())))),
        ("image_url", s(&format!("/uploads/schematics/{unique}.webp"))), ("grid_type", s("square")), ("grid_config_json", s(&nd_render::py_dumps(&grid))),
        ("walls_json", s(&walls_json)), ("lights_json", s(&lights_json)),
        ("fog_json", s(&nd_render::py_dumps(&Value::Object(fog)))),
    ])?;
    if linked {
        c.db.execute("INSERT INTO cartographer_playable(project_id, floor_id, world_id, schematic_id, image_url, walls_json, lights_json, source_rev) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![project, floor, wid, schematic_id, format!("/uploads/schematics/{unique}.webp"), walls_json, lights_json, source_rev.unwrap_or(0)]).ok()?;
    }
    orm::touch(&c.db, wid)?;
    let mut warnings: Vec<String> = parsed.warnings.clone();
    warnings.extend(wwarn);
    warnings.extend(lwarn);
    let mut stats = parsed.stats.clone();
    stats.insert("wall_lines".into(), json!(walls.len()));
    let mut result = json!({"slug": unique, "url": format!("/maps/schematic/{unique}"), "warnings": warnings, "stats": stats});
    if mode == "ensure" {
        result["width"] = json!(parsed.width);
        result["height"] = json!(parsed.height);
        result["image_url"] = json!(format!("/uploads/schematics/{unique}.webp"));
    }
    json_response(&result)
}

/// `POST /api/maps/props/upload` (app/routers/map_props.py `props_upload`): several pictures at once, each processed on its own - the answer lists what
/// was added and, for the files that could not be used, why. `cells_w` (optional) is the width in squares for every file of the batch.
fn props_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let up = c.upload.as_ref()?;
    // the form: `files` parts (each with a file name) and at most a `cells_w` text field; anything else is Python's
    if up.form.0.iter().any(|(k, _)| k != "cells_w") || up.form.0.len() > 1 || up.files.is_empty() || up.files.iter().any(|f| f.name != "files" || f.filename.is_empty()) {
        return None;
    }
    let cells_w = up.form.get("cells_w").unwrap_or("").to_string();
    let n_files = up.files.len();
    let Some(wid) = c.world_id() else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No world selected")) };
    if c.p.user_id <= 0 || !c.can_edit_section("maps")? {
        return Some(crate::idpages::refusal(403));
    }
    if n_files > 25 {
        return Some(bad400("At most 25 pictures at a time"));
    }
    let have: i64 = c.db.query_row("SELECT COUNT(*) FROM map_props WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    let dir = uploads_root(c)?.join("props");
    std::fs::create_dir_all(&dir).ok()?;
    let (mut added, mut refused) = (vec![], vec![]);
    for i in 0..n_files {
        let (name, len) = { let f = &c.upload.as_ref()?.files[i]; (f.filename.clone(), f.len) };
        if have + added.len() as i64 >= 500 {
            refused.push(json!({"file": name, "reason": "The library is full (500 objects)"}));
            continue;
        }
        let ext = py_suffix_lower(&name)?;
        let raw = { let up = c.upload.as_ref()?; up.read_part(&up.files[i], crate::props::MAX_RAW_BYTES + 1)? };
        let _ = len;
        let out = match crate::props::process_prop(&raw, &ext) {
            Ok(Some(o)) => o,
            Ok(None) => return None,
            Err(reason) => {
                refused.push(json!({"file": name, "reason": reason}));
                continue;
            }
        };
        let stored = unique_upload_filename(&name, out.ext)?;
        let dest = dir.join(&stored);
        c.created.push(dest.clone());
        std::fs::write(&dest, &out.data).ok()?;
        let (mut cw, mut ch) = crate::props::default_cells(out.width, out.height);
        if !cells_w.trim().is_empty() {
            let mut b = Map::new();
            b.insert("cells_w".into(), Value::String(cells_w.clone()));
            let want = prop_cells(&b, "cells_w", cw)?;
            ch = ((want * (out.height / out.width) * 4.0).round_ties_even() / 4.0).max(0.25);
            cw = want;
        }
        let ch = ch.min(40.0);
        let stem = { let (stem, _) = py_path_parts(&name)?; stem };
        let pname = prop_clean_name(Some(&Value::String(stem.replace('_', " ").replace('-', " "))), "Object");
        let (px_w, px_h) = (out.width as i64, out.height as i64);
        let kind = if out.ext == ".svg" { "svg" } else { "raster" };
        let url = format!("/uploads/props/{stored}");
        let id = orm::insert(&c.db, "map_props", &[("world_id", Sql::Integer(wid)), ("name", s(&pname)), ("file_url", s(&url)), ("kind", s(kind)),
            ("px_w", Sql::Integer(px_w)), ("px_h", Sql::Integer(px_h)), ("cells_w", Sql::Real(cw)), ("cells_h", Sql::Real(ch))])?;
        added.push(json!({"id": id, "name": pname, "tags": "", "url": url, "kind": kind, "px_w": px_w, "px_h": px_h, "cells_w": cw, "cells_h": ch}));
    }
    json_response(&json!({"added": added, "refused": refused}))
}

/// `POST /api/maps/props/{prop_id}/update` (app/routers/map_props.py `props_update`): name / tags /
/// cells_w / cells_h from the JSON body, each only when present in it.
fn props_update(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let p = row(&c.db, "SELECT * FROM map_props WHERE id = ?1", ids[0])?;
    if p.get("world_id")?.as_i64() != c.world_id() {
        return Some(crate::idpages::refusal(404));
    }
    if !c.can_edit_section("maps")? {
        return Some(crate::idpages::refusal(403));
    }
    let body: Map<String, Value> = if c.body.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(c.body) {
            Ok(Value::Object(o)) => o,
            Ok(_) => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "JSON object required")),
            Err(_) => Map::new(), // parse_json raises -> body = {}
        }
    };
    let mut set: Vec<(&str, Sql)> = vec![];
    if body.contains_key("name") {
        set.push(("name", s(&prop_clean_name(body.get("name"), &p.get("name").and_then(|v| v.as_str()).unwrap_or("Object").to_string()))));
    }
    if body.contains_key("tags") {
        // " ".join(str(v or "").split())[:256]
        let raw = match body.get("tags") {
            Some(v) if py_truthy(Some(v)) => py_str_val(v).or_else(|| match v {
                Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(v)),
                _ => None,
            })?,
            _ => String::new(),
        };
        let joined = nd_render::text::py_split_join(&raw);
        let cut: String = joined.chars().take(256).collect();
        set.push(("tags", s(&cut)));
    }
    for (k, col) in [("cells_w", "cells_w"), ("cells_h", "cells_h")] {
        if body.contains_key(k) {
            let fallback = p.get(col).and_then(|v| v.as_f64()).unwrap_or(1.0);
            let v = prop_cells(&body, k, fallback)?;
            set.push((col, Sql::Real(v)));
        }
    }
    orm::update(&c.db, "map_props", ids[0], &set)?;
    let p = row(&c.db, "SELECT * FROM map_props WHERE id = ?1", ids[0])?;
    json_response(&json!({
        "id": p.get("id").cloned().unwrap_or(Value::Null),
        "name": p.get("name").cloned().unwrap_or(Value::Null),
        "tags": p.get("tags").cloned().unwrap_or(json!("")),
        "url": p.get("file_url").cloned().unwrap_or(Value::Null),
        "kind": p.get("kind").cloned().unwrap_or(Value::Null),
        "px_w": p.get("px_w").cloned().unwrap_or(Value::Null),
        "px_h": p.get("px_h").cloned().unwrap_or(Value::Null),
        "cells_w": p.get("cells_w").cloned().unwrap_or(Value::Null),
        "cells_h": p.get("cells_h").cloned().unwrap_or(Value::Null),
    }))
}

/// `POST /api/maps/props/{prop_id}/delete`: the row goes, the file only when no map and no other
/// library entry still references it
fn props_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let p = row(&c.db, "SELECT * FROM map_props WHERE id = ?1", ids[0])?;
    if p.get("world_id")?.as_i64() != c.world_id() {
        return Some(crate::idpages::refusal(404));
    }
    if !c.can_edit_section("maps")? {
        return Some(crate::idpages::refusal(403));
    }
    let url = p.get("file_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    c.db.execute("DELETE FROM map_props WHERE id = ?1", [ids[0]]).ok()?;
    let in_map: i64 = c.db.query_row("SELECT count(*) FROM schematics WHERE world_id = ?1 AND elements_json LIKE ?2", rusqlite::params![c.world_id()?, format!("%{url}%")], |r| r.get(0)).unwrap_or(0);
    let others: i64 = c.db.query_row("SELECT count(*) FROM map_props WHERE file_url = ?1", [&url], |r| r.get(0)).unwrap_or(0);
    let kept = in_map > 0 || others > 0;
    if !kept && url.starts_with("/uploads/props/") {
        // delete_prop_file is a no-op for a file that is already gone; a missing folder is too
        let rest = url.trim_start_matches("/uploads/props/");
        if !rest.is_empty() && !rest.split('/').any(|seg| seg == "." || seg == "..") {
            if let Ok(root) = std::path::Path::new(&c.cfg.accel_root).join("uploads").join("props").canonicalize() {
                if let Ok(path) = root.join(rest).canonicalize() {
                    if path.starts_with(&root) {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }
    json_response(&json!({"ok": true, "file_kept": kept}))
}

/// `POST /api/sessions/{session_id}/recap-audio/upload` (app/routers/session_audio.py
/// `recap_audio_upload`): a new audio file into the library, attached to the session's recap — the
/// extension allowlist (400 with the message), require_room, the 300-per-world cap, the settings
/// audio cap, the clip's capped name / description / transcript, then `_attach` + the panel + clip.
fn sm_recap_audio_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let wid = gs.get("world_id")?.as_i64()?;
    let (f, pick) = form_and_file(c, "file")?;
    let Some(pick) = pick else {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "No file uploaded"));
    };
    let filename = pick.filename(c)?.to_string();
    if filename.is_empty() {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "No file uploaded"));
    }
    let ext = py_suffix_lower(&filename)?;
    if !AUDIO_EXTS.contains(&ext.as_str()) {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Unsupported file type ".to_string() + &format!("{ext:?}") + " — allowed: .mp3, .oga, .ogg, .opus, .wav, .webm, .aac, .flac, .m4a"));
    }
    if (sm_clip_ids(&gs)?.len() + sm_items(&gs)?.len()) as i64 >= sm_limit(c)? {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "This session media panel is full"));
    }
    let n: i64 = c.db.query_row("SELECT COUNT(*) FROM audio_clips WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    if n >= 300 {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "This world already has the maximum of 300 audio clips."));
    }
    let cap = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    if pick.len(c)? as i64 > cap {
        return None; // copy_upload_bounded's 413: Python's
    }
    let dir = uploads_root(c)?.join("audio");
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    pick.write_to(c, &dest)?;
    let label = strip(f.get("name").unwrap_or(""));
    let (stem, _) = py_path_parts(&filename)?;
    let visible = ["1", "true", "on", "yes"].contains(&strip(f.get("visible_to_players").unwrap_or("")).to_lowercase().as_str());
    let lyrics_raw = f.get("lyrics").unwrap_or("");
    let transcript: String = strip(lyrics_raw).chars().take(20000).collect();
    let title = gs.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let name = [take_chars(&label, 256), take_chars(&stem, 256)].into_iter().find(|n| !n.is_empty()).unwrap_or_else(|| "Recap audio".into());
    let desc = take_chars(&format!("Recap audio for {title}"), 512);
    let url = format!("/uploads/audio/{}", dest.file_name()?.to_string_lossy());
    let cid = orm::insert(&c.db, "audio_clips", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("description", s(&desc)),
        ("file_url", s(&url)), ("visible_to_players", Sql::Integer(visible as i64)), ("transcript", s(&transcript))])?;
    let clip = row(&c.db, "SELECT * FROM audio_clips WHERE id = ?1", cid)?;
    let gs = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", ids[0])?;
    sm_attach_audio(c, &gs, &clip, None)?;
    let Value::Object(mut out) = sm_panel_value(c, ids[0])? else { return None };
    out.insert("clip".into(), sm_audio_dict(&clip));
    json_response(&Value::Object(out))
}

// ── an entity page's Media tab (app/routers/entity_media.py) ────────────────────────────────────────────────────────────────────

/// `_editable`: the entity of the active world, for someone who may edit content. None = Python's 403 / 404
fn em_entity(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    (c.p.is_gm || c.is_assistant()).then_some(())?;
    world_entity(c, id)
}

/// `_need_section`: a clip belongs to its library - changing one needs that section's edit level (None: Python's 403)
fn em_clip_section(c: &Ctx, kind: &str) -> Option<()> {
    if kind != "image" && !c.can_edit_section(kind)? {
        return None;
    }
    Some(())
}

/// The tab's state as it is NOW: the entity row is read again, so the answer holds the change this request just made
fn em_state(c: &Ctx, entity_id: i64) -> Option<Response<Body>> {
    let entity = row(&c.db, "SELECT * FROM entities WHERE id = ?1", entity_id)?;
    json_response(&crate::entity_media::state(&c.db, &entity, c.p.is_gm, false)?)
}

fn em_bad(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, msg))
}

fn em_missing(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::NOT_FOUND, msg))
}

/// `_set_visible`: the library's switch; a clip the GM hides must not keep playing for the players
fn em_set_visible(c: &mut Ctx, table: &str, clip: &Map<String, Value>, vis: bool) -> Option<()> {
    orm::update(&c.db, table, clip["id"].as_i64()?, &[("visible_to_players", Sql::Integer(vis as i64))])?;
    let wid = clip["world_id"].as_i64()?;
    let file = clip["file_url"].as_str()?;
    let playing: Option<Option<String>> = c.db.query_row("SELECT now_playing_url FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok();
    if !vis && playing.flatten().as_deref() == Some(file) {
        let version: i64 = c.db.query_row("SELECT COALESCE(now_playing_version, 0) FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
        orm::update(&c.db, "worlds", wid, &[("now_playing_url", Sql::Null), ("now_playing_label", Sql::Null), ("now_playing_loop", Sql::Integer(0)), ("now_playing_version", Sql::Integer(version + 1))])?;
    }
    Some(())
}

/// `_clip_attached`: the audio / video clip `r` names, attached to this entity. `None` = a ref Python's int() reads its own way;
/// `Some(None)` = Python's 404
fn em_clip(c: &Ctx, entity: &Map<String, Value>, kind: &str, r: &str) -> Option<Option<Map<String, Value>>> {
    let Some(cid) = r.parse::<i64>().ok() else { return None };
    let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
    let wid = entity["world_id"].as_i64()?;
    let on_this = entity["id"].as_i64()?;
    let found: Option<Map<String, Value>> = world_clip(c, table, wid, cid).filter(|row| row["entity_id"].as_i64() == Some(on_this));
    Some(found)
}

/// `_kept`: the entity's pictures, and the one with this uid (`None` = Python's 404)
fn em_kept(entity: &Map<String, Value>, uid: &str) -> Option<Option<(Vec<Map<String, Value>>, usize)>> {
    let items = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
    Some(items.iter().position(|p| p["uid"].as_str() == Some(uid)).map(|at| (items, at)))
}

/// `"<id>/<kind>/<ref>"` of a per-item route: the entity (the caller may edit it), the kind and the ref, the section's edit level checked
fn em_item(c: &Ctx, key: &str) -> Option<(Map<String, Value>, String, String)> {
    let p: Vec<&str> = key.split('/').collect();
    let entity = em_entity(c, p[0].parse().ok()?)?;
    let kind = p[1].to_string();
    em_clip_section(c, &kind)?;
    Some((entity, kind, p[2..].join("/")))
}

/// `POST /api/entity/<id>/media/<kind>/<ref>/visibility`: a picture's own switch, or the library's for a clip
fn em_visibility(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (entity, kind, r) = em_item(c, key)?;
    let vis = match sm_body(c)?.get("visible_to_players") {
        Some(Value::Bool(v)) => *v,
        _ => return em_bad("visible_to_players must be true or false"),
    };
    let not_found = Some(crate::idpages::refusal(404));
    if kind == "image" {
        let Some((mut items, at)) = em_kept(&entity, &r)? else { return not_found };
        items[at].insert("visible".into(), json!(vis));
        crate::entity_media::store_pictures(&c.db, entity["id"].as_i64()?, &items)?;
    } else {
        // `?` hands back a ref Python would read its own way; a clip that is not on this entity is Python's 404
        let clip = match em_clip(c, &entity, &kind, &r)? {
            Some(clip) => clip,
            None => return not_found,
        };
        em_set_visible(c, if kind == "audio" { "audio_clips" } else { "video_clips" }, &clip, vis)?;
    }
    em_state(c, entity["id"].as_i64()?)
}

/// `POST .../media/<kind>/<ref>/rename`: a picture's caption (may be emptied), or the clip's own name
fn em_rename(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (entity, kind, r) = em_item(c, key)?;
    let name = match sm_body(c)?.get("name") {
        Some(Value::String(n)) => nd_render::text::py_split_join(n),
        _ => return em_bad("name must be text"),
    };
    let not_found = Some(crate::idpages::refusal(404));
    if kind == "image" {
        let Some((mut items, at)) = em_kept(&entity, &r)? else { return not_found };
        items[at].insert("caption".into(), json!(take_chars(&name, 200)));
        crate::entity_media::store_pictures(&c.db, entity["id"].as_i64()?, &items)?;
    } else {
        if name.is_empty() {
            return em_bad("A clip needs a name");
        }
        // `?` hands back a ref Python would read its own way; a clip that is not on this entity is Python's 404
        let clip = match em_clip(c, &entity, &kind, &r)? {
            Some(clip) => clip,
            None => return not_found,
        };
        orm::update(&c.db, if kind == "audio" { "audio_clips" } else { "video_clips" }, clip["id"].as_i64()?, &[("name", s(&take_chars(&name, 200)))])?;
    }
    em_state(c, entity["id"].as_i64()?)
}

/// `POST .../media/<kind>/<ref>/remove`: the picture unlinked (its file stays in the gallery), the clip back in its library
fn em_remove(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (entity, kind, r) = em_item(c, key)?;
    let not_found = Some(crate::idpages::refusal(404));
    if kind == "image" {
        let Some((mut items, at)) = em_kept(&entity, &r)? else { return not_found };
        items.remove(at);
        crate::entity_media::store_pictures(&c.db, entity["id"].as_i64()?, &items)?;
    } else {
        // `?` hands back a ref Python would read its own way; a clip that is not on this entity is Python's 404
        let clip = match em_clip(c, &entity, &kind, &r)? {
            Some(clip) => clip,
            None => return not_found,
        };
        orm::update(&c.db, if kind == "audio" { "audio_clips" } else { "video_clips" }, clip["id"].as_i64()?, &[("entity_id", Sql::Null)])?;
    }
    em_state(c, entity["id"].as_i64()?)
}

/// `POST /api/entity/<id>/media/attach`: {kind: "image", url} keeps a picture of the gallery on the entity; {kind: "audio"|"video", id | url}
/// makes a clip of the library belong to it
fn em_attach(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let entity = em_entity(c, ids[0])?;
    let wid = entity["world_id"].as_i64()?;
    let b = sm_body(c)?;
    let kind = b.get("kind").and_then(|k| k.as_str()).unwrap_or("").to_string();
    let vis = b.get("visible_to_players").and_then(|v| v.as_bool());
    let not_found = |msg: String| em_missing(&msg);
    if kind == "audio" || kind == "video" {
        em_clip_section(c, &kind)?;
        let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
        let cid = match b.get("id") {
            None | Some(Value::Null) => {
                let Some(url) = b.get("url").and_then(|u| u.as_str()) else { return em_bad("id must be a clip id (or url its file address)") };
                let key = take_chars(&strip(url), 512);
                match c.db.query_row(&format!("SELECT id FROM {table} WHERE world_id = ?1 AND file_url = ?2 LIMIT 1"), rusqlite::params![wid, key], |r| r.get::<_, i64>(0)) {
                    Ok(id) => id,
                    Err(_) => return not_found(format!("That address is not one of this world's {kind} clips")),
                }
            }
            Some(Value::Bool(_)) => return em_bad("id must be a clip id (or url its file address)"),
            Some(v) => v.as_i64()?, // a number Python reads its own way: Python's
        };
        let Some(clip) = world_clip(c, table, wid, cid) else { return not_found(format!("No such {kind} clip in this world")) };
        orm::update(&c.db, table, cid, &[("entity_id", Sql::Integer(ids[0]))])?;
        if let Some(v) = vis {
            em_set_visible(c, table, &clip, v)?;
        }
    } else if kind == "image" {
        let url = match b.get("url") {
            Some(Value::String(u)) => u.clone(),
            _ => return not_found("That picture is not one of this world's images".into()),
        };
        let name = crate::gallery::all_world_image_urls(&c.db, wid)?.into_iter().find(|e| e["url"].as_str() == Some(url.as_str())).map(|e| e["name"].clone());
        let Some(Value::String(name)) = name else { return not_found("That picture is not one of this world's images".into()) };
        let mut items = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
        if items.len() >= crate::entity_media::MAX_PICTURES {
            return em_bad(&format!("This entity already keeps the maximum of {} pictures - remove one first.", crate::entity_media::MAX_PICTURES));
        }
        if !items.iter().any(|i| i["url"].as_str() == Some(url.as_str())) {
            let mut m = Map::new();
            m.insert("uid".into(), json!(crate::entity_media::new_uid()));
            m.insert("url".into(), json!(url));
            m.insert("caption".into(), json!(take_chars(&name, 200)));
            m.insert("visible".into(), json!(vis.unwrap_or(false)));
            items.push(m);
            crate::entity_media::store_pictures(&c.db, ids[0], &items)?;
        }
    } else {
        return em_bad("kind must be image, audio or video");
    }
    em_state(c, entity["id"].as_i64()?)
}

/// `POST /api/entity/<id>/media/collect`: `{dry_run?}` - every picture, audio clip and video written INTO the overview, the summary and the
/// notes moves onto the Media tab and is taken out of the text. A picture becomes a kept picture (its alt text the caption; shown to players
/// only if players could see it where it was); an audio / video file that is a clip of this world's library is attached to the entity. What
/// cannot move (not a file of this app, a clip that is not in the library or belongs to another page, a full tab) stays where it is and is
/// listed in `skipped`. With `dry_run` nothing changes and the answer says what would.
fn em_collect(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use crate::entity_media_text as emt;
    let entity = em_entity(c, ids[0])?;
    let (eid, wid) = (ids[0], entity["world_id"].as_i64()?);
    let b = sm_body(c)?;
    let dry = b.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
    let sources = emt::sources(&c.db, &entity);
    let mut items = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
    let gallery = crate::gallery::all_world_image_urls(&c.db, wid)?;
    let (can_audio, can_video) = (c.can_edit_section("audio")? , c.can_edit_section("video")?);
    let (mut pictures, mut audio, mut video, mut already) = (0, 0, 0, 0);
    let mut skipped: Vec<Value> = vec![];
    let mut writes: Vec<(&'static str, Option<i64>, String)> = vec![];
    for src in &sources {
        let mut gone: Vec<(usize, usize)> = vec![];
        let seen_by_players: Vec<String> = emt::player_text(src).map(|t| emt::embeds(&t).into_iter().map(|e| e.url).collect()).unwrap_or_default();
        for e in emt::embeds(&src.text) {
            let skip = |skipped: &mut Vec<Value>, why: &str| skipped.push(json!({"where": src.place, "kind": e.kind.name(), "url": e.url, "reason": why}));
            match e.kind {
                emt::Kind::Image => {
                    if !crate::entity_media::kept_url(&json!(e.url)) {
                        skip(&mut skipped, "not a file of this app");
                    } else if let Some(at) = items.iter().position(|i| i["url"].as_str() == Some(e.url.as_str())) {
                        let _ = at; // already kept on the tab (its own visibility stays as the GM set it): only the copy in the text goes
                        already += 1;
                        gone.push((e.start, e.end));
                    } else if items.len() >= crate::entity_media::MAX_PICTURES {
                        skip(&mut skipped, "the Media tab is full");
                    } else {
                        let name = gallery.iter().find(|g| g["url"].as_str() == Some(e.url.as_str())).and_then(|g| g["name"].as_str()).unwrap_or("");
                        let caption = if e.alt.trim().is_empty() { name } else { e.alt.trim() };
                        let mut m = Map::new();
                        m.insert("uid".into(), json!(crate::entity_media::new_uid()));
                        m.insert("url".into(), json!(e.url));
                        m.insert("caption".into(), json!(take_chars(caption, 200)));
                        m.insert("visible".into(), json!(src.visible && seen_by_players.contains(&e.url)));
                        items.push(m);
                        pictures += 1;
                        gone.push((e.start, e.end));
                    }
                }
                emt::Kind::Audio | emt::Kind::Video => {
                    let audio_kind = e.kind == emt::Kind::Audio;
                    if !(if audio_kind { can_audio } else { can_video }) {
                        skip(&mut skipped, "you cannot edit that library");
                        continue;
                    }
                    let table = if audio_kind { "audio_clips" } else { "video_clips" };
                    let found: Option<(i64, Option<i64>)> = c.db.query_row(&format!("SELECT id, entity_id FROM {table} WHERE world_id = ?1 AND file_url = ?2 LIMIT 1"),
                        rusqlite::params![wid, e.url], |r| Ok((r.get(0)?, r.get(1)?))).ok();
                    match found {
                        None => skip(&mut skipped, "not a clip of this world's library"),
                        Some((_, Some(other))) if other != eid => skip(&mut skipped, "already on another page"),
                        Some((cid, _)) => {
                            if !dry {
                                orm::update(&c.db, table, cid, &[("entity_id", Sql::Integer(eid))])?;
                            }
                            if audio_kind { audio += 1 } else { video += 1 }
                            gone.push((e.start, e.end));
                        }
                    }
                }
            }
        }
        if !gone.is_empty() {
            writes.push((src.place, src.note_id, emt::remove(&src.text, &gone)));
        }
    }
    if !dry {
        for (place, note, text) in &writes {
            match (*place, note) {
                ("overview", _) => { orm::update(&c.db, "entities", eid, &[("body", s(text))])?; }
                ("summary", _) => { orm::update(&c.db, "entities", eid, &[("summary", s(text))])?; }
                (_, Some(n)) => { orm::update(&c.db, "entity_notes", *n, &[("content", s(text))])?; }
                _ => {}
            }
        }
        if pictures > 0 {
            crate::entity_media::store_pictures(&c.db, eid, &items)?;
        }
    }
    let fresh = row(&c.db, "SELECT * FROM entities WHERE id = ?1", eid)?;
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("dry_run".into(), json!(dry));
    out.insert("moved".into(), json!({"pictures": pictures, "audio": audio, "video": video, "already_on_tab": already}));
    out.insert("skipped".into(), Value::Array(skipped));
    out.insert("state".into(), crate::entity_media::state(&c.db, &fresh, c.p.is_gm, false)?);
    json_response(&Value::Object(out))
}

/// `POST /api/entity/<id>/media/organize`: `{items: [{kind, ref}], folder?, set_tags?, add_tags?, remove_tags?}` - file pictures, audio and video of the
/// Media tab: a folder (`""` takes them out of any; `/` nests) and tags (replaced, added to, removed from). Only items that are on this entity are touched.
fn em_organize(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use crate::entity_media_meta as emm;
    let entity = em_entity(c, ids[0])?;
    let eid = ids[0];
    let b = sm_body(c)?;
    let Some(Value::Array(list)) = b.get("items") else { return em_bad("items must be a list of {kind, ref}") };
    if list.is_empty() || list.len() > 500 {
        return em_bad("Choose between 1 and 500 items");
    }
    let change = emm::Change {
        folder: match b.get("folder") { None | Some(Value::Null) => None, Some(Value::String(f)) => Some(emm::clean_folder(f)), _ => return em_bad("folder must be text") },
        set_tags: b.get("set_tags").map(emm::clean_tags),
        add_tags: b.get("add_tags").map(emm::clean_tags).unwrap_or_default(),
        remove_tags: b.get("remove_tags").map(emm::clean_tags).unwrap_or_default(),
    };
    if change.folder.is_none() && change.set_tags.is_none() && change.add_tags.is_empty() && change.remove_tags.is_empty() {
        return em_bad("Nothing to change: send folder and/or tags");
    }
    let kept = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
    let meta = emm::load(&c.db, eid);
    let mut done = 0;
    for it in list {
        let (Some(kind), Some(r)) = (it.get("kind").and_then(Value::as_str), it.get("ref").and_then(|r| match r { Value::String(s) => Some(s.clone()), Value::Number(n) => Some(n.to_string()), _ => None })) else { continue };
        let on_entity = match kind {
            "image" => kept.iter().any(|p| p["uid"].as_str() == Some(r.as_str())),
            "audio" | "video" => {
                let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
                r.parse::<i64>().ok().is_some_and(|cid| c.db.query_row(&format!("SELECT 1 FROM {table} WHERE id = ?1 AND entity_id = ?2"), [cid, eid], |_| Ok(())).is_ok())
            }
            _ => false,
        };
        if !on_entity {
            continue;
        }
        let (f0, t0) = meta.get(&(kind.to_string(), r.clone())).cloned().unwrap_or_default();
        let (f, t) = emm::apply(&change, &f0, &t0);
        emm::store(&c.db, eid, kind, &r, &f, &t)?;
        done += 1;
    }
    let fresh = row(&c.db, "SELECT * FROM entities WHERE id = ?1", eid)?;
    let mut state = crate::entity_media::state(&c.db, &fresh, c.p.is_gm, false)?;
    state["changed"] = json!(done);
    json_response(&state)
}

/// Where a file for the tab comes from: the request's own file part, or the parts of a chunked upload
enum EmSource {
    Pick(FilePick),
    Chunks(Vec<std::path::PathBuf>, u64),
}

/// The tail of `media_upload` / `media_upload_complete` (`_kind_for`, the section and room checks, the file, the item): decide the kind,
/// check there is room, write the file, keep it on the entity / add it to its library. A video goes through ffmpeg, which is Python's
fn em_ingest(c: &mut Ctx, ids: &[i64], entity: &Map<String, Value>, f: &Form, filename: &str, source: EmSource) -> Option<Response<Body>> {
    let ext = py_suffix_lower(filename)?;
    let mut candidates: Vec<&str> = vec![];
    if IMAGE_EXTS.contains(&ext.as_str()) {
        candidates.push("image");
    }
    if [".mp4", ".m4v", ".webm", ".ogv", ".mov", ".mkv", ".avi", ".ts", ".wmv", ".flv", ".mpg", ".mpeg"].contains(&ext.as_str()) {
        candidates.push("video");
    }
    if AUDIO_EXTS.contains(&ext.as_str()) {
        candidates.push("audio");
    }
    let hint = strip(f.get("kind").unwrap_or("")).to_lowercase();
    let kind = *candidates.iter().find(|k| **k == hint).or(candidates.first())?;
    em_clip_section(c, kind)?;
    let (folder, cap) = match kind {
        "image" => {
            if crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?.len() >= crate::entity_media::MAX_PICTURES {
                return None; // the 400: Python's
            }
            ("gallery", gallery_cap(c)?)
        }
        "audio" => {
            if world_count(c, "audio_clips", entity["world_id"].as_i64()?)? >= 300 {
                return None;
            }
            ("audio", upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?)
        }
        _ => return None,
    };
    let size = match &source {
        EmSource::Pick(pick) => pick.len(c)? as i64,
        EmSource::Chunks(_, size) => *size as i64,
    };
    if size > cap {
        return None;
    }
    let dir = uploads_root(c)?.join(folder);
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(filename, &ext)?);
    c.created.push(dest.clone());
    match &source {
        EmSource::Pick(pick) => pick.write_to(c, &dest)?,
        EmSource::Chunks(parts, _) => reassemble(parts, &dest)?,
    }
    let label = strip(f.get("name").unwrap_or(""));
    let (stem, _) = py_path_parts(filename)?;
    let visible = ["1", "true", "on", "yes"].contains(&strip(f.get("visible_to_players").unwrap_or("")).to_lowercase().as_str());
    let item = if kind == "image" {
        let url = finalize_picture(c, &dest, folder)?;
        let caption = take_chars(if label.is_empty() { &stem } else { &label }, 200);
        let uid = crate::entity_media::new_uid();
        let mut items = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
        let mut m = Map::new();
        m.insert("uid".into(), json!(uid));
        m.insert("url".into(), json!(url));
        m.insert("caption".into(), json!(caption));
        m.insert("visible".into(), json!(visible));
        items.push(m);
        crate::entity_media::store_pictures(&c.db, ids[0], &items)?;
        json!({"uid": uid, "url": url, "caption": caption, "visible_to_players": visible})
    } else {
        let name = item_name(f, filename, "Entity audio")?;
        let desc = take_chars(&format!("Media for {}", entity["name"].as_str().unwrap_or("")), 512);
        let url = format!("/uploads/audio/{}", dest.file_name()?.to_string_lossy());
        let cid = orm::insert(&c.db, "audio_clips", &[("world_id", Sql::Integer(entity["world_id"].as_i64()?)), ("name", s(&name)), ("description", s(&desc)),
            ("file_url", s(&url)), ("visible_to_players", Sql::Integer(visible as i64)), ("entity_id", Sql::Integer(ids[0]))])?;
        json!({"id": cid, "name": name, "file_url": url, "visible_to_players": visible, "transcript": ""})
    };
    let after = row(&c.db, "SELECT * FROM entities WHERE id = ?1", ids[0])?;
    let Value::Object(mut out) = crate::entity_media::state(&c.db, &after, c.p.is_gm, false)? else { return None };
    out.insert("kind".into(), json!(kind));
    out.insert("item".into(), item);
    json_response(&Value::Object(out))
}

/// `media_upload`: a dropped picture or audio file
fn em_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let entity = em_entity(c, ids[0])?;
    let (f, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    let filename = pick.filename(c)?.to_string();
    if filename.is_empty() {
        return None;
    }
    em_ingest(c, ids, &entity, &f, &filename, EmSource::Pick(pick))
}

/// `media_upload_chunk`: one part of a large file, stashed under <uploads>/entity_media/_chunks
fn em_chunk(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    em_entity(c, ids[0])?;
    let gallery = gallery_cap(c)?;
    let video = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    let audio = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    save_chunk_in(c, "entity_media", (128 * 1024 * 1024).min(gallery.max(video).max(audio)))
}

/// `media_upload_complete`: the chunks put together and added as `media_upload` would add the file
fn em_complete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let entity = em_entity(c, ids[0])?;
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let (dir, parts, size) = chunk_parts(c, "entity_media", &id, total)?;
    let answer = em_ingest(c, ids, &entity, &f, &filename, EmSource::Chunks(parts, size))?;
    c.removals.push(dir);
    Some(answer)
}

#[cfg(test)]
mod schematic_floor_tests {
    use super::*;

    #[test]
    fn physics_stale_revision_is_a_conflict() {
        let body = serde_json::from_value::<Map<String, Value>>(json!({
            "action": "tick",
            "revision": 2
        })).unwrap();
        let result = sc_physics_stale(&body, 3).unwrap();
        let response = result.unwrap_err();
        assert_eq!(response.status(), StatusCode::CONFLICT);

        let missing = serde_json::from_value::<Map<String, Value>>(json!({
            "action": "tick"
        })).unwrap();
        let result = sc_physics_stale(&missing, 3).unwrap();
        assert_eq!(result.unwrap_err().status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn broken_and_breakable_walls_keep_their_state() {
        let sc = serde_json::from_value::<Map<String, Value>>(json!({
            "canvas_width": 1000,
            "canvas_height": 1000
        })).unwrap();
        let data = vec![json!({
            "id":"door-1","kind":"door","state":"broken","breakable":true,"hp":0,
            "pts":[[10,10],[60,10]]
        }), json!({
            "id":"window-1","kind":"window","state":"closed","breakable":true,"hp":5,
            "pts":[[10,20],[60,20]]
        })];
        let (walls, _) = clean_walls(&data, &sc).unwrap();
        assert_eq!(walls[0]["state"], "broken");
        assert_eq!(walls[0]["breakable"], true);
        assert_eq!(walls[0]["hp"], 0);
        assert_eq!(walls[1]["kind"], "window");
        assert_eq!(walls[1]["state"], "closed");
        assert_eq!(walls[1]["breakable"], true);
        assert_eq!(walls[1]["hp"], 5);
    }

    #[test]
    fn floor_navigation_is_ordered_and_marks_the_current_floor() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE schematics (id INTEGER PRIMARY KEY, slug TEXT, is_html INTEGER);
             CREATE TABLE schematic_floors (
                 schematic_id INTEGER PRIMARY KEY, world_id INTEGER, group_id TEXT,
                 floor_order INTEGER, label TEXT
             );
             INSERT INTO schematics VALUES (1, 'lower', 0), (2, 'upper', 0), (3, 'ignored', 1);
             INSERT INTO schematic_floors VALUES
                 (1, 7, 'lower', 1, 'Ground'),
                 (2, 7, 'lower', 2, 'Upper'),
                 (3, 7, 'lower', 3, 'HTML');",
        ).unwrap();
        let current = serde_json::from_value::<Map<String, Value>>(json!({
            "id": 2,
            "world_id": 7,
            "slug": "upper"
        })).unwrap();
        assert_eq!(
            schematic_floor_navigation(&db, &current).unwrap(),
            vec![
                json!({"slug":"lower","label":"Ground","selected":false}),
                json!({"slug":"upper","label":"Upper","selected":true})
            ]
        );
    }
}
