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
            let upload_id = f.get("upload_id")?;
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
