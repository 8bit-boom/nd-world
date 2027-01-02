//! World Workbench source/evidence records for AI projects.
//!
//! Sources link a GM's AI project to live world objects or attached project
//! files.  A source is evidence metadata, never an independent copy of the
//! world's player/GM visibility rules.

use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;

mod agent;
mod agent_kit;
mod audit;
pub(crate) mod findings;
pub(crate) mod live;
pub(crate) mod batch;
pub(crate) mod lore;
pub(crate) mod tune;
mod sets;
pub(crate) mod light;
mod longtext;
mod look;
mod builtin_questions;
mod language;
mod blocks;
pub(crate) mod compose;
pub(crate) mod paste;
pub(crate) mod policy;
pub(crate) use tune::is_russian;
mod prose;
mod update;
pub(crate) mod priority;
pub(crate) mod create_ctx;
pub(crate) mod gen;
pub(crate) mod drafts;
mod entity_ask;
mod entity_draft;
mod entity_edit;
mod entity_run;
mod entity_steps;
mod entity_ideas;
mod world_fit;
mod thin;
pub(crate) mod ask;
mod ask_first;
pub(crate) mod docs;
mod chart;
pub(crate) mod files;
pub(crate) mod pdfdoc;
pub(crate) mod script;
pub(crate) mod tools;
pub(crate) mod media;
pub(crate) mod rank;
pub(crate) mod settings;
mod turn;
pub(crate) use turn::url_for;

/// (notes.rs) the chat turn whose `nd-note` block is being read
fn turn_note(db: &Connection, tid: i64) -> Option<notes::Turn> {
    turn::note_of(db, tid)
}
pub(crate) mod compact;
pub(crate) mod put;
pub(crate) mod think;
mod web;
mod image_guides;
pub(crate) mod style_guide;
mod entity_pictures;
mod entry_questions;
mod focus;
pub(crate) mod notes;
mod primary;
pub mod internet;

/// The Web feature's tables and default sites (also made at start-up)
pub(crate) fn ensure_web_tables(db: &Connection) -> bool {
    internet::ensure_tables(db)
}

enum Route {
    Web,
    WebSave,
    WebSiteAdd,
    WebRestore,
    WebSite(i64),
    WebSiteDelete(i64),
    WebTry,
    DraftsFromText(i64),
    Suggest(i64),
    BatchStart(i64),
    CheckChange(i64, i64),
    RenderMd(i64),
    LongStart(i64),
    LengthEstimate(i64),
    AskStats(i64),
    ThinkLevels(i64),
    Duplicate(i64),
    List(i64),
    Add(i64),
    Update(i64, i64),
    Delete(i64, i64),
    Retrieve(i64),
    ListArtifacts(i64),
    DeleteArtifact(i64, i64),
    AddArtifact(i64),
    Audit(i64),
    AuditRun(i64),
    Findings(i64),
    FindingDecide(i64, i64),
    PauseJob(i64, i64),
    JobDetail(i64, i64),
    LiveState(i64),
    LiveStart(i64),
    DeepAudit(i64),
    AuditEstimate(i64),
    Agent(i64),
    ListChanges(i64),
    AddChange(i64),
    ApplyChange(i64, i64),
    ChangeDiff(i64, i64),
    UndoChange(i64, i64),
    DiscardChange(i64, i64),
    EditChange(i64, i64),
    RetargetChange(i64, i64),
    ApplyMany(i64),
    UndoSet(i64),
    ListPlaybooks(i64),
    RunPlaybook(i64, String),
    ListJobs(i64),
    CancelJob(i64, i64),
    AnswerJob(i64, i64, bool),
    RestartJob(i64, i64),
    Thin(i64),
    ThinStart(i64),
    ListMedia(i64),
    ListChats(i64),
    GetChat(i64, i64),
    SaveChat(i64),
    DeleteChat(i64, i64),
    CompactChat(i64, i64),
    ChatArchive(i64, i64),
    ChatSummarise(i64, i64),
    ChatUndoCompact(i64, i64),
    ChatEditSummary(i64, i64),
    ChatStar(i64, i64),
    PutPreview(i64),
    PutApply(i64),
    PutBulk(i64),
    PutEntities(i64),
    PutFields(i64, i64),
    AddMedia(i64),
    DeleteMedia(i64, i64),
    RegenerateMedia(i64, i64),
    AttachMedia(i64, i64),
    Tools(i64),
    Files(i64),
    FileCreate(i64),
    FileGet(i64, i64, bool),
    FileDelete(i64, i64),
    FileUseAsSource(i64, i64),
    FileNotSource(i64, i64),
    Refresh(i64),
    RunTool(i64, String),
    Plan(i64),
    ExecutePlan(i64),
    Schedule(i64),
    PlayerEvidencePreview(i64),
    MediaRead(i64),
    MediaCoverage(i64),
    TurnStart(i64),
    NoteAdd(i64),
    NoteWrite(i64),
    WbSettings(i64),
    TurnGet(i64, i64),
    TurnResume(i64, i64),
    TurnCancel(i64, i64),
    TurnSkipLook(i64, i64),
    EntityDraftSkipLook(i64, i64),
    PictureLook(i64),
    TurnAnswer(i64, i64, bool),
    TurnAnswerChange(i64, i64),
    TurnChoose(i64, i64),
    TurnStageTakes(i64, i64),
    TurnMixTakes(i64, i64),
    TurnRegenerate(i64, i64, i64),
    PendingAsks,
    EntityDrafts(i64),
    EntityDraftNew(i64),
    EntityDraft(i64, i64),
    EntityDraftSave(i64, i64),
    EntityDraftPreview(i64, i64),
    EntityDraftCreate(i64, i64),
    EntityDraftDelete(i64, i64),
    EntityDraftRun(i64, i64),
    EntityDraftStop(i64, i64),
    EntityDraftOffer(i64, i64),
    EntityDraftAnswers(i64, i64),
    EntityDraftIdea(i64, i64),
    EntityDraftEdit(i64),
    EntityDraftReview(i64, i64),
    EntityDraftApply(i64, i64),
    EntityDraftUnsave(i64, i64),
    EntityDraftRebase(i64, i64),
    StyleGuide(i64),
    StyleGuideAct(i64, &'static str),
    ImageGuides(i64),
    ImageGuideReset(i64, String),
    TagEntities(i64),
    ChatPrimary(i64, i64),
}

fn num(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
        .filter(|n| *n > 0)
}

fn parse_route(method: &Method, path: &str) -> Option<Route> {
    if path == "/api/ai/asks" && method == Method::GET {
        return Some(Route::PendingAsks);
    }
    if let Some(rest) = path.strip_prefix("/api/ai/web") {
        let parts: Vec<&str> = rest.split('/').skip(1).collect();
        return match (method.as_str(), parts.as_slice()) {
            ("GET", []) if rest.is_empty() => Some(Route::Web),
            ("POST", []) if rest.is_empty() => Some(Route::WebSave),
            ("POST", ["sites"]) => Some(Route::WebSiteAdd),
            ("POST", ["sites", "restore"]) => Some(Route::WebRestore),
            ("POST", ["sites", id]) => Some(Route::WebSite(num(id)?)),
            ("POST", ["sites", id, "delete"]) => Some(Route::WebSiteDelete(num(id)?)),
            ("POST", ["try"]) => Some(Route::WebTry),
            _ => None,
        };
    }
    let rest = path.strip_prefix("/api/ai/projects/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("GET", [pid, "entity-drafts"]) => Some(Route::EntityDrafts(num(pid)?)),
        ("POST", [pid, "entity-drafts"]) => Some(Route::EntityDraftNew(num(pid)?)),
        ("POST", [pid, "entity-drafts", "edit"]) => Some(Route::EntityDraftEdit(num(pid)?)),
        ("POST", [pid, "entity-drafts", did, "review"]) => Some(Route::EntityDraftReview(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "apply"]) => Some(Route::EntityDraftApply(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "unsave"]) => Some(Route::EntityDraftUnsave(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "rebase"]) => Some(Route::EntityDraftRebase(num(pid)?, num(did)?)),
        ("GET", [pid, "entity-drafts", did]) => Some(Route::EntityDraft(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did]) => Some(Route::EntityDraftSave(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "preview"]) => Some(Route::EntityDraftPreview(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "create"]) => Some(Route::EntityDraftCreate(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "delete"]) => Some(Route::EntityDraftDelete(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "run"]) => Some(Route::EntityDraftRun(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "stop"]) => Some(Route::EntityDraftStop(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "offer"]) => Some(Route::EntityDraftOffer(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "answers"]) => Some(Route::EntityDraftAnswers(num(pid)?, num(did)?)),
        ("POST", [pid, "entity-drafts", did, "idea"]) => Some(Route::EntityDraftIdea(num(pid)?, num(did)?)),
        ("GET", [pid, "think-levels"]) => Some(Route::ThinkLevels(num(pid)?)),
        ("GET", [pid, "style-guide"]) => Some(Route::StyleGuide(num(pid)?)),
        ("POST", [pid, "style-guide", act]) => Some(Route::StyleGuideAct(num(pid)?, ["scan", "stop", "resume", "accept", "discard", "save", "delete"].into_iter().find(|a| a == act)?)),
        ("GET" | "POST", [pid, "image-guides"]) => Some(Route::ImageGuides(num(pid)?)),
        ("POST", [pid, "image-guides", gid, "reset"]) if !gid.is_empty() && gid.len() <= 40 && gid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => Some(Route::ImageGuideReset(num(pid)?, gid.to_string())),
        ("GET" | "POST", [pid, "wb-settings"]) => Some(Route::WbSettings(num(pid)?)),
        ("POST", [pid, "duplicate"]) => Some(Route::Duplicate(num(pid)?)),
        ("GET", [pid, "sources"]) => Some(Route::List(num(pid)?)),
        ("POST", [pid, "sources"]) => Some(Route::Add(num(pid)?)),
        ("POST", [pid, "sources", sid]) => Some(Route::Update(num(pid)?, num(sid)?)),
        ("POST", [pid, "sources", sid, "delete"]) => Some(Route::Delete(num(pid)?, num(sid)?)),
        ("POST", [pid, "evidence"]) => Some(Route::Retrieve(num(pid)?)),
        ("POST", [pid, "player-evidence-preview"]) => Some(Route::PlayerEvidencePreview(num(pid)?)),
        ("GET", [pid, "artifacts"]) => Some(Route::ListArtifacts(num(pid)?)),
        ("POST", [pid, "artifacts"]) => Some(Route::AddArtifact(num(pid)?)),
        ("POST", [pid, "artifacts", aid, "delete"]) => Some(Route::DeleteArtifact(num(pid)?, num(aid)?)),
        ("POST", [pid, "audit"]) => Some(Route::Audit(num(pid)?)),
        ("POST", [pid, "audit", "run"]) => Some(Route::AuditRun(num(pid)?)),
        ("GET", [pid, "findings"]) => Some(Route::Findings(num(pid)?)),
        ("POST", [pid, "findings", fid]) => Some(Route::FindingDecide(num(pid)?, num(fid)?)),
        ("POST", [pid, "jobs", jid, "pause"]) => Some(Route::PauseJob(num(pid)?, num(jid)?)),
        ("GET", [pid, "live-start"]) => Some(Route::LiveState(num(pid)?)),
        ("POST", [pid, "live-start"]) => Some(Route::LiveStart(num(pid)?)),
        ("GET", [pid, "jobs", jid]) => Some(Route::JobDetail(num(pid)?, num(jid)?)),
        ("POST", [pid, "audit", "deep"]) => Some(Route::DeepAudit(num(pid)?)),
        ("POST", [pid, "audit", "deep", "estimate"]) => Some(Route::AuditEstimate(num(pid)?)),
        ("POST", [pid, "agent"]) => Some(Route::Agent(num(pid)?)),
        ("GET", [pid, "tools"]) => Some(Route::Tools(num(pid)?)),
        ("POST", [pid, "refresh"]) => Some(Route::Refresh(num(pid)?)),
        ("POST", [pid, "tools", name, "run"]) => Some(Route::RunTool(num(pid)?, name.to_string())),
        ("GET", [pid, "files"]) => Some(Route::Files(num(pid)?)),
        ("POST", [pid, "files"]) => Some(Route::FileCreate(num(pid)?)),
        ("GET", [pid, "files", fid, "download"]) => Some(Route::FileGet(num(pid)?, num(fid)?, false)),
        ("GET", [pid, "files", fid, "view"]) => Some(Route::FileGet(num(pid)?, num(fid)?, true)),
        ("POST", [pid, "files", fid, "delete"]) => Some(Route::FileDelete(num(pid)?, num(fid)?)),
        ("POST", [pid, "files", fid, "source"]) => Some(Route::FileUseAsSource(num(pid)?, num(fid)?)),
        ("POST", [pid, "files", fid, "unsource"]) => Some(Route::FileNotSource(num(pid)?, num(fid)?)),
        ("POST", [pid, "plan"]) => Some(Route::Plan(num(pid)?)),
        ("POST", [pid, "plan", "execute"]) => Some(Route::ExecutePlan(num(pid)?)),
        ("GET", [pid, "schedule"]) => Some(Route::Schedule(num(pid)?)),
        ("POST", [pid, "schedule"]) => Some(Route::Schedule(num(pid)?)),
        ("GET", [pid, "changes"]) => Some(Route::ListChanges(num(pid)?)),
        ("POST", [pid, "changes"]) => Some(Route::AddChange(num(pid)?)),
        ("POST", [pid, "changes", cid, "apply"]) => Some(Route::ApplyChange(num(pid)?, num(cid)?)),
        ("GET", [pid, "changes", cid, "diff"]) => Some(Route::ChangeDiff(num(pid)?, num(cid)?)),
        ("POST", [pid, "changes", "apply-many"]) => Some(Route::ApplyMany(num(pid)?)),
        ("POST", [pid, "changes", "undo-set"]) => Some(Route::UndoSet(num(pid)?)),
        ("POST", [pid, "drafts", "from-text"]) => Some(Route::DraftsFromText(num(pid)?)),
        ("POST", [pid, "suggest"]) => Some(Route::Suggest(num(pid)?)),
        ("POST", [pid, "batch"]) => Some(Route::BatchStart(num(pid)?)),
        ("GET", [pid, "thin"]) => Some(Route::Thin(num(pid)?)),
        ("POST", [pid, "thin"]) => Some(Route::ThinStart(num(pid)?)),
        ("POST", [pid, "changes", cid, "check"]) => Some(Route::CheckChange(num(pid)?, num(cid)?)),
        ("POST", [pid, "render-md"]) => Some(Route::RenderMd(num(pid)?)),
        ("POST", [pid, "long-text"]) => Some(Route::LongStart(num(pid)?)),
        ("POST", [pid, "length-estimate"]) => Some(Route::LengthEstimate(num(pid)?)),
        ("GET", [pid, "ask-stats"]) => Some(Route::AskStats(num(pid)?)),
        ("POST", [pid, "changes", cid, "edit"]) => Some(Route::EditChange(num(pid)?, num(cid)?)),
        ("POST", [pid, "changes", cid, "retarget"]) => Some(Route::RetargetChange(num(pid)?, num(cid)?)),
        ("POST", [pid, "changes", cid, "undo"]) => Some(Route::UndoChange(num(pid)?, num(cid)?)),
        ("POST", [pid, "changes", cid, "discard"]) => Some(Route::DiscardChange(num(pid)?, num(cid)?)),
        ("GET", [pid, "playbooks"]) => Some(Route::ListPlaybooks(num(pid)?)),
        ("POST", [pid, "playbooks", name, "run"]) => {
            Some(Route::RunPlaybook(num(pid)?, name.to_string()))
        }
        ("GET", [pid, "jobs"]) => Some(Route::ListJobs(num(pid)?)),
        ("POST", [pid, "jobs", jid, "cancel"]) => Some(Route::CancelJob(num(pid)?, num(jid)?)),
        ("POST", [pid, "jobs", jid, "answer"]) => Some(Route::AnswerJob(num(pid)?, num(jid)?, false)),
        ("POST", [pid, "jobs", jid, "skip"]) => Some(Route::AnswerJob(num(pid)?, num(jid)?, true)),
        ("POST", [pid, "jobs", jid, "restart"]) => Some(Route::RestartJob(num(pid)?, num(jid)?)),
        ("GET", [pid, "chats"]) => Some(Route::ListChats(num(pid)?)),
        ("GET", [pid, "tag-entities"]) => Some(Route::TagEntities(num(pid)?)),
        ("POST", [pid, "chats", cid, "primary"]) => Some(Route::ChatPrimary(num(pid)?, num(cid)?)),
        ("GET", [pid, "chats", cid]) => Some(Route::GetChat(num(pid)?, num(cid)?)),
        ("POST", [pid, "chats"]) => Some(Route::SaveChat(num(pid)?)),
        ("POST", [pid, "notes", "add"]) => Some(Route::NoteAdd(num(pid)?)),
        ("POST", [pid, "notes", "write"]) => Some(Route::NoteWrite(num(pid)?)),
        ("POST", [pid, "turns"]) => Some(Route::TurnStart(num(pid)?)),
        ("GET", [pid, "turns", tid]) => Some(Route::TurnGet(num(pid)?, num(tid)?)),
        ("POST", [pid, "turns", tid, "resume"]) => Some(Route::TurnResume(num(pid)?, num(tid)?)),
        ("POST", [pid, "turns", tid, "cancel"]) => Some(Route::TurnCancel(num(pid)?, num(tid)?)),
        ("POST", [pid, "turns", tid, "skip-look"]) => Some(Route::TurnSkipLook(num(pid)?, num(tid)?)),
        ("POST", [pid, "entity-drafts", did, "skip-look"]) => Some(Route::EntityDraftSkipLook(num(pid)?, num(did)?)),
        ("POST", [pid, "pictures", "look"]) => Some(Route::PictureLook(num(pid)?)),
        ("POST", [pid, "turns", tid, "answer"]) => Some(Route::TurnAnswer(num(pid)?, num(tid)?, false)),
        ("POST", [pid, "turns", tid, "answer", "change"]) => Some(Route::TurnAnswerChange(num(pid)?, num(tid)?)),
        ("POST", [pid, "turns", tid, "skip"]) => Some(Route::TurnAnswer(num(pid)?, num(tid)?, true)),
        ("POST", [pid, "turns", tid, "choose"]) => Some(Route::TurnChoose(num(pid)?, num(tid)?)),
        ("POST", [pid, "turns", tid, "variants", "stage"]) => Some(Route::TurnStageTakes(num(pid)?, num(tid)?)),
        ("POST", [pid, "turns", tid, "variants", "mix"]) => Some(Route::TurnMixTakes(num(pid)?, num(tid)?)),
        ("POST", [pid, "turns", tid, "variants", slot, "regenerate"]) => Some(Route::TurnRegenerate(num(pid)?, num(tid)?, num(slot)?)),
        ("POST", [pid, "chats", cid, "compact"]) => Some(Route::CompactChat(num(pid)?, num(cid)?)),
        ("GET", [pid, "chats", cid, "archive"]) => Some(Route::ChatArchive(num(pid)?, num(cid)?)),
        ("POST", [pid, "chats", cid, "summarise"]) => Some(Route::ChatSummarise(num(pid)?, num(cid)?)),
        ("POST", [pid, "chats", cid, "compact", "undo"]) => Some(Route::ChatUndoCompact(num(pid)?, num(cid)?)),
        ("POST", [pid, "chats", cid, "summary"]) => Some(Route::ChatEditSummary(num(pid)?, num(cid)?)),
        ("POST", [pid, "put", "preview"]) => Some(Route::PutPreview(num(pid)?)),
        ("POST", [pid, "put", "apply"]) => Some(Route::PutApply(num(pid)?)),
        ("POST", [pid, "put", "bulk"]) => Some(Route::PutBulk(num(pid)?)),
        ("GET", [pid, "put", "entities"]) => Some(Route::PutEntities(num(pid)?)),
        ("GET", [pid, "put", "fields", eid]) => Some(Route::PutFields(num(pid)?, num(eid)?)),
        ("POST", [pid, "chats", cid, "star"]) => Some(Route::ChatStar(num(pid)?, num(cid)?)),
        ("POST", [pid, "chats", cid, "delete"]) => Some(Route::DeleteChat(num(pid)?, num(cid)?)),
        ("POST", [pid, "media", "read"]) => Some(Route::MediaRead(num(pid)?)),
        ("GET", [pid, "media", "coverage"]) => Some(Route::MediaCoverage(num(pid)?)),
        ("GET", [pid, "media"]) => Some(Route::ListMedia(num(pid)?)),
        ("POST", [pid, "media"]) => Some(Route::AddMedia(num(pid)?)),
        ("POST", [pid, "media", mid, "delete"]) => Some(Route::DeleteMedia(num(pid)?, num(mid)?)),
        ("POST", [pid, "media", mid, "regenerate"]) => {
            Some(Route::RegenerateMedia(num(pid)?, num(mid)?))
        }
        ("POST", [pid, "media", mid, "attach"]) => Some(Route::AttachMedia(num(pid)?, num(mid)?)),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse_route(method, path).is_some()
}

/// Read the project's included sources again (web pages keep the text they have until refreshed by hand: no network here). Returns how many were read.
fn refresh_sources(db: &Connection, wid: i64, pid: i64, now: i64) -> usize {
    let ids: Vec<i64> = db.prepare("SELECT id FROM ai_project_sources WHERE project_id=?1 AND world_id=?2 AND included=1")
        .and_then(|mut st| st.query_map(params![pid, wid], |r| r.get::<_, i64>(0)).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    let mut read = 0;
    for sid in ids {
        let Some(row) = source_row(db, wid, pid, sid) else { continue };
        let kind = row["kind"].as_str().unwrap_or("");
        let reference = row["ref"].as_str().unwrap_or("");
        if kind == "web" {
            continue;
        }
        if let Some((title, _resolved_kind, excerpt)) = resolve_source(db, wid, kind, reference) {
            let snapshot = json!({"kind":kind,"ref":reference,"title":title,"excerpt":excerpt,"captured_at":now});
            let full = full_text_for(db, wid, kind, reference).unwrap_or_else(|| excerpt.clone());
            store_source_text(db, wid, pid, sid, &title, &excerpt, &snapshot, &full, now);
            read += 1;
        } else {
            let _ = db.execute("UPDATE ai_project_sources SET status='missing',updated_at=?1 WHERE id=?2 AND project_id=?3 AND world_id=?4", params![now, sid, pid, wid]);
        }
    }
    read
}

pub fn run_due_schedules(cfg: &Config) {
    let Some(db) = writes::open(cfg) else { return };
    let _ = crate::startup::ensure_world_workbench(&db);
    let now = now_secs();
    let rows = db
        .prepare(
            "SELECT world_id,project_id,mode,interval_hours,use_model,enabled_by
         FROM ai_project_schedules
         WHERE enabled=1 AND next_run_at>0 AND next_run_at<=?1",
        )
        .ok()
        .and_then(|mut st| {
            st.query_map(params![now], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)? != 0,
                    r.get::<_, i64>(5)?,
                ))
            })
            .ok()
            .map(|it| it.flatten().collect::<Vec<_>>())
        })
        .unwrap_or_default();
    for (wid, pid, mode, interval, use_model, enabled_by) in rows {
        // the schedule runs in the name of the GM who turned it on: one who is no longer GM, or a project that is gone, turns it off
        // (0: saved before this was kept; only GMs could save a schedule)
        if !project_exists(&db, wid, pid) || (enabled_by > 0 && !di::actor_is_gm(&db, enabled_by)) {
            let _ = db.execute("UPDATE ai_project_schedules SET enabled=0,next_run_at=0,updated_at=?1 WHERE world_id=?2 AND project_id=?3", params![now, wid, pid]);
            continue;
        }
        if mode == "audit" {
            // one already running or paused stands for this run
            let _ = findings::start(cfg, &db, wid, pid, use_model, "schedule");
        } else {
            refresh_sources(&db, wid, pid, now);
        }
        let next = now + interval.clamp(1, 168) * 3600;
        let _ = db.execute(
            "UPDATE ai_project_schedules SET last_run_at=?1,next_run_at=?2,updated_at=?3
             WHERE world_id=?4 AND project_id=?5",
            params![now, next, now, wid, pid],
        );
    }
}

fn schedule_row(db: &Connection, wid: i64, pid: i64) -> Option<Value> {
    db.query_row("SELECT enabled,mode,interval_hours,next_run_at,last_run_at,use_model,live_start FROM ai_project_schedules WHERE project_id=?1 AND world_id=?2", params![pid, wid], |r| {
        Ok(json!({"ok":true,"enabled":r.get::<_,i64>(0)?!=0,"mode":r.get::<_,String>(1)?,"interval_hours":r.get::<_,i64>(2)?,"next_run_at":r.get::<_,i64>(3)?,"last_run_at":r.get::<_,i64>(4)?,"use_model":r.get::<_,i64>(5)?!=0,"live_start":r.get::<_,i64>(6)?!=0}))
    }).optional().ok().flatten()
}

pub fn resume_interrupted_jobs(cfg: &Config) -> usize {
    let Some(db) = writes::open(cfg) else { return 0 };
    let rows: Vec<(i64, i64, i64, String)> = db
        .prepare(
            "SELECT id, world_id, project_id, playbook FROM ai_project_jobs
             WHERE status='interrupted' AND playbook IN ('agent','create_batch','long_text','fill_thin','style_guide')
               AND (playbook<>'style_guide' OR id=(SELECT MAX(s.id) FROM ai_project_jobs s WHERE s.world_id=ai_project_jobs.world_id AND s.playbook='style_guide'))
             ORDER BY id",
        )
        .and_then(|mut st| {
            st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))?
                .collect()
        })
        .unwrap_or_default();
    let mut resumed = 0;
    for (jid, wid, pid, playbook) in rows {
        let resume_key = format!("wb-auto-resume:{jid}");
        let previous = db
            .query_row("SELECT COALESCE(n,0) FROM shared_state WHERE key=?1", params![resume_key], |r| r.get::<_, i64>(0))
            .unwrap_or(0);
        if previous >= 3 {
            let _ = db.execute(
                "UPDATE ai_project_jobs SET status='error',error='This checkpoint was interrupted too many times; start a new run once the server is stable.',updated_at=?1 WHERE id=?2",
                params![now_secs(), jid],
            );
            continue;
        }
        let ok = match playbook.as_str() {
            "agent" => agent::resume_interrupted(cfg, &db, wid, pid, jid),
            "create_batch" => batch::resume(cfg, &db, wid, pid, jid).is_ok(),
            "long_text" => longtext::resume(cfg, &db, wid, pid, jid).is_ok(),
            "fill_thin" => thin::resume(cfg, &db, wid, pid, jid).is_ok(),
            "style_guide" => style_guide::resume(cfg, &db, wid, pid).status() == StatusCode::OK,
            _ => false,
        };
        if ok {
            let _ = db.execute(
                "INSERT INTO shared_state(key,n) VALUES(?1,1) ON CONFLICT(key) DO UPDATE SET n=n+1",
                params![resume_key],
            );
            resumed += 1;
        } else if db.query_row(
            "SELECT status FROM ai_project_jobs WHERE id=?1",
            params![jid],
            |r| r.get::<_, String>(0),
        ).is_ok_and(|status| status == "interrupted") {
            if playbook == "agent" && db.query_row(
                "SELECT result_json FROM ai_project_jobs WHERE id=?1",
                params![jid],
                |r| r.get::<_, String>(0),
            ).ok().and_then(|blob| serde_json::from_str::<Value>(&blob).ok())
                .is_some_and(|v| !v["state"]["pending_action"].is_null()) {
                continue;
            }
            let _ = db.execute(
                "UPDATE ai_project_jobs SET status='error',error='The saved job checkpoint could not be resumed.',updated_at=?1 WHERE id=?2",
                params![now_secs(), jid],
            );
        }
    }
    resumed
}

/// The read tools the HTTP tool route and the agent share: world-scoped queries that change nothing. `input` carries query / limit / entity_id / operation_id.
pub(crate) fn run_read_tool(db: &Connection, wid: i64, pid: i64, name: &str, input: &Value) -> Value {
    let query = input.get("query").and_then(Value::as_str).unwrap_or("").chars().take(500).collect::<String>();
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(20).clamp(1, 100) as usize;
    let operation_id = input.get("operation_id").and_then(Value::as_str).unwrap_or("").chars().take(128).collect::<String>();
    match name {
        "search_entities" => {
            // the Campaign Summary is AI output: the Workbench's search does not offer it (get_entity by id still can, marked)
            let mut st=db.prepare(&format!("SELECT id,name,kind,COALESCE(summary,'') FROM entities WHERE world_id=?1 AND (lower(name) LIKE lower(?2) OR lower(COALESCE(summary,'')) LIKE lower(?2)) AND {} LIMIT ?3", crate::campaign_summary::NOT_SUMMARY_SQL)).unwrap();
            let pattern = format!("%{}%", query);
            let rows=st.query_map(params![wid,pattern,limit],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"summary":r.get::<_,String>(3)?}))).and_then(|it|it.collect::<Result<Vec<_>,_>>()).unwrap_or_default();
            json!({"ok":true,"operation_id":operation_id,"entities":rows})
        }
        "get_entity" => {
            let id = input.get("entity_id").and_then(Value::as_i64).unwrap_or(0);
            match db.query_row("SELECT id,name,kind,COALESCE(summary,''),COALESCE(body,''),COALESCE(visible_to_players,1), COALESCE(tags,''), COALESCE(template_id,0), COALESCE(custom_fields_json,'{}') FROM entities WHERE id=?1 AND world_id=?2",params![id,wid],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"summary":r.get::<_,String>(3)?,"body":r.get::<_,String>(4)?,"visible_to_players":r.get::<_,i64>(5)?!=0,"ai_summary":crate::campaign_summary::is_summary_tag(&r.get::<_,String>(6)?),"template_id":r.get::<_,i64>(7)?,"custom_fields_json":r.get::<_,String>(8)?}))) {
                Ok(mut row)=>{ if row["ai_summary"]==json!(false) { row.as_object_mut().map(|o| o.remove("ai_summary")); } row["media"]=media::describe(db,wid,id);
                    // the stat block of an entity is in its custom fields: without this the Workbench cannot see or reuse one
                    let tpl = row["template_id"].as_i64().unwrap_or(0);
                    let fields = crate::entity_fields::entity_fields_text(db, tpl, row["custom_fields_json"].as_str().unwrap_or(""));
                    row.as_object_mut().map(|o| { o.remove("custom_fields_json"); o.insert("template".into(), json!(crate::entity_fields::template_name(db, tpl))); o.insert("fields_text".into(), json!(fields)); });
                    json!({"ok":true,"operation_id":operation_id,"entity":row}) },
                Err(_)=>json!({"ok":false,"operation_id":operation_id,"detail":"No such entity"})
            }
        }
        "search_facts" => {
            let mut st=db.prepare("SELECT id,content,COALESCE(visible_to_players,1) FROM facts WHERE world_id=?1 AND lower(content) LIKE lower(?2) LIMIT ?3").unwrap();
            let pattern = format!("%{}%", query);
            let rows=st.query_map(params![wid,pattern,limit],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"content":r.get::<_,String>(1)?,"visible_to_players":r.get::<_,i64>(2)?!=0}))).and_then(|it|it.collect::<Result<Vec<_>,_>>()).unwrap_or_default();
            json!({"ok":true,"operation_id":operation_id,"facts":rows})
        }
        "list_quests" => {
            let mut st=db.prepare("SELECT id,title,status,COALESCE(summary,'') FROM quests WHERE world_id=?1 AND (lower(title) LIKE lower(?2) OR lower(COALESCE(summary,'')) LIKE lower(?2)) LIMIT ?3").unwrap();
            let pattern = format!("%{}%", query);
            let rows=st.query_map(params![wid,pattern,limit],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"title":r.get::<_,String>(1)?,"status":r.get::<_,String>(2)?,"summary":r.get::<_,String>(3)?}))).and_then(|it|it.collect::<Result<Vec<_>,_>>()).unwrap_or_default();
            json!({"ok":true,"operation_id":operation_id,"quests":rows})
        }
        "get_rules" => {
            match db.query_row(
                "SELECT COALESCE(rules_md,'') FROM worlds WHERE id=?1",
                params![wid],
                |r| r.get::<_, String>(0),
            ) {
                Ok(rules) => {
                    json!({"ok":true,"operation_id":operation_id,"rules_md":rules})
                }
                Err(_) => {
                    json!({"ok":false,"operation_id":operation_id,"detail":"No rules source"})
                }
            }
        }
        "list_sessions" => {
            let mut st=db.prepare("SELECT id,session_num,title,COALESCE(summary,'') FROM game_sessions WHERE world_id=?1 AND (lower(title) LIKE lower(?2) OR lower(COALESCE(summary,'')) LIKE lower(?2)) ORDER BY session_num DESC LIMIT ?3").unwrap();
            let pattern = format!("%{}%", query);
            let rows=st.query_map(params![wid,pattern,limit],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"session_num":r.get::<_,i64>(1)?,"title":r.get::<_,String>(2)?,"summary":r.get::<_,String>(3)?}))).and_then(|it|it.collect::<Result<Vec<_>,_>>()).unwrap_or_default();
            json!({"ok":true,"operation_id":operation_id,"sessions":rows})
        }
        "search_project_sources" => evidence(db, wid, pid, &query, limit),
        _ => json!({"ok":false,"detail":"Unknown read tool"}),
    }
}

/// The project AI stats drafts land in: one per world, named "AI stats (drafts)", write policy forced to
/// propose_only. Its Drafts & Changes tab is the review screen for a bulk run too.
pub(crate) fn stats_project(db: &Connection, wid: i64) -> Option<i64> {
    if let Some(pid) = db.query_row("SELECT id FROM ai_projects WHERE world_id=?1 AND instructions_json LIKE '%\"ai_stats\"%' ORDER BY id LIMIT 1", params![wid], |r| r.get::<_, i64>(0)).optional().ok().flatten() {
        return Some(pid);
    }
    let now = now_secs();
    db.execute(
        "INSERT INTO ai_projects (world_id, name, notes, instructions_json, created_at, updated_at) VALUES (?1,'AI stats (drafts)','Drafts the AI wrote for entities. Nothing here is applied until the GM clicks Apply.','{\"system\":\"ai_stats\",\"write_policy\":\"propose_only\"}',?2,?2)",
        params![wid, now],
    ).ok()?;
    Some(db.last_insert_rowid())
}

/// Stage an AI stats draft. Same validation as `POST /changes`, from the stats route.
pub(crate) fn stage_stats(db: &Connection, wid: i64, input: &Value) -> Result<Value, (StatusCode, String)> {
    let pid = stats_project(db, wid).ok_or((StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the drafts project".to_string()))?;
    stage_change(db, wid, pid, input)
}

/// Stage one change into a named project — how the agent stages an `entity_stats` draft into its own project.
pub(crate) fn stage_change_in(db: &Connection, wid: i64, pid: i64, input: &Value) -> Result<Value, (StatusCode, String)> {
    stage_change(db, wid, pid, input)
}

/// What a staged change would write, as lines: the body as a compact diff, the fields as a table.
pub(crate) fn change_diff(db: &Connection, wid: i64, pid: i64, cid: i64) -> Option<Value> {
    let change = change_row(db, wid, pid, cid)?;
    let kind = change["kind"].as_str().unwrap_or("");
    if !matches!(kind, "entity" | "entity_stats") || change["action"].as_str() != Some("update") {
        return None;
    }
    let before = change["before"].clone();
    let payload = change["payload"].clone();
    let b = before.get("body").and_then(Value::as_str).unwrap_or("");
    let a = payload.get("body").and_then(Value::as_str).unwrap_or("");
    let mut out = Vec::new();
    if a != b {
        let d = crate::entity_history::compact_diff(&crate::entity_history::diff_lines(b, a), 2);
        out.push(json!({"field": "body", "lines": d}));
    }
    if kind == "entity_stats" {
        let old: Map<String, Value> = before.get("custom_fields_json").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let new = payload.get("custom_fields").and_then(Value::as_object).cloned().unwrap_or_default();
        let tpl = before.get("template_id").and_then(Value::as_i64).unwrap_or(0);
        let fields = crate::entity_fields::template_fields(db, payload.get("template_id").and_then(Value::as_i64).filter(|t| *t > 0).unwrap_or(tpl));
        let rows: Vec<Value> = fields.iter().filter_map(|f| {
            let o = old.get(&f.id).map(|v| v.to_string()).unwrap_or_default();
            let n = new.get(&f.id).map(|v| v.to_string()).unwrap_or_default();
            (o != n).then(|| json!({"id": f.id, "label": f.label, "before": o, "after": n}))
        }).collect();
        if !rows.is_empty() {
            out.push(json!({"field": "custom_fields", "rows": rows}));
        }
    }
    Some(json!({"ok": true, "changes": out}))
}

/// Stage one draft change (never applies it): the validation and the row `POST /changes` and the agent share. Err is the HTTP status and message.
fn stage_change(db: &Connection, wid: i64, pid: i64, input: &Value) -> Result<Value, (StatusCode, String)> {    let kind = input.get("kind").and_then(Value::as_str).unwrap_or("");
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("create");
    if !["entity", "entity_stats", "quest", "fact", "rule", "session", "random_table", notes::KIND].contains(&kind)
        || !["create", "update"].contains(&action)
        || (kind == "entity_stats" && action != "update")
        || (kind == notes::KIND && action != "create")
    {
        return Err((StatusCode::BAD_REQUEST, ("Unknown staged change kind/action").to_string()));
    }
    // an AI stats draft carries its own shape, checked here so applying it later cannot write anything odd
    let payload = input.get("payload").and_then(Value::as_object).cloned();
    let Some(mut payload) = payload else {
        return Err((StatusCode::BAD_REQUEST, ("payload must be a JSON object").to_string()));
    };
    if kind == "entity_stats" {
        if payload.get("body").and_then(Value::as_str).map(|b| b.chars().count() > 400_000).unwrap_or(true) {
            return Err((StatusCode::BAD_REQUEST, "payload.body must be the entity's whole text (at most 400,000 characters)".to_string()));
        }
        if !payload.get("custom_fields").map(|v| v.is_object()).unwrap_or(false) {
            return Err((StatusCode::BAD_REQUEST, "payload.custom_fields must be an object".to_string()));
        }
        if payload.contains_key("template_id") && !matches!(payload.get("template_id"), Some(Value::Null) | Some(Value::Number(_))) {
            return Err((StatusCode::BAD_REQUEST, "payload.template_id must be a number or null".to_string()));
        }
    }
    // a new entity's kind must be one this world knows ("npc", "monster", "place" ... are mapped to the real ones)
    if kind == "entity" && action == "create" {
        if let Some(asked) = payload.get("kind").and_then(Value::as_str).map(str::trim).filter(|k| !k.is_empty()) {
            if normalize_entity_kind(db, wid, asked).is_none() {
                return Err((StatusCode::BAD_REQUEST, (&format!("Unknown entity kind \"{asked}\": use one of this world's kinds (character, location, organization, creature, event, item ...)")).to_string()));
            }
        }
    }
    // (WB-04) one shape for every entity draft: cleaned fields, and a warning for everything that was changed or left out
    let mut checks = json!({});
    // a note draft: the entry must be in this world and the note must say something (notes.rs)
    if kind == notes::KIND {
        let entity = input.get("ref").and_then(Value::as_str).and_then(|r| r.trim().parse::<i64>().ok()).unwrap_or(0);
        (payload, checks) = notes::draft_of(db, wid, entity, &payload)?;
    }
    if kind == "entity" {
        let gave_body = payload.get("body").and_then(Value::as_str).is_some_and(|b| !b.trim().is_empty());
        let (clean_payload, found) = drafts::normalize_entity(db, wid, pid, &payload, action == "create");
        payload = clean_payload;
        checks = found;
        if action == "update" {
            // a model writes from the plain reading of styled text, and must not replace it without anyone asking (nd-render plain.rs)
            let id = input.get("ref").and_then(Value::as_str).and_then(|r| r.trim().parse::<i64>().ok()).unwrap_or(0);
            let now = drafts::entity_now(db, wid, id);
            for key in ["name", "summary", "body", "aliases"] {
                if let (Some(old), Some(new)) = (now[key].as_str(), payload.get(key).and_then(Value::as_str)) {
                    let kept = nd_render::plain::restyle(old, new);
                    if kept != new {
                        payload.insert(key.into(), json!(kept));
                    }
                }
            }
            let id = input.get("ref").and_then(Value::as_str).and_then(|r| r.trim().parse::<i64>().ok()).unwrap_or(0);
            let old: String = db.query_row("SELECT COALESCE(body,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).unwrap_or_default();
            if let Some(new) = payload.get("body").and_then(Value::as_str).map(str::to_string) {
                if !gave_body {
                    // only `secrets` were given: they are added to the text, never put in its place
                    payload.insert("body".into(), json!(format!("{}{}{new}", old.trim_end(), if old.trim().is_empty() { "" } else { "\n\n" })));
                } else if input.get("keep_hidden").and_then(Value::as_bool) == Some(true) {
                    let (body, kept, told) = drafts::keep_hidden(&old, &new);
                    let mut warn = checks["warnings"].as_array().cloned().unwrap_or_default();
                    if kept {
                        payload.insert("body".into(), json!(body));
                        warn.push(json!("The new text left out a hidden block the entity has, so it was kept at the end."));
                    }
                    if told {
                        warn.push(json!("The new public text tells something that was hidden: check it."));
                    }
                    if !warn.is_empty() {
                        checks["warnings"] = json!(warn);
                    }
                }
            }
        }
        // (WB-06) the likely duplicates, from the world and from this project's other pending drafts: shown before Apply, never a refusal here
        if action == "create" {
            let hits = drafts::dupes(db, wid, pid, &payload, 0);
            if !hits.is_empty() {
                checks["dupes"] = json!(hits);
            }
        }
    }
    let title = clean(
        input
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Untitled draft"),
        256,
    );
    let reference = clean(input.get("ref").and_then(Value::as_str).unwrap_or(""), 64);
    let operation_id = clean(
        input
            .get("operation_id")
            .and_then(Value::as_str)
            .unwrap_or(""),
        128,
    );
    if !operation_id.is_empty() {
        if let Some(existing) = db.query_row(
            "SELECT id FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND operation_id=?3",
            params![pid, wid, operation_id],
            |r| r.get::<_, i64>(0),
        ).optional().ok().flatten() {
            if let Some(row) = change_row(db, wid, pid, existing) {
                let mut value = list_changes(db, wid, pid);
                value["replayed"] = row;
                return Ok(value);
            }
        }
    }
    let payload_map = payload.clone();
    let payload_text = nd_render::py_dumps_compact(&Value::Object(payload));
    let mut before = json!({});
    if action == "update" {
        let id = reference.parse::<i64>().unwrap_or(0);
        before = match kind {
            "entity" => Some(drafts::entity_now(db, wid, id)).filter(|v| !v.is_null()).unwrap_or(json!({})),
            "entity_stats" => db.query_row(
                "SELECT name, COALESCE(body,''), COALESCE(custom_fields_json,'{}'), COALESCE(template_id,0), COALESCE(updated_at,'') FROM entities WHERE id=?1 AND world_id=?2",
                params![id,wid],
                |r| Ok(json!({"name":r.get::<_,String>(0)?,"body":r.get::<_,String>(1)?,"custom_fields_json":r.get::<_,String>(2)?,"template_id":r.get::<_,i64>(3)?,"updated_at":r.get::<_,String>(4)?}))
            ).optional().ok().flatten().unwrap_or(json!({})),
            "quest" => db.query_row(
                "SELECT title, COALESCE(summary,''), COALESCE(body,''), COALESCE(status,''), COALESCE(category,''), COALESCE(visible_to_players,1)
                 FROM quests WHERE id=?1 AND world_id=?2",
                params![id,wid],
                |r| Ok(json!({"title":r.get::<_,String>(0)?,"summary":r.get::<_,String>(1)?,"body":r.get::<_,String>(2)?,"status":r.get::<_,String>(3)?,"category":r.get::<_,String>(4)?,"visible_to_players":r.get::<_,i64>(5)?!=0}))
            ).optional().ok().flatten().unwrap_or(json!({})),
            "fact" => db.query_row(
                "SELECT content, COALESCE(visible_to_players,1) FROM facts WHERE id=?1 AND world_id=?2",
                params![id,wid],
                |r| Ok(json!({"content":r.get::<_,String>(0)?,"visible_to_players":r.get::<_,i64>(1)?!=0}))
            ).optional().ok().flatten().unwrap_or(json!({})),
            "rule" => db.query_row(
                "SELECT COALESCE(rules_md,'') FROM worlds WHERE id=?1",
                params![wid],
                |r| Ok(json!({"rules_md":r.get::<_,String>(0)?}))
            ).optional().ok().flatten().unwrap_or(json!({})),
            "session" => db.query_row(
                "SELECT title,COALESCE(summary,''),COALESCE(prep_json,'{}') FROM game_sessions WHERE id=?1 AND world_id=?2",
                params![id,wid],
                |r| Ok(json!({"title":r.get::<_,String>(0)?,"summary":r.get::<_,String>(1)?,"prep":r.get::<_,String>(2)?}))
            ).optional().ok().flatten().unwrap_or(json!({})),
            "random_table" => db.query_row(
                "SELECT name,COALESCE(description,''),COALESCE(entries_json,'[]') FROM random_tables WHERE id=?1 AND (world_id=?2 OR world_id IS NULL)",
                params![id,wid],
                |r| Ok(json!({"name":r.get::<_,String>(0)?,"description":r.get::<_,String>(1)?,"entries":r.get::<_,String>(2)?}))
            ).optional().ok().flatten().unwrap_or(json!({})),
            _ => json!({}),
        };
    }
    // the card says before Apply what an update would not take
    if kind == "entity" && action == "update" {
        let id = reference.parse::<i64>().unwrap_or(0);
        if let Some(plan) = update::plan(db, wid, id, &payload_map, write_policy(db, wid, pid) == "auto_apply", &sets::Scope::of(db, wid, pid, 0)) {
            let mut map = checks.as_object().cloned().unwrap_or_default();
            update::listed(&mut map, &payload_map, Some(&plan));
            checks = Value::Object(map);
        }
    }
    let before_text = nd_render::py_dumps_compact(&before);
    let ok = db.execute(
        "INSERT INTO ai_project_changes
         (world_id, project_id, operation_id, kind, action, ref, title, payload_json, before_json, status, created_at, updated_at, checks_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'draft',?10,?11,?12)",
        params![wid, pid, operation_id, kind, action, reference, title, payload_text, before_text, now_secs(), now_secs(), if checks.as_object().is_some_and(|c| !c.is_empty()) { checks.to_string() } else { String::new() }],
    ).is_ok();
    if !ok {
        return Err((StatusCode::CONFLICT, ("That operation id is already used").to_string()));
    }
    Ok(list_changes(db, wid, pid))
}

/// How hard the AI thinks for a Workbench job. The levels are the model's own: `off` plus whatever its template knows (Settings > the model's override >
/// "Thinking levels", e.g. `off, low, medium, high, max`; `off, low, medium, high` when none are set). The level is sent to the model as it is spelled; how
/// much extra work the Workbench does (see think.rs) follows the level's place in the list: the on-levels are cut into thirds (`tier_of`: low / medium / high;
/// Inkling's minimal, low = low, medium, high = medium, xhigh, max = high). Asked per job (`think`), else the project's default (`instructions.think`), else off.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Think {
    pub on: bool,
    /// the level as the model knows it ("" when off)
    pub effort: String,
    /// keep earlier reasoning in the history (the template's `preserve_thinking`)
    pub preserve: bool,
    /// the sampling the user asked for in the Workbench (the project's, over which a request's one-off), empty = the layers below
    pub sampling: Map<String, Value>,
    tier: &'static str,
    /// "Extra thinking passes" was ticked: written notes even for a model that thinks by itself
    pub extra_passes: bool,
    /// the small-model mode choice of the project ("", "auto", "on", "compact", "off"): it decides the model's tier (light.rs)
    pub light: String,
}

impl Default for Think {
    fn default() -> Self {
        Think { on: false, effort: String::new(), preserve: false, sampling: Map::new(), tier: "off", extra_passes: false, light: String::new() }
    }
}

/// The levels of the model the Workbench talks to.
pub(crate) fn current_levels(db: &Connection) -> Vec<String> {
    levels_of(crate::ai::backend(db))
}

fn levels_of(backend: Option<crate::ai::Backend>) -> Vec<String> {
    match backend {
        Some(b) => model_levels(&b, &b.model),
        None => DEFAULT_LEVELS.iter().map(|s| s.to_string()).collect(),
    }
}

pub(crate) const DEFAULT_LEVELS: [&str; 4] = ["off", "low", "medium", "high"];

/// What Unsloth Studio says about the loaded model (GET /api/inference/status), by model name; filled by `refresh_levels`. A field it does not report is
/// `None` / empty, meaning "unknown", never "no".
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ModelFacts {
    /// the quant of the file that is loaded (`gguf_variant`, e.g. `UD-IQ3_XXS`)
    pub variant: Option<String>,
    // (dead code until the items that use them: pictures LM-21, placement LM-12, warnings LM-14)
    #[allow(dead_code)]
    pub is_vision: Option<bool>,
    #[allow(dead_code)]
    pub context: Option<i64>,
    pub effort_levels: Vec<String>,
    #[allow(dead_code)]
    pub n_moe_layers: Option<i64>,
    #[allow(dead_code)]
    pub speculative_type: Option<String>,
    /// can thinking be turned off (not when the template always thinks)
    #[allow(dead_code)]
    pub thinking_switchable: Option<bool>,
}

static STUDIO_FACTS: std::sync::Mutex<Vec<(String, ModelFacts, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

/// The last part of a model name, lower case (`unsloth/Qwen4-GGUF` and `qwen4-gguf` are one model)
fn name_tail(model: &str) -> String {
    model.rsplit('/').next().unwrap_or(model).to_lowercase()
}

/// Do two names mean the same loaded model: one's tail inside the other (the configured name, and the id Studio resolves it to)
fn same_model(a: &str, b: &str) -> bool {
    let (x, y) = (name_tail(a), name_tail(b));
    !x.is_empty() && !y.is_empty() && (a.to_lowercase().contains(&y) || x.contains(&y) || y.contains(&x))
}

/// The facts Studio reported for `model` (None when it has not been asked): those kept under exactly that name, else the latest kept under a name that
/// means the same model (they are stored under the configured name and asked for by the resolved id too)
pub(crate) fn model_facts(model: &str) -> Option<ModelFacts> {
    let c = STUDIO_FACTS.lock().ok()?;
    c.iter().find(|e| e.0 == model).or_else(|| c.iter().rev().find(|e| e.1 != ModelFacts::default() && same_model(&e.0, model))).map(|e| e.1.clone())
}

/// What a status answer says about `model`: `Some(facts)` when it is the loaded one, `Some(empty)` when another model is active (its facts are forgotten),
/// `None` when nothing is loaded, so the earlier answer stands.
fn facts_from_status(st: &Value, model: &str) -> Option<ModelFacts> {
    let active = st.get("active_model").and_then(Value::as_str).unwrap_or("").to_lowercase();
    if active.is_empty() { return None; }
    let tail = |m: &str| m.rsplit('/').next().unwrap_or(m).to_lowercase();
    if !(active.contains(&tail(model)) || tail(model).contains(&tail(&active))) { return Some(ModelFacts::default()); }
    let text = |k: &str| st.get(k).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(|t| t.chars().take(80).collect::<String>());
    let count = |k: &str| st.get(k).and_then(Value::as_i64).filter(|n| *n > 0);
    let flag = |k: &str| st.get(k).and_then(Value::as_bool);
    let raw: Vec<&str> = st.get("reasoning_effort_levels").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    Some(ModelFacts {
        variant: text("gguf_variant"),
        is_vision: flag("is_vision"),
        // the window Studio really runs this model with (its live context length, else the most it could hold)
        context: count("context_length").or_else(|| count("max_context_length")),
        effort_levels: normalize_levels(raw),
        n_moe_layers: count("n_moe_layers"),
        speculative_type: text("speculative_type"),
        thinking_switchable: if flag("supports_reasoning") == Some(false) { Some(false) } else { flag("reasoning_always_on").map(|always| !always) },
    })
}

/// Ask Studio (GET /api/inference/status) about the loaded model and remember it for `model_facts` / `model_levels`; also sizes the prompts to its window.
/// Best effort: an old Studio, a model being loaded, or no answer leaves the earlier facts in place. Re-asked at most every 30 s.
pub(crate) async fn refresh_levels(b: &crate::ai::Backend, model: &str) {
    if let Some(e) = STUDIO_FACTS.lock().ok().and_then(|c| c.iter().find(|e| e.0 == model).map(|e| e.2)) {
        if e.elapsed() < std::time::Duration::from_secs(30) { return; }
    }
    let stamp = |facts: ModelFacts| { if let Ok(mut c) = STUDIO_FACTS.lock() { c.retain(|e| e.0 != model); c.push((model.to_string(), facts, std::time::Instant::now())); } };
    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), crate::ai::studio_get(b, "/api/inference/status")).await;
    // whatever name was asked about, Studio answers with the model it holds: its profile, quant and levels are the ones that count (model_profile::detected)
    let facts = match answer {
        Ok(Ok(st)) => {
            let loaded = st.get("active_model").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
            crate::model_profile::note_loaded(model, &loaded);
            facts_from_status(&st, if loaded.is_empty() { model } else { &loaded })
        }
        _ => None,
    };
    let Some(facts) = facts else { stamp(model_facts(model).unwrap_or_default()); return };
    if let Some(w) = facts.context { crate::ai::set_studio_window(w); }
    stamp(facts);
}

/// Every minute: ask Studio which window and effort levels the loaded chat model has, so recaps, chunking and the context meter are sized to the real window
/// (a 64k model is not a 32k one). Does nothing without a Studio key.
pub async fn keep_window_fresh(cfg: std::sync::Arc<Config>) {
    loop {
        let c = cfg.clone();
        let b = tokio::task::spawn_blocking(move || crate::writes::open(&c).and_then(|d| crate::ai::backend(&d))).await.ok().flatten();
        if let Some(b) = b {
            let m = b.model.clone();
            refresh_levels(&b, &m).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

fn studio_levels(model: &str) -> Vec<String> {
    model_facts(model).map(|f| f.effort_levels).unwrap_or_default()
}

/// The on-levels of a raw list (Studio's, the model's own, the profile's) as nd-world shows them: Studio's order, lower case, no duplicates, and neither `off`
/// nor `none` (those are the Off entry, which `model_levels` puts first). At most 7 on-levels (Inkling has 6: minimal, low, medium, high, xhigh, max).
pub(crate) fn normalize_levels<'a>(raw: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in raw {
        let l = crate::ai::clean_effort(l);
        if l.is_empty() || l == "off" || l == "none" || out.contains(&l) { continue; }
        if out.len() < 7 { out.push(l); }
    }
    out
}

/// How much extra work position `pos` of `n` on-levels does: the list is cut into thirds by the middle of each place, so minimal / low are the low tier,
/// medium / high the medium tier and xhigh / max the high tier for Inkling's six; one level is `medium`, two are low and high, three are low / medium / high.
pub(crate) fn tier_of(pos: usize, n: usize) -> &'static str {
    if n <= 1 { return "medium"; }
    match (2 * pos + 1) * 3 / (2 * n) { 0 => "low", 1 => "medium", _ => "high" }
}

/// The thinking levels of a model and where they came from ("model" = its own list in Settings, "studio", "profile", "default"). `off` is always the first;
/// a `none` anywhere in a source list is that Off entry, never an on-level.
pub(crate) fn model_levels_from(b: &crate::ai::Backend, model: &str) -> (Vec<String>, &'static str) {
    let own = b.per_model.get(model).and_then(|m| m.get("thinking_levels")).and_then(Value::as_array).map(|a| normalize_levels(a.iter().filter_map(Value::as_str))).filter(|l| !l.is_empty());
    let studio = studio_levels(model);
    let prof = crate::model_profile::active(&b.per_model, model).filter(|p| !p.effort_levels.is_empty());
    let (on, from): (Vec<String>, &'static str) = if let Some(l) = own { (l, "model") }
        else if !studio.is_empty() { (studio, "studio") }
        else if let Some(p) = prof { (normalize_levels(p.effort_levels.iter().copied()), "profile") }
        else { (DEFAULT_LEVELS[1..].iter().map(|s| s.to_string()).collect(), "default") };
    let mut out = vec!["off".to_string()];
    out.extend(on);
    (out, from)
}

/// The thinking levels of a model: its own list, else what Studio reported for it, else its profile's, else off / low / medium / high. `off` is always the first.
pub(crate) fn model_levels(b: &crate::ai::Backend, model: &str) -> Vec<String> {
    model_levels_from(b, model).0
}

impl Think {
    /// Saved on a job that stopped to ask the GM, so the job that carries on thinks exactly as it did.
    pub(crate) fn to_value(&self) -> Value {
        json!({"on": self.on, "effort": self.effort, "preserve": self.preserve, "sampling": self.sampling, "tier": self.tier, "extra_passes": self.extra_passes, "light": self.light})
    }

    pub(crate) fn from_value(v: &Value) -> Think {
        let tier = match v.get("tier").and_then(Value::as_str).unwrap_or("off") {
            "low" => "low",
            "medium" => "medium",
            "high" => "high",
            _ => "off",
        };
        Think { on: v.get("on").and_then(Value::as_bool).unwrap_or(false), effort: v.get("effort").and_then(Value::as_str).unwrap_or("").to_string(), preserve: v.get("preserve").and_then(Value::as_bool).unwrap_or(false), sampling: v.get("sampling").cloned().and_then(|x| x.as_object().cloned()).unwrap_or_default(), tier,
            extra_passes: v.get("extra_passes").and_then(Value::as_bool).unwrap_or(false), light: v.get("light").and_then(Value::as_str).unwrap_or("").to_string() }
    }

    /// A level of `levels` (any case), or the nearest one for a standard name the model lacks; `None` for anything else.
    pub(crate) fn level(s: &str, levels: &[String]) -> Option<Think> {
        let l = crate::ai::clean_effort(s);
        if l.is_empty() || l == "off" || l == "none" {
            return Some(Think::default());
        }
        let on_levels: Vec<&String> = levels.iter().filter(|x| x.as_str() != "off").collect();
        // a level the model lacks (saved on another model) becomes its nearest one, higher on a tie
        let l = if on_levels.iter().any(|x| **x == l) { l } else { crate::model_profile::nearest_level(&l, on_levels.iter().map(|s| s.as_str()))?.to_string() };
        let pos = on_levels.iter().position(|x| **x == l)?;
        let n = on_levels.len();
        let tier = tier_of(pos, n);
        Some(Think { on: true, effort: l, preserve: false, sampling: Map::new(), tier, ..Think::default() })
    }
    /// The job's own choice (a level string, or true/false), if it made one.
    pub(crate) fn asked(v: Option<&Value>, levels: &[String]) -> Option<Think> {
        match v? {
            Value::String(s) => Think::level(s, levels),
            Value::Bool(true) => Think::level(levels.iter().find(|l| l.as_str() != "off").map(String::as_str).unwrap_or("medium"), levels),
            Value::Bool(false) => Some(Think::default()),
            _ => None,
        }
    }
    /// The job's level and preserve flag: what the request says (`think`, `preserve_thinking`), else the project's defaults.
    pub(crate) fn for_project(db: &Connection, wid: i64, pid: i64, input: &Map<String, Value>) -> Think {
        let levels = levels_of(settings::backend_for(db, wid, pid));
        let raw: String = db.query_row("SELECT COALESCE(instructions_json,'{}') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default();
        let ins: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
        // what this job says, else what the GM last chose for the project, else the project's default
        let run = settings::project_run(db, wid, pid);
        let mut t = Think::asked(input.get("think"), &levels).or_else(|| Think::asked(run.get("think"), &levels)).or_else(|| Think::asked(ins.get("think"), &levels)).unwrap_or_default();
        t.preserve = match input.get("preserve_thinking") {
            Some(Value::Bool(b)) => *b,
            _ => run.get("preserve").or_else(|| ins.get("preserve_thinking")).and_then(Value::as_bool).unwrap_or(false),
        };
        t.sampling = settings::explicit(db, wid, pid, input);
        t.extra_passes = input.get("extra_passes").or_else(|| run.get("extra_passes")).and_then(Value::as_bool).unwrap_or(false);
        t.light = input.get("light").and_then(Value::as_str).map(str::to_string)
            .or_else(|| settings::project_composer(db, wid, pid).get("light").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
        t
    }
    /// The tier that decides how much extra work is done: off / low / medium / high.
    pub(crate) fn name(&self) -> &str {
        self.tier
    }    /// The level as the model knows it, for display.
    pub(crate) fn label(&self) -> &str {
        if self.on { &self.effort } else { "off" }
    }
    /// The request options that switch thinking on (and its level), with the headroom for the reasoning.
    pub(crate) fn extra(&self, b: &crate::ai::Backend) -> Map<String, Value> {
        let mut m = Map::new();
        if self.on {
            m.extend(b.thinking_predict());
            m.insert("_effort".into(), json!(self.effort));
            if self.preserve {
                m.insert("_preserve".into(), json!(true));
            }
        }
        // the user's own sampling wins over everything (the output cap too, over the thinking headroom)
        m.extend(self.sampling.iter().map(|(k, v)| (k.clone(), v.clone())));
        if self.sampling.contains_key("num_predict") {
            m.insert("_user_cap".into(), json!(true));
        }
        m
    }
    /// A deeper level reads more evidence and lets the agent take more steps (and think.rs does more passes), so the results really differ.
    pub(crate) fn evidence_limit(&self, base: usize) -> usize {
        match self.name() { "low" => base + 2, "medium" => base + 6, "high" => base + 12, _ => base }
    }
    pub(crate) fn default_steps(&self) -> i64 {
        match self.name() { "medium" => 8, "high" => 12, _ => 6 }
    }
    /// `low`: the model is asked to do some reasoning itself, in the open, before it answers (`off` is a plain pass; `medium` and `high` have their own passes).
    pub(crate) fn method(&self) -> &'static str {
        if self.name() != "low" {
            ""
        } else {
            "\n\nMethod: before you answer, work through the task step by step inside <think>...</think>: list what the evidence says, check each claim you are about to make against it, look for contradictions and gaps, and decide what is unknown. Then give only the finished answer after the closing tag."
        }
    }
}

/// The project's write policy from its instructions: "propose_only" (default), "draft_on_approval" or "auto_apply".
pub(crate) fn write_policy(db: &Connection, wid: i64, pid: i64) -> String {
    let raw: String = db.query_row("SELECT COALESCE(instructions_json,'{}') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default();
    serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.get("write_policy").and_then(Value::as_str).map(str::to_string)).unwrap_or_else(|| "propose_only".into())
}

/// WB-02: is a newly created row shown to players? Only an explicit `true` (a real boolean) counts, never under auto-apply; a string such as "true" is a suggestion kept in the draft.
pub(crate) fn created_visible(payload: &serde_json::Map<String, Value>, auto_apply: bool) -> bool {
    !auto_apply && payload.get("visible_to_players").and_then(Value::as_bool) == Some(true)
}

/// Apply one staged change (the `POST /changes/{id}/apply` route's work, also used by the agent when the project auto-applies): a normal row of the right kind is
/// written, the change is marked applied and keeps what it replaced (`before_json`) so it can be undone. The answer is the route's response.
pub(crate) fn apply_change_response(db: &Connection, wid: i64, pid: i64, cid: i64) -> Response<Body> {
    apply_change_by(db, wid, pid, cid, 0)
}

/// `apply_change_response` for a known GM (the author of the notes the apply writes)
pub(crate) fn apply_change_by(db: &Connection, wid: i64, pid: i64, cid: i64, user_id: i64) -> Response<Body> {
    let auto = write_policy(db, wid, pid) == "auto_apply";
    apply_change_as(db, wid, pid, cid, user_id, auto)
}

/// `auto` false: a GM chose what this change says about visibility (the Entities tab's own box), so the project's auto-apply does not override it
fn apply_change_as(db: &Connection, wid: i64, pid: i64, cid: i64, user_id: i64, auto: bool) -> Response<Body> {
    if !project_exists(&db, wid, pid) {
        return detail(StatusCode::NOT_FOUND, "No such project in this world");
    }
    let Some(change) = change_row(&db, wid, pid, cid) else {
        return detail(StatusCode::NOT_FOUND, "No such change");
    };
    if change["status"].as_str() == Some("applied") {
        return reply(StatusCode::OK, &list_changes(&db, wid, pid));
    }
    let kind = change["kind"].as_str().unwrap_or("");
    let action = change["action"].as_str().unwrap_or("");
    let reference = change["ref"].as_str().unwrap_or("");
    let payload = change["payload"].as_object().cloned().unwrap_or_default();
    let mut result_ref = String::new();
    let mut before = json!({});
    let now = now_secs();
    let now_text = crate::orm::now_stamp();
    // (WB-02) a row the Workbench creates is GM-only unless the draft says `true` as a real boolean AND the project does not auto-apply
    // (WB-05) what Apply wrote, kept with the change so an undo can tell whether anything happened to it since
    let mut applied_info = Value::Null;
    // what an update would not apply, rewritten with the change
    let mut left_out: Option<Option<Value>> = None;
    // (sets.rs) connections to drafts that still wait, and those made to entries of the same set
    let mut waiting: Vec<Value> = Vec::new();
    let mut shared: Vec<(i64, i64)> = Vec::new();
    let apply_result: Result<(), String> = match (kind, action) {
        ("entity", "create") => {
            if payload.get("name").and_then(Value::as_str).unwrap_or("").trim().is_empty() {
                return detail(StatusCode::BAD_REQUEST, "Entity name is required");
            }
            let visible = created_visible(&payload, auto);
            match drafts::apply_create(db, wid, pid, cid, user_id, change["title"].as_str().unwrap_or(""), &payload, visible) {
                Ok(c) => {
                    result_ref = c.id.to_string();
                    let note_ids: Vec<i64> = c.notes.iter().map(|n| n.0).collect();
                    let note_texts: Map<String, Value> = c.notes.into_iter().map(|(id, text)| (id.to_string(), json!(text))).collect();
                    applied_info = json!({"updated_at": c.updated_at, "note_id": c.note_id, "note_ids": note_ids, "note_texts": note_texts, "relations": c.relations});
                    left_out = Some((!c.not_applied.is_empty()).then(|| Value::Array(c.not_applied)));
                    waiting = c.waiting;
                    shared = c.shared;
                    Ok(())
                }
                Err(e) if e.starts_with("Unknown entity kind") => return detail(StatusCode::BAD_REQUEST, &e),
                Err(e) => Err(e),
            }
        }
        (notes::KIND, "create") => {
            let entity = reference.parse::<i64>().unwrap_or(0);
            // (notes.rs) players see it only when the draft says so and, in an auto-applying project, the GM has looked at that choice
            let checks = &change["checks"];
            let chosen = checks["edited"] == true || checks["visibility_chosen"] == true;
            let visible = payload.get("visible_to_players").and_then(Value::as_bool) == Some(true) && (!auto || chosen);
            notes::apply(db, wid, entity, user_id, &payload, visible).map(|info| {
                result_ref = entity.to_string();
                applied_info = info;
            })
        }
        ("quest", "create") => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if title.is_empty() {
                return detail(StatusCode::BAD_REQUEST, "Quest title is required");
            }
            let summary = payload.get("summary").and_then(Value::as_str).unwrap_or("");
            let body = payload.get("body").and_then(Value::as_str).unwrap_or("");
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("active");
            let category = payload
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("main");
            let visible = created_visible(&payload, auto);
            match db.execute(
                "INSERT INTO quests (world_id, title, summary, body, status, category, visible_to_players, created_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![wid, title, summary, body, status, category, visible as i64, now_text, now_text],
            ) { Ok(_) => { result_ref = db.last_insert_rowid().to_string(); applied_info = json!({"updated_at": drafts::stamp(db, "quests", db.last_insert_rowid())}); Ok(()) }, Err(e) => Err(e.to_string()) }
        }
        ("fact", "create") => {
            let content = payload
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if content.is_empty() {
                return detail(StatusCode::BAD_REQUEST, "Fact content is required");
            }
            let visible = created_visible(&payload, auto);
            match db.execute(
                "INSERT INTO facts (world_id, content, visible_to_players, created_at, updated_at)
                 VALUES (?1,?2,?3,?4,?5)",
                params![wid, content, visible as i64, now_text, now_text],
            ) { Ok(_) => { result_ref = db.last_insert_rowid().to_string(); applied_info = json!({"updated_at": drafts::stamp(db, "facts", db.last_insert_rowid())}); Ok(()) }, Err(e) => Err(e.to_string()) }
        }
        ("rule", "create") => {
            // (WB-03) a new rules draft ADDS a section; it never replaces the world's rules. What was there is kept for the undo.
            let added = payload.get("rules_md").and_then(Value::as_str).unwrap_or("").chars().take(20000).collect::<String>();
            let old: Option<String> = db.query_row("SELECT COALESCE(rules_md,'') FROM worlds WHERE id=?1", params![wid], |r| r.get(0)).optional().ok().flatten();
            match old {
                None => Err("No such world".into()),
                Some(old) => {
                    let section = if added.trim_start().starts_with('#') { added.trim().to_string() } else { format!("## {}\n\n{}", change["title"].as_str().unwrap_or("New rules").trim(), added.trim()) };
                    let new = if old.trim().is_empty() { format!("{section}\n") } else { format!("{}\n\n{section}\n", old.trim_end()) };
                    match db.execute("UPDATE worlds SET rules_md=?1 WHERE id=?2", params![new, wid]) {
                        Ok(n) if n > 0 => {
                            before = json!({"rules_md": old, "applied_rules_md": new});
                            result_ref = wid.to_string();
                            Ok(())
                        }
                        Ok(_) => Err("No such world".into()),
                        Err(e) => Err(e.to_string()),
                    }
                }
            }
        }
        ("rule", "update") => {
            let old = db
                .query_row(
                    "SELECT COALESCE(rules_md,'') FROM worlds WHERE id=?1",
                    params![wid],
                    |r| Ok(json!({"rules_md":r.get::<_,String>(0)?})),
                )
                .optional()
                .ok()
                .flatten();
            let Some(old) = old else {
                return detail(StatusCode::NOT_FOUND, "No such world");
            };
            if let Some(expected) = change["before"].as_object() {
                if !expected.is_empty() && expected.get("rules_md") != old.get("rules_md") {
                    return reply(
                        StatusCode::CONFLICT,
                        &json!({
                            "ok":false,
                            "detail":"The rules changed since this draft was staged",
                            "current":old,
                            "draft":change
                        }),
                    );
                }
            }
            before = old.clone();
            let rules = payload
                .get("rules_md")
                .and_then(Value::as_str)
                .unwrap_or(old["rules_md"].as_str().unwrap_or(""));
            match db.execute(
                "UPDATE worlds SET rules_md=?1 WHERE id=?2",
                params![rules, wid],
            ) {
                Ok(n) if n > 0 => {
                    result_ref = wid.to_string();
                    Ok(())
                }
                Ok(_) => Err("No such world".into()),
                Err(e) => Err(e.to_string()),
            }
        }
        ("session", "create") => {
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if title.is_empty() {
                return detail(StatusCode::BAD_REQUEST, "Session title is required");
            }
            let summary = payload.get("summary").and_then(Value::as_str).unwrap_or("");
            let next=db.query_row("SELECT COALESCE(MAX(session_num),0)+1 FROM game_sessions WHERE world_id=?1",params![wid],|r|r.get::<_,i64>(0)).unwrap_or(1);
            match db.execute("INSERT INTO game_sessions (world_id,session_num,title,summary,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6)",
                params![wid,next,title,summary,now_text,now_text]){
                Ok(_)=>{result_ref=db.last_insert_rowid().to_string();Ok(())},Err(e)=>Err(e.to_string())
            }
        }
        ("random_table", "create") => {
            let name = payload
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                return detail(StatusCode::BAD_REQUEST, "Table name is required");
            }
            let category = payload
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("General");
            let description = payload
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let entries = payload
                .get("entries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let entries_text = nd_render::py_dumps_compact(&Value::Array(entries));
            let slug = match crate::edits::table_slug_pub(&db, &name) { Some(s) => s, None => return detail(StatusCode::BAD_REQUEST, "Could not make a name for that table") };
            match db.execute("INSERT INTO random_tables (world_id,name,slug,category,description,entries_json,is_builtin,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,0,?7,?7)",
                params![wid,name,slug,category,description,entries_text,now_text]){
                Ok(_)=>{result_ref=db.last_insert_rowid().to_string();Ok(())},Err(e)=>Err(e.to_string())
            }
        }
        ("session", "update") => {
            let id = reference.parse::<i64>().unwrap_or(0);
            let old=db.query_row("SELECT title,COALESCE(summary,'') FROM game_sessions WHERE id=?1 AND world_id=?2",params![id,wid],|r|Ok(json!({"title":r.get::<_,String>(0)?,"summary":r.get::<_,String>(1)?}))).optional().ok().flatten();
            let Some(old) = old else {
                return detail(StatusCode::NOT_FOUND, "No such session");
            };
            if let Some(expected) = change["before"].as_object() {
                if !expected.is_empty()
                    && (expected.get("title") != old.get("title")
                        || expected.get("summary") != old.get("summary"))
                {
                    return reply(
                        StatusCode::CONFLICT,
                        &json!({
                            "ok":false,
                            "detail":"The session changed since this draft was staged",
                            "current":old,
                            "draft":change
                        }),
                    );
                }
            }
            before = old.clone();
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(old["title"].as_str().unwrap_or(""));
            let summary = payload
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or(old["summary"].as_str().unwrap_or(""));
            match db.execute("UPDATE game_sessions SET title=?1,summary=?2,updated_at=?3 WHERE id=?4 AND world_id=?5",params![title,summary,now,id,wid]){
                Ok(n) if n>0=>{result_ref=id.to_string();Ok(())},Ok(_)=>Err("No such session".into()),Err(e)=>Err(e.to_string())
            }
        }
        ("random_table", "update") => {
            let id = reference.parse::<i64>().unwrap_or(0);
            let old=db.query_row("SELECT name,COALESCE(description,''),COALESCE(entries_json,'[]') FROM random_tables WHERE id=?1 AND (world_id=?2 OR world_id IS NULL)",params![id,wid],|r|Ok(json!({"name":r.get::<_,String>(0)?,"description":r.get::<_,String>(1)?,"entries":r.get::<_,String>(2)?}))).optional().ok().flatten();
            let Some(old) = old else {
                return detail(StatusCode::NOT_FOUND, "No such random table");
            };
            if let Some(expected) = change["before"].as_object() {
                if !expected.is_empty()
                    && ["name", "description", "entries"]
                        .iter()
                        .any(|field| expected.get(*field) != old.get(*field))
                {
                    return reply(
                        StatusCode::CONFLICT,
                        &json!({
                            "ok":false,
                            "detail":"The random table changed since this draft was staged",
                            "current":old,
                            "draft":change
                        }),
                    );
                }
            }
            before = old.clone();
            let name = payload
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(old["name"].as_str().unwrap_or(""));
            let description = payload
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or(old["description"].as_str().unwrap_or(""));
            let entries = payload
                .get("entries")
                .and_then(Value::as_array)
                .map(|a| nd_render::py_dumps_compact(&Value::Array(a.clone())))
                .unwrap_or_else(|| old["entries"].as_str().unwrap_or("[]").to_string());
            match db.execute("UPDATE random_tables SET name=?1,description=?2,entries_json=?3 WHERE id=?4 AND (world_id=?5 OR world_id IS NULL)",params![name,description,entries,id,wid]){
                Ok(n) if n>0=>{result_ref=id.to_string();Ok(())},Ok(_)=>Err("No such random table".into()),Err(e)=>Err(e.to_string())
            }
        }
        ("entity", "update") => {
            let id = reference.parse::<i64>().unwrap_or(0);
            let old = drafts::entity_now(db, wid, id);
            let Some(mut plan) = update::plan(db, wid, id, &payload, auto, &sets::Scope::of(db, wid, pid, cid)) else {
                return detail(StatusCode::NOT_FOUND, "No such entity");
            };
            // only a field this draft writes, changed since it was staged, stops it
            let expected = change["before"].as_object().cloned().unwrap_or_default();
            let fields = update::conflicts(&expected, &old, &mut plan, &payload);
            if !fields.is_empty() {
                return reply(StatusCode::CONFLICT, &json!({"ok":false,"detail":"The target changed since this draft was staged","fields":fields,"current":old,"draft":change}));
            }
            match update::apply(db, wid, id, user_id, &plan) {
                Ok(written) => {
                    before = old;
                    result_ref = id.to_string();
                    let mut written = written;
                    shared = written.as_object_mut().and_then(|m| m.remove("shared")).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
                    applied_info = written;
                    waiting = plan.waiting.clone();
                    let mut checks = change["checks"].as_object().cloned().unwrap_or_default();
                    update::listed(&mut checks, &payload, Some(&plan));
                    left_out = Some(checks.get("not_applied").cloned());
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }
        ("entity_stats", "update") => {
            let id = reference.parse::<i64>().unwrap_or(0);
            let old = db.query_row(
                "SELECT COALESCE(body,''), COALESCE(custom_fields_json,'{}'), COALESCE(template_id,0) FROM entities WHERE id=?1 AND world_id=?2",
                params![id, wid],
                |r| Ok(json!({"body": r.get::<_, String>(0)?, "custom_fields_json": r.get::<_, String>(1)?, "template_id": r.get::<_, i64>(2)?})),
            ).optional().ok().flatten();
            let Some(old) = old else {
                return detail(StatusCode::NOT_FOUND, "No such entity");
            };
            if let Some(expected) = change["before"].as_object() {
                let drifted = ["body", "custom_fields_json", "template_id"].iter().any(|f| expected.get(*f).map(|v| Some(v) != old.get(*f)).unwrap_or(false));
                if drifted {
                    return reply(StatusCode::CONFLICT, &json!({"ok":false,"detail":"The entity's stats changed since this draft was staged","current":old,"draft":change}));
                }
            }
            before = old.clone();
            let body = payload.get("body").and_then(Value::as_str).unwrap_or(old["body"].as_str().unwrap_or("")).to_string();
            let cf_text = payload.get("custom_fields").map(|v| nd_render::py_dumps_compact(v)).unwrap_or_else(|| old["custom_fields_json"].as_str().unwrap_or("{}").to_string());
            let template_id = match payload.get("template_id") {
                Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
                Some(Value::String(s)) => s.parse::<i64>().unwrap_or_else(|_| old["template_id"].as_i64().unwrap_or(0)),
                _ => old["template_id"].as_i64().unwrap_or(0),
            };
            crate::entity_history::record_change(&db, id, &[("body", body.clone().into()), ("custom_fields_json", cf_text.clone().into()), ("template_id", template_id.into())], Some(crate::entity_history::SRC_AI_STATS));
            match db.execute("UPDATE entities SET body=?1, custom_fields_json=?2, template_id=?3, updated_at=?4 WHERE id=?5 AND world_id=?6", params![body, cf_text, template_id, now_text, id, wid]) {
                Ok(n) if n > 0 => { result_ref = id.to_string(); Ok(()) },
                Ok(_) => Err("No such entity".into()),
                Err(e) => Err(e.to_string()),
            }
        }
        ("quest", "update") => {
            let id = reference.parse::<i64>().unwrap_or(0);
            let old = db.query_row(
                "SELECT title, COALESCE(summary,''), COALESCE(body,''), COALESCE(status,''), COALESCE(category,''), COALESCE(visible_to_players,1) FROM quests WHERE id=?1 AND world_id=?2",
                params![id,wid],
                |r| Ok(json!({"title":r.get::<_,String>(0)?,"summary":r.get::<_,String>(1)?,"body":r.get::<_,String>(2)?,"status":r.get::<_,String>(3)?,"category":r.get::<_,String>(4)?,"visible_to_players":r.get::<_,i64>(5)?!=0}))
            ).optional().ok().flatten();
            let Some(old) = old else {
                return detail(StatusCode::NOT_FOUND, "No such quest");
            };
            if let Some(expected) = change["before"].as_object() {
                if !expected.is_empty() {
                    let fields_changed = [
                        "title",
                        "summary",
                        "body",
                        "status",
                        "category",
                        "visible_to_players",
                    ]
                    .iter()
                    .any(|field| expected.get(*field) != old.get(*field));
                    if fields_changed {
                        return reply(
                            StatusCode::CONFLICT,
                            &json!({"ok":false,"detail":"The target changed since this draft was staged","current":old,"draft":change}),
                        );
                    }
                }
            }
            before = old.clone();
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(old["title"].as_str().unwrap_or(""));
            let summary = payload
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or(old["summary"].as_str().unwrap_or(""));
            let body = payload
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or(old["body"].as_str().unwrap_or(""));
            let status = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or(old["status"].as_str().unwrap_or(""));
            let category = payload
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or(old["category"].as_str().unwrap_or(""));
            let visible = payload
                .get("visible_to_players")
                .and_then(Value::as_bool)
                .unwrap_or(old["visible_to_players"].as_bool().unwrap_or(true));
            match db.execute("UPDATE quests SET title=?1,summary=?2,body=?3,status=?4,category=?5,visible_to_players=?6,updated_at=?7 WHERE id=?8 AND world_id=?9",
                params![title,summary,body,status,category,visible as i64,now_text,id,wid]) {
                Ok(n) if n>0 => {result_ref=id.to_string();Ok(())},Ok(_)=>Err("No such quest".into()),Err(e)=>Err(e.to_string())
            }
        }
        ("fact", "update") => {
            let id = reference.parse::<i64>().unwrap_or(0);
            let old=db.query_row("SELECT content,COALESCE(visible_to_players,1) FROM facts WHERE id=?1 AND world_id=?2",
                params![id,wid],|r|Ok(json!({"content":r.get::<_,String>(0)?,"visible_to_players":r.get::<_,i64>(1)?!=0}))).optional().ok().flatten();
            let Some(old) = old else {
                return detail(StatusCode::NOT_FOUND, "No such fact");
            };
            if let Some(expected) = change["before"].as_object() {
                if !expected.is_empty() {
                    let fields_changed = ["content", "visible_to_players"]
                        .iter()
                        .any(|field| expected.get(*field) != old.get(*field));
                    if fields_changed {
                        return reply(
                            StatusCode::CONFLICT,
                            &json!({"ok":false,"detail":"The target changed since this draft was staged","current":old,"draft":change}),
                        );
                    }
                }
            }
            before = old.clone();
            let content = payload
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or(old["content"].as_str().unwrap_or(""));
            let visible = payload
                .get("visible_to_players")
                .and_then(Value::as_bool)
                .unwrap_or(old["visible_to_players"].as_bool().unwrap_or(true));
            match db.execute("UPDATE facts SET content=?1,visible_to_players=?2,updated_at=?3 WHERE id=?4 AND world_id=?5",
                params![content,visible as i64,now_text,id,wid]) {
                Ok(n) if n>0=>{result_ref=id.to_string();Ok(())},Ok(_)=>Err("No such fact".into()),Err(e)=>Err(e.to_string())
            }
        }
        _ => Err("This draft kind/action is not applyable".into()),
    };
    match apply_result {
        Ok(()) => {
            let before_text = nd_render::py_dumps_compact(&before);
            let _ = db.execute(
                "UPDATE ai_project_changes SET before_json=?1, result_ref=?2, status='applied', error='', updated_at=?3 WHERE id=?4",
                params![before_text, result_ref, now, cid],
            );
            if let Some(list) = left_out {
                let _ = match list {
                    Some(list) => db.execute("UPDATE ai_project_changes SET checks_json=json_set(CASE WHEN checks_json='' THEN '{}' ELSE checks_json END, '$.not_applied', json(?1)) WHERE id=?2", params![list.to_string(), cid]),
                    None => db.execute("UPDATE ai_project_changes SET checks_json=json_remove(checks_json, '$.not_applied') WHERE id=?1 AND checks_json<>''", params![cid]),
                };
            }
            if !applied_info.is_null() {
                let _ = db.execute("UPDATE ai_project_changes SET checks_json=json_set(CASE WHEN checks_json='' THEN '{}' ELSE checks_json END, '$.applied', json(?1)) WHERE id=?2", params![applied_info.to_string(), cid]);
            }
            // (a change applied a second time starts clean)
            let _ = db.execute("UPDATE ai_project_changes SET checks_json=json_remove(checks_json, '$.waiting_links', '$.set', '$.set_pos') WHERE id=?1 AND checks_json<>''", params![cid]);
            if !waiting.is_empty() {
                let _ = db.execute("UPDATE ai_project_changes SET checks_json=json_set(CASE WHEN checks_json='' THEN '{}' ELSE checks_json END, '$.waiting_links', json(?1)) WHERE id=?2", params![Value::Array(waiting).to_string(), cid]);
            }
            if kind == "entity" {
                sets::share(db, &shared);
                if let Ok(entity) = result_ref.parse::<i64>() {
                    sets::complete(db, wid, pid, cid, entity, action == "create");
                }
            }
            reply(StatusCode::OK, &list_changes(&db, wid, pid))
        }
        Err(error) => {
            let _ = db.execute(
                "UPDATE ai_project_changes SET status='error', error=?1, updated_at=?2 WHERE id=?3",
                params![error, now, cid],
            );
            detail(StatusCode::BAD_REQUEST, &error)
        }
    }
}

/// Undo one applied change (`POST …/changes/{cid}/undo`, and the Entities tab's Undo of a save). `force`: also when what it wrote was edited since.
pub(crate) fn undo_change(db: &Connection, wid: i64, pid: i64, cid: i64, force: bool) -> Response<Body> {
    if !project_exists(db, wid, pid) {
        return detail(StatusCode::NOT_FOUND, "No such project in this world");
    }
    let Some(change) = change_row(db, wid, pid, cid) else {
        return detail(StatusCode::NOT_FOUND, "No such change");
    };
    if change["status"].as_str() != Some("applied") {
        return detail(StatusCode::CONFLICT, "Only an applied change can be undone");
    }
    let kind = change["kind"].as_str().unwrap_or("");
    let action = change["action"].as_str().unwrap_or("");
    let result_ref = change["result_ref"].as_str().unwrap_or("");
    let id = result_ref.parse::<i64>().unwrap_or(0);
    // (WB-03) undoing a rules draft puts back exactly what was there, and only while the rules are still what Apply wrote
    if kind == "rule" && action == "create" {
        let (old, written) = (change["before"]["rules_md"].as_str(), change["before"]["applied_rules_md"].as_str());
        let current: String = db.query_row("SELECT COALESCE(rules_md,'') FROM worlds WHERE id=?1", params![wid], |r| r.get(0)).unwrap_or_default();
        let (Some(old), Some(written)) = (old, written) else {
            return detail(StatusCode::CONFLICT, "This rules draft was applied before undo could keep the old rules, so it cannot be undone safely");
        };
        if current != written {
            return detail(StatusCode::CONFLICT, "The rules were edited after this draft was applied; undoing it would lose those edits");
        }
        let _ = db.execute("UPDATE worlds SET rules_md=?1 WHERE id=?2", params![old, wid]);
        let _ = db.execute("UPDATE ai_project_changes SET status='undone', updated_at=?1 WHERE id=?2", params![now_secs(), cid]);
        return reply(StatusCode::OK, &list_changes(db, wid, pid));
    }
    let applied = change["checks"]["applied"].clone();
    // connections the Entities tab added to an existing entity: removed while they are still the rows it wrote
    if kind == "relation" {
        for rid in applied["relations"].as_array().into_iter().flatten().filter_map(Value::as_i64) {
            let _ = db.execute("DELETE FROM entity_relations WHERE id=?1 AND world_id=?2 AND source_id=?3", params![rid, wid, id]);
        }
        let _ = db.execute("UPDATE ai_project_changes SET status='undone', updated_at=?1 WHERE id=?2", params![now_secs(), cid]);
        return reply(StatusCode::OK, &list_changes(db, wid, pid));
    }
    // (WB-43) a GM note a Put added: removed while its text is still what the Put wrote
    if kind == "gm_note" {
        let nid = applied["note_id"].as_i64().unwrap_or(0);
        let written = change["payload"]["text"].as_str().unwrap_or("");
        let now: Option<String> = db.query_row("SELECT content FROM entity_notes WHERE id=?1", params![nid], |r| r.get(0)).optional().ok().flatten();
        match now {
            Some(t) if t != written && !force => return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": "The note was edited after it was added; undoing it would lose those edits. Send force to undo anyway."})),
            _ => {
                // a replaced note gets its old text back; an added one is removed
                let _ = match applied["before"].as_str() {
                    Some(old) => db.execute("UPDATE entity_notes SET content=?1 WHERE id=?2", params![old, nid]),
                    None => db.execute("DELETE FROM entity_notes WHERE id=?1", params![nid]),
                };
            }
        }
        let _ = db.execute("UPDATE ai_project_changes SET status='undone', updated_at=?1 WHERE id=?2", params![now_secs(), cid]);
        return reply(StatusCode::OK, &list_changes(db, wid, pid));
    }
    // (notes.rs) an added note is deleted while it is still what was added
    if kind == notes::KIND {
        if let Err(why) = notes::undo(db, &applied, force) {
            return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": format!("{why} Send force to undo anyway.")}));
        }
        let _ = db.execute("UPDATE ai_project_changes SET status='undone', updated_at=?1 WHERE id=?2", params![now_secs(), cid]);
        return reply(StatusCode::OK, &list_changes(db, wid, pid));
    }
    // (WB-05) a created entity is deleted only while nothing has happened to it; the answer says why not
    if kind == "entity" && action == "create" {
        let blockers = drafts::undo_blockers(db, id, &applied);
        if !blockers.is_empty() {
            return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": format!("This entity cannot be removed by an undo: {}.", blockers.join("; ")), "reasons": blockers}));
        }
        if !drafts::delete_created(db, wid, id) {
            return detail(StatusCode::CONFLICT, "Could not undo this change");
        }
        let _ = db.execute("UPDATE ai_project_changes SET status='undone', updated_at=?1 WHERE id=?2", params![now_secs(), cid]);
        sets::prune(db, wid, pid);
        return reply(StatusCode::OK, &list_changes(db, wid, pid));
    }
    if matches!(kind, "quest" | "fact") && action == "create" {
        let table = if kind == "quest" { "quests" } else { "facts" };
        let stamp = applied.get("updated_at").and_then(Value::as_str).unwrap_or("");
        if !stamp.is_empty() && drafts::stamp(db, table, id) != stamp {
            return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": format!("This {kind} was edited after it was applied, so an undo would overwrite those edits."), "reasons": ["it was edited after it was applied"]}));
        }
    }
    // sessions, random tables, quests, facts, rules and statistics: nothing written since is overwritten
    if sets::edited_since(db, wid, &change) {
        let what = match kind { "random_table" => "random table", "rule" => "rules text", "entity_stats" => "entity's statistics", other => other };
        return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": format!("This {what} was edited after it was applied, so an undo would overwrite those edits."), "reasons": ["it was edited after it was applied"]}));
    }
    // an update that recorded what it wrote is taken back field by field, so other changes to the entity stay
    if kind == "entity" && action == "update" && applied["wrote"].is_array() {
        if !force {
            let drifted = update::undo_drift(db, wid, id, &applied);
            if !drifted.is_empty() {
                return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": "The entity was edited after this change was applied; undoing it would overwrite those edits. Send force to undo anyway.", "current": drafts::entity_now(db, wid, id), "fields": drifted}));
            }
        }
        if update::undo(db, wid, id, &change["before"], &applied).is_err() {
            return detail(StatusCode::CONFLICT, "Could not undo this change");
        }
        let _ = db.execute("UPDATE ai_project_changes SET status='undone', updated_at=?1 WHERE id=?2", params![now_secs(), cid]);
        sets::prune(db, wid, pid);
        return reply(StatusCode::OK, &list_changes(db, wid, pid));
    }
    // (WB-05) an update is undone only while the entity still reads what Apply wrote, unless the GM forces it
    if kind == "entity" && action == "update" && !force {
        if let Some(written) = applied.as_object().filter(|w| !w.is_empty()) {
            let now = drafts::entity_now(db, wid, id);
            let drifted: Vec<&String> = written.keys().filter(|k| now.get(k.as_str()) != written.get(k.as_str())).collect();
            if !drifted.is_empty() {
                return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": "The entity was edited after this change was applied; undoing it would overwrite those edits. Send force to undo anyway.", "current": now, "fields": drifted}));
            }
        }
    }
    let undone = if action == "create" {
        match kind {
            "entity" => { crate::entity_history::record_change(db, id, &[("name", "[Deleted draft]".to_string().into()), ("body", "Undo: staged draft removed.".to_string().into()), ("visible_to_players", 0i64.into())], Some("Workbench undo")); db.execute("UPDATE entities SET name='[Deleted draft]', body='Undo: staged draft removed.', visible_to_players=0, updated_at=?1 WHERE id=?2 AND world_id=?3", params![crate::orm::now_stamp(), id, wid]).is_ok() },
            "quest" => db.execute("UPDATE quests SET title='[Deleted draft]', body='Undo: staged draft removed.', status='cancelled', visible_to_players=0, updated_at=?1 WHERE id=?2 AND world_id=?3", params![crate::orm::now_stamp(), id, wid]).is_ok(),
            "fact" => db.execute("UPDATE facts SET content='[Deleted draft]', visible_to_players=0, updated_at=?1 WHERE id=?2 AND world_id=?3", params![crate::orm::now_stamp(), id, wid]).is_ok(),
            "session" => db.execute("UPDATE game_sessions SET title='[Deleted draft]', summary='Undo: staged draft removed.', updated_at=?1 WHERE id=?2 AND world_id=?3", params![crate::orm::now_stamp(),id,wid]).is_ok(),
            "random_table" => db.execute("UPDATE random_tables SET name='[Deleted draft]', description='Undo: staged draft removed.', entries_json='[]' WHERE id=?1 AND world_id=?2", params![id,wid]).is_ok(),
            "rule" => db.execute("UPDATE worlds SET rules_md='' WHERE id=?1",params![wid]).is_ok(),
            _ => false,
        }
    } else if action == "update" && kind == "entity" {
        let before = change["before"].as_object();
        if let Some(before) = before {
            let g = |k: &str| before.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            crate::entity_history::record_change(db, id, &[("name", g("name").into()), ("summary", g("summary").into()), ("body", g("body").into()), ("subtype", g("subtype").into()),
                ("tags", g("tags").into()), ("folder", g("folder").into()), ("visible_to_players", (before.get("visible_to_players").and_then(Value::as_bool).unwrap_or(true) as i64).into())], Some("Workbench undo"));
            if let Some(al) = before.get("aliases").and_then(Value::as_str) {
                let _ = db.execute("UPDATE entities SET aliases=?1 WHERE id=?2 AND world_id=?3", params![al, id, wid]);
            }
            db.execute(
                "UPDATE entities SET name=?1, summary=?2, body=?3, subtype=?4, tags=?5, folder=?6, visible_to_players=?7, updated_at=?8 WHERE id=?9 AND world_id=?10",
                params![
                    before.get("name").and_then(Value::as_str).unwrap_or(""),
                    before.get("summary").and_then(Value::as_str).unwrap_or(""),
                    before.get("body").and_then(Value::as_str).unwrap_or(""),
                    before.get("subtype").and_then(Value::as_str).unwrap_or(""),
                    before.get("tags").and_then(Value::as_str).unwrap_or(""),
                    before.get("folder").and_then(Value::as_str).unwrap_or(""),
                    before.get("visible_to_players").and_then(Value::as_bool).unwrap_or(true) as i64,
                    crate::orm::now_stamp(), id, wid
                ],
            ).is_ok()
        } else {
            false
        }
    } else if action == "update" && kind == "entity_stats" {
        let before = change["before"].as_object();
        if let Some(b) = before {
            // a change that left the text alone (only fields) must not put an old text back over one written since
            let text_before = b.get("body").and_then(Value::as_str).unwrap_or("");
            let body: String = if change["payload"]["body"].as_str() == Some(text_before) {
                db.query_row("SELECT COALESCE(body,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).unwrap_or_else(|_| text_before.to_string())
            } else {
                text_before.to_string()
            };
            crate::entity_history::record_change(db, id, &[("body", body.clone().into()), ("custom_fields_json", b.get("custom_fields_json").and_then(Value::as_str).unwrap_or("{}").to_string().into()), ("template_id", b.get("template_id").and_then(Value::as_i64).unwrap_or(0).into())], Some("Workbench undo"));
            db.execute("UPDATE entities SET body=?1, custom_fields_json=?2, template_id=?3, updated_at=?4 WHERE id=?5 AND world_id=?6",
                params![body, b.get("custom_fields_json").and_then(Value::as_str).unwrap_or("{}"), b.get("template_id").and_then(Value::as_i64).unwrap_or(0), crate::orm::now_stamp(), id, wid]).is_ok()
        } else {
            false
        }
    } else if action == "update" && kind == "quest" {
        let before = change["before"].as_object();
        if let Some(before) = before {
            db.execute("UPDATE quests SET title=?1,summary=?2,body=?3,status=?4,category=?5,visible_to_players=?6,updated_at=?7 WHERE id=?8 AND world_id=?9",
                params![before.get("title").and_then(Value::as_str).unwrap_or(""),before.get("summary").and_then(Value::as_str).unwrap_or(""),before.get("body").and_then(Value::as_str).unwrap_or(""),before.get("status").and_then(Value::as_str).unwrap_or(""),before.get("category").and_then(Value::as_str).unwrap_or(""),before.get("visible_to_players").and_then(Value::as_bool).unwrap_or(true) as i64,crate::orm::now_stamp(),id,wid]).is_ok()
        } else {
            false
        }
    } else if action == "update" && kind == "fact" {
        let before = change["before"].as_object();
        if let Some(before) = before {
            db.execute("UPDATE facts SET content=?1,visible_to_players=?2,updated_at=?3 WHERE id=?4 AND world_id=?5",
                params![before.get("content").and_then(Value::as_str).unwrap_or(""),before.get("visible_to_players").and_then(Value::as_bool).unwrap_or(true) as i64,crate::orm::now_stamp(),id,wid]).is_ok()
        } else {
            false
        }
    } else if action == "update" && kind == "rule" {
        let before = change["before"].as_object();
        if let Some(before) = before {
            db.execute(
                "UPDATE worlds SET rules_md=?1 WHERE id=?2",
                params![
                    before.get("rules_md").and_then(Value::as_str).unwrap_or(""),
                    wid
                ],
            )
            .is_ok()
        } else {
            false
        }
    } else if action == "update" && kind == "session" {
        let before = change["before"].as_object();
        if let Some(before) = before {
            db.execute("UPDATE game_sessions SET title=?1,summary=?2,updated_at=?3 WHERE id=?4 AND world_id=?5",params![before.get("title").and_then(Value::as_str).unwrap_or(""),before.get("summary").and_then(Value::as_str).unwrap_or(""),crate::orm::now_stamp(),id,wid]).is_ok()
        } else {
            false
        }
    } else if action == "update" && kind == "random_table" {
        let before = change["before"].as_object();
        if let Some(before) = before {
            db.execute("UPDATE random_tables SET name=?1,description=?2,entries_json=?3 WHERE id=?4 AND (world_id=?5 OR world_id IS NULL)",params![before.get("name").and_then(Value::as_str).unwrap_or(""),before.get("description").and_then(Value::as_str).unwrap_or(""),before.get("entries").and_then(Value::as_str).unwrap_or("[]"),id,wid]).is_ok()
        } else {
            false
        }
    } else {
        false
    };
    if !undone {
        return detail(StatusCode::CONFLICT, "Could not undo this change");
    }
    let _ = db.execute(
        "UPDATE ai_project_changes SET status='undone', updated_at=?1 WHERE id=?2",
        params![now_secs(), cid],
    );
    reply(StatusCode::OK, &list_changes(db, wid, pid))
}

pub fn schedule_loop(cfg: &Config) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    let cfg = cfg.clone();
    // an audit the GM asked the model to read runs on the server's runtime
    let runtime = tokio::runtime::Handle::try_current().ok();
    STARTED.call_once(|| {
        std::thread::spawn(move || loop {
            let _entered = runtime.as_ref().map(|h| h.enter());
            std::thread::sleep(std::time::Duration::from_secs(60));
            run_due_schedules(&cfg);
        });
    });
}

/// The world's entity kind a draft means: the kind as written when the world has it, else the usual word for it ("npc" is a character, "monster" a creature,
/// "place" a location ...). None when it is neither.
fn normalize_entity_kind(db: &Connection, wid: i64, kind: &str) -> Option<String> {
    let k = kind.trim().to_lowercase();
    if valid_entity_kind(db, wid, &k) {
        return Some(k);
    }
    let alias = match k.as_str() {
        "npc" | "pc" | "person" | "people" | "hero" | "villain" | "figure" => "character",
        "monster" | "beast" | "animal" | "enemy" | "boss" => "creature",
        "place" | "city" | "town" | "region" | "dungeon" | "building" | "area" | "poi" => "location",
        "faction" | "guild" | "group" | "organisation" | "order" | "cult" => "organization",
        "object" | "artifact" | "weapon" | "equipment" | "gear" => "item",
        "scene" | "happening" | "festival" => "event",
        _ => return None,
    };
    valid_entity_kind(db, wid, alias).then(|| alias.to_string())
}

/// The world's entity kinds: the built-in ones plus the world's own custom kinds.
fn world_kinds(db: &Connection, wid: i64) -> Vec<String> {
    let world = db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok();
    let kinds: Vec<String> = match nd_render::app::effective_kind_tables(world.as_ref()) {
        Some((k, _, _)) => k.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
        None => nd_render::app::data()["entity_kinds"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
    };
    kinds
}

fn valid_entity_kind(db: &Connection, wid: i64, kind: &str) -> bool {
    world_kinds(db, wid).iter().any(|k| k == kind)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Most changes one apply-many call takes
const MAX_APPLY_MANY: usize = 100;

/// The status and JSON of a reply built by `reply` (its body is already in memory, so nothing waits)
fn response_json(resp: Response<Body>) -> (StatusCode, Value) {
    use futures_util::FutureExt;
    use http_body_util::BodyExt;
    let status = resp.status();
    let bytes = resp.into_body().collect().now_or_never().and_then(|r| r.ok()).map(|c| c.to_bytes()).unwrap_or_default();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn reply(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::VARY, "Cookie")
        .body(Body::from(nd_render::py_dumps_compact(value)))
        .unwrap()
}

fn detail(status: StatusCode, msg: &str) -> Response<Body> {
    reply(status, &json!({"ok": false, "detail": msg}))
}

fn project_exists(db: &Connection, wid: i64, pid: i64) -> bool {
    db.query_row(
        "SELECT 1 FROM ai_projects WHERE id=?1 AND world_id=?2",
        params![pid, wid],
        |_| Ok(()),
    )
    .is_ok()
}

/// Store a live source's refreshed text (the one UPDATE every refresh path shares). When the text changed, the chunk rows made from the old text are
/// deleted; the next evidence search writes them again from the new text.
fn store_source_text(db: &Connection, wid: i64, pid: i64, sid: i64, title: &str, excerpt: &str, snapshot: &Value, full: &str, now: i64) {
    let hash = content_hash(full);
    let old: Option<String> = db
        .query_row("SELECT COALESCE(hash,'') FROM ai_project_sources WHERE id=?1 AND project_id=?2 AND world_id=?3", params![sid, pid, wid], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    let _ = db.execute(
        "UPDATE ai_project_sources SET title=?1,excerpt=?2,snapshot_json=?3,status='live',full_text=?4,hash=?5,retrieved_at=?6,updated_at=?7
         WHERE id=?8 AND project_id=?9 AND world_id=?10",
        params![title, excerpt, nd_render::py_dumps_compact(snapshot), full, hash, now, now, sid, pid, wid],
    );
    if old.as_deref() != Some(hash.as_str()) {
        let _ = db.execute("DELETE FROM ai_project_source_chunks WHERE source_id=?1 AND project_id=?2 AND world_id=?3", params![sid, pid, wid]);
    }
}

/// How much of a source the evidence search reads (the prompt stays bounded by the pieces kept per source, not by this)
const SEARCH_CHARS: usize = 400_000;

fn clean(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

fn content_hash(text: &str) -> String {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn resolve_source(
    db: &Connection,
    wid: i64,
    kind: &str,
    reference: &str,
) -> Option<(String, String, String)> {
    match kind {
        "entity" => {
            let id = reference.parse::<i64>().unwrap_or(0);
            db.query_row(
                "SELECT name, kind, COALESCE(summary, '') FROM entities WHERE id=?1 AND world_id=?2",
                params![id, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
            .optional()
            .ok()
            .flatten()
            .map(|(title, entity_kind, summary)| {
                let excerpt = clean(&summary, 1200);
                (title, entity_kind, excerpt)
            })
        }
        "quest" => {
            let id = reference.parse::<i64>().unwrap_or(0);
            db.query_row(
                "SELECT title, COALESCE(summary, ''), COALESCE(body, '') FROM quests WHERE id=?1 AND world_id=?2",
                params![id, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
            .optional()
            .ok()
            .flatten()
            .map(|(title, summary, body)| {
                let excerpt = clean(if summary.is_empty() { &body } else { &summary }, 1200);
                (title, "quest".to_string(), excerpt)
            })
        }
        "fact" => {
            let id = reference.parse::<i64>().unwrap_or(0);
            db.query_row(
                "SELECT content FROM facts WHERE id=?1 AND world_id=?2",
                params![id, wid],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .map(|content| {
                let title = clean(&content, 80);
                let excerpt = clean(&content, 1200);
                (title, "fact".to_string(), excerpt)
            })
        }
        "session" => {
            let id = reference.parse::<i64>().unwrap_or(0);
            db.query_row(
                "SELECT title, COALESCE(summary, '') FROM game_sessions WHERE id=?1 AND world_id=?2",
                params![id, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            .map(|(title, recap)| {
                let excerpt = clean(&recap, 1200);
                (title, "session".to_string(), excerpt)
            })
        }
        "rule" => db
            .query_row(
                "SELECT name, COALESCE(rules_md,'') FROM worlds WHERE id=?1",
                params![wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            .map(|(title, rules)| (title, "rule".to_string(), clean(&rules, 1200))),
        "project_file" => {
            let id = reference.parse::<i64>().unwrap_or(0);
            db.query_row(
                "SELECT name, text FROM ai_project_files WHERE id=?1 AND world_id=?2",
                params![id, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            .map(|(title, text)| (title, "project_file".to_string(), clean(&text, 1200)))
        }
        "made_file" => {
            let (title, text) = files::source_text(db, wid, reference.parse::<i64>().unwrap_or(0))?;
            Some((title, "made_file".to_string(), clean(&text, 1200)))
        }
        "world" => {
            let (_, title, what) = WORLD_GROUPS.iter().find(|g| g.0 == reference).copied()?;
            Some((title.to_string(), "world".to_string(), what.to_string()))
        }
        "web" => {
            let url = reference.trim();
            let label = clean(if reference.is_empty() { "Web source" } else { reference }, 256);
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Some((label, "web".to_string(), String::new()));
            }
            // the page's text is fetched now (public pages only); a failure is shown on the card instead of an empty source
            match web::fetch_cached(url) {
                Ok(page) => Some((clean(if page.title.is_empty() { url } else { &page.title }, 256), "web".to_string(), clean(&page.text, 1200))),
                Err(e) => Some((label, "web".to_string(), format!("Could not fetch this page: {e}"))),
            }
        }
        _ => None,
    }
}

/// What a source says, in full, for the AI to search and cite: an entity's summary AND body, a quest's summary and body, a session's recap, the world's rules, a
/// project file's text - up to 12,000 characters (the excerpt on the card stays short). GM text: the project is the GM's; the player view is its own preview.
fn full_text_for(db: &Connection, wid: i64, kind: &str, reference: &str) -> Option<String> {
    if kind == "world" {
        return None; // searched live, not copied
    }
    if kind == "web" {
        return web::fetch_cached(reference.trim()).ok().map(|p| clean(&p.text, 12000));
    }
    let id = reference.parse::<i64>().unwrap_or(0);
    if kind == "made_file" {
        return files::source_text(db, wid, id).map(|(_, t)| t);
    }
    let one = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Option<Vec<String>> {
        db.query_row(sql, p, |r| {
            let mut out = vec![];
            for i in 0..r.as_ref().column_count() { out.push(r.get::<_, Option<String>>(i)?.unwrap_or_default()); }
            Ok(out)
        }).optional().ok().flatten()
    };
    let parts = match kind {
        "entity" => one("SELECT name, summary, body FROM entities WHERE id=?1 AND world_id=?2", &[&id, &wid])?,
        "quest" => one("SELECT title, summary, body FROM quests WHERE id=?1 AND world_id=?2", &[&id, &wid])?,
        "session" => one("SELECT title, summary FROM game_sessions WHERE id=?1 AND world_id=?2", &[&id, &wid])?,
        "rule" => one("SELECT name, rules_md FROM worlds WHERE id=?1", &[&wid])?,
        "project_file" => one("SELECT name, text FROM ai_project_files WHERE id=?1 AND world_id=?2", &[&id, &wid])?,
        _ => return None,
    };
    let text = parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
    (!text.is_empty()).then(|| text.chars().take(12000).collect())
}

fn source_row(db: &Connection, wid: i64, pid: i64, sid: i64) -> Option<Value> {
    db.query_row(
        "SELECT id, kind, ref, title, excerpt, snapshot_json, included, pinned, status, sort, updated_at,
                COALESCE(full_text,''), COALESCE(hash,''), COALESCE(retrieved_at,0)
         FROM ai_project_sources
         WHERE id=?1 AND project_id=?2 AND world_id=?3",
        params![sid, pid, wid],
        |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "ref": r.get::<_, String>(2)?,
                "title": r.get::<_, String>(3)?,
                "excerpt": r.get::<_, String>(4)?,
                "snapshot": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(json!({})),
                "included": r.get::<_, i64>(6)? != 0,
                "pinned": r.get::<_, i64>(7)? != 0,
                "status": r.get::<_, String>(8)?,
                "sort": r.get::<_, i64>(9)?,
                "updated_at": r.get::<_, i64>(10)?,
                "full_text": r.get::<_, String>(11)?,
                "hash": r.get::<_, String>(12)?,
                "retrieved_at": r.get::<_, i64>(13)?
            }))
        },
    )
    .optional()
    .ok()
    .flatten()
}

/// The built-in world sources every project starts with: the whole world's knowledge as switchable groups (not thousands of rows).
/// (ref, title, what it covers)
const WORLD_GROUPS: [(&str, &str, &str); 6] = [
    ("rules", "World rules", "The world's rules text"),
    ("entities", "All world entities", "Every character, location, organization, creature, item ... page: summary and body"),
    ("quests", "All quests", "Every quest's summary and body"),
    ("facts", "All facts", "Every fact in the world"),
    ("sessions", "All sessions", "Every session's recap"),
    ("files", "Project files", "The files attached to this project (text)"),
];

fn world_group_count(db: &Connection, wid: i64, pid: i64, group: &str) -> i64 {
    let sql = match group {
        "rules" => "SELECT CASE WHEN trim(COALESCE(rules_md,''))<>'' THEN 1 ELSE 0 END FROM worlds WHERE id=?1",
        "entities" => "SELECT COUNT(*) FROM entities WHERE world_id=?1",
        "quests" => "SELECT COUNT(*) FROM quests WHERE world_id=?1",
        "facts" => "SELECT COUNT(*) FROM facts WHERE world_id=?1",
        "sessions" => "SELECT COUNT(*) FROM game_sessions WHERE world_id=?1",
        _ => return db.query_row("SELECT COUNT(*) FROM ai_project_files WHERE project_id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or(0),
    };
    db.query_row(sql, params![wid], |r| r.get(0)).unwrap_or(0)
}

/// Make sure the project has its built-in world sources (idempotent: a missing group is added, an existing one keeps its include switch) and keep their counts current.
fn ensure_world_groups(db: &Connection, wid: i64, pid: i64) {
    for (n, (group, title, what)) in WORLD_GROUPS.iter().enumerate() {
        let count = world_group_count(db, wid, pid, group);
        let label = if *group == "rules" { title.to_string() } else { format!("{title} ({count})") };
        let now = now_secs();
        let have = db.query_row("SELECT id FROM ai_project_sources WHERE project_id=?1 AND world_id=?2 AND kind='world' AND ref=?3", params![pid, wid, group], |r| r.get::<_, i64>(0)).optional().ok().flatten();
        match have {
            Some(id) => { let _ = db.execute("UPDATE ai_project_sources SET title=?1 WHERE id=?2 AND title<>?1", params![label, id]); }
            None => {
                let snapshot = nd_render::py_dumps_compact(&json!({"kind":"world","ref":group,"title":label,"excerpt":what,"captured_at":now}));
                let _ = db.execute(
                    "INSERT INTO ai_project_sources (world_id, project_id, kind, ref, title, excerpt, snapshot_json, included, pinned, status, sort, updated_at, full_text, hash, retrieved_at)
                     VALUES (?1,?2,'world',?3,?4,?5,?6,1,0,'live',?7,?8,'','',?8)",
                    params![wid, pid, group, label, format!("{what}. Searched automatically for every question; switch it off here to leave it out."), snapshot, 1_000_000 + n as i64, now],
                );
            }
        }
    }
}

/// What a built-in group holds, as (kind, id, title, text) items for ranking.
fn world_corpus(db: &Connection, wid: i64, pid: i64, group: &str, open_pictures: bool) -> Vec<(&'static str, String, String, String)> {
    let mut out: Vec<(&'static str, String, String, String)> = Vec::new();
    match group {
        "rules" => {
            if let Ok(text) = db.query_row("SELECT COALESCE(rules_md,'') FROM worlds WHERE id=?1", params![wid], |r| r.get::<_, String>(0)) {
                if !text.trim().is_empty() { out.push(("rule", wid.to_string(), "World rules".into(), text)); }
            }
        }
        "entities" => {
            // what was read from the entities' pictures and clips (the cache and stored transcripts only: building the corpus never calls a model)
            let media_text = media::corpus_texts(db, wid, open_pictures);
            // the Campaign Room's generated summary is never a source on its own (it is made from the pins; it would be read back into itself)
            let mut stat_cache = crate::entity_fields::Cache::default();
            if let Ok(mut st) = db.prepare(&format!("SELECT id, name, kind, COALESCE(summary,''), COALESCE(body,''), COALESCE(template_id,0), COALESCE(custom_fields_json,'{{}}') FROM entities WHERE world_id=?1 AND {}", crate::campaign_summary::NOT_SUMMARY_SQL)) {
                for (id, name, kind, sum, body, tpl, cf) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, i64>(5)?, r.get::<_, String>(6)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
                    let media = media_text.get(&id).map(|m| format!("\n\n{m}")).unwrap_or_default();
                    // an existing stat block is the world's own format: the AI needs it to copy the scale and names
                    let fields = stat_cache.text(db, tpl, &cf);
                    let stats = if fields.is_empty() { String::new() } else { match stat_cache.name(db, tpl) { Some(t) => format!("\n\nStat block ({t}):\n{fields}"), None => format!("\n\nStat block:\n{fields}") } };
                    out.push(("entity", id.to_string(), format!("{name} ({kind})"), format!("{sum}\n\n{body}{media}{stats}")));
                }
            }
        }
        "quests" => {
            if let Ok(mut st) = db.prepare("SELECT id, title, COALESCE(summary,''), COALESCE(body,'') FROM quests WHERE world_id=?1") {
                for (id, title, sum, body) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
                    out.push(("quest", id.to_string(), title, format!("{sum}\n\n{body}")));
                }
            }
        }
        "facts" => {
            if let Ok(mut st) = db.prepare("SELECT id, content FROM facts WHERE world_id=?1") {
                for (id, content) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
                    out.push(("fact", id.to_string(), format!("Fact #{id}"), content));
                }
            }
        }
        "sessions" => {
            if let Ok(mut st) = db.prepare("SELECT id, session_num, title, COALESCE(summary,'') FROM game_sessions WHERE world_id=?1") {
                for (id, num, title, sum) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
                    out.push(("session", id.to_string(), format!("Session {num}: {title}"), sum));
                }
            }
        }
        "files" => {
            if let Ok(mut st) = db.prepare("SELECT id, name, COALESCE(text,'') FROM ai_project_files WHERE project_id=?1 AND world_id=?2") {
                for (id, name, text) in st.query_map(params![pid, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
                    out.push(("project_file", id.to_string(), name, text));
                }
            }
        }
        _ => {}
    }
    out
}

/// Which built-in groups the project's source policy lets in: the default (world + project files) all of them; world only: not the files; project files only: just the
/// files; explicit sources only: none.
fn policy_allows(db: &Connection, wid: i64, pid: i64, group: &str) -> bool {
    let raw: String = db.query_row("SELECT COALESCE(instructions_json,'{}') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default();
    let policy = serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.get("source_policy").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    match policy.as_str() {
        "explicit_sources" => false,
        "world_only" => group != "files",
        "project_files_only" => group == "files",
        _ => true,
    }
}


/// A made file may be a source unless the policy is "world only" (that leaves project files out); explicit sources are always the GM's own choice.
fn made_file_policy_allows(db: &Connection, wid: i64, pid: i64) -> bool {
    let raw: String = db.query_row("SELECT COALESCE(instructions_json,'{}') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default();
    serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.get("source_policy").and_then(Value::as_str).map(str::to_string)).as_deref() != Some("world_only")
}

fn list_sources(db: &Connection, wid: i64, pid: i64) -> Value {
    ensure_world_groups(db, wid, pid);
    let mut rows = Vec::new();
    let mut st = match db.prepare(
        "SELECT id FROM ai_project_sources
         WHERE project_id=?1 AND world_id=?2
         ORDER BY pinned DESC, sort, id",
    ) {
        Ok(st) => st,
        Err(_) => return json!({"ok": true, "sources": rows}),
    };
    let ids = st
        .query_map(params![pid, wid], |r| r.get::<_, i64>(0))
        .and_then(|it| Ok(it.flatten().collect::<Vec<_>>()))
        .unwrap_or_default();
    for sid in ids {
        if let Some(row) = source_row(db, wid, pid, sid) {
            rows.push(row);
        }
    }
    json!({"ok": true, "sources": rows})
}

fn change_row(db: &Connection, wid: i64, pid: i64, cid: i64) -> Option<Value> {
    db.query_row(
        "SELECT id, operation_id, kind, action, ref, title, payload_json, before_json, result_ref, status, error, created_at, updated_at, COALESCE(checks_json,'')
         FROM ai_project_changes
         WHERE id=?1 AND project_id=?2 AND world_id=?3",
        params![cid, pid, wid],
        |r| Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "operation_id": r.get::<_, String>(1)?,
            "kind": r.get::<_, String>(2)?,
            "action": r.get::<_, String>(3)?,
            "ref": r.get::<_, String>(4)?,
            "title": r.get::<_, String>(5)?,
            "payload": serde_json::from_str::<Value>(&r.get::<_, String>(6)?).unwrap_or(json!({})),
            "before": serde_json::from_str::<Value>(&r.get::<_, String>(7)?).unwrap_or(json!({})),
            "result_ref": r.get::<_, String>(8)?,
            "status": r.get::<_, String>(9)?,
            "error": r.get::<_, String>(10)?,
            "created_at": r.get::<_, i64>(11)?,
            "updated_at": r.get::<_, i64>(12)?,
            "checks": serde_json::from_str::<Value>(&r.get::<_, String>(13)?).unwrap_or(json!({}))
        })),
    ).optional().ok().flatten()
}

fn list_changes(db: &Connection, wid: i64, pid: i64) -> Value {
    let mut rows = Vec::new();
    let mut st = match db.prepare(
        "SELECT id FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 ORDER BY id DESC",
    ) {
        Ok(st) => st,
        Err(_) => return json!({"ok": true, "changes": rows}),
    };
    let ids = st
        .query_map(params![pid, wid], |r| r.get::<_, i64>(0))
        .and_then(|it| Ok(it.flatten().collect::<Vec<_>>()))
        .unwrap_or_default();
    for cid in ids {
        if let Some(row) = change_row(db, wid, pid, cid) {
            rows.push(row);
        }
    }
    sets::annotate(db, wid, pid, &mut rows);
    json!({"ok": true, "changes": rows, "kinds": world_kinds(db, wid)})
}

/// The project's chats whose title or text holds `q` (accents and case ignored), each with a snippet around the first hit; everything when `q` is empty.
fn search_chats(db: &Connection, wid: i64, pid: i64, q: &str) -> Value {
    let needle = crate::textfold::ascii_fold(q.trim()).to_lowercase();
    if needle.is_empty() {
        return list_chats(db, wid, pid);
    }
    let mut out = Vec::new();
    if let Ok(mut st) = db.prepare("SELECT id, title, updated_at, messages_json FROM ai_project_chats WHERE project_id=?1 AND world_id=?2 ORDER BY updated_at DESC, id DESC LIMIT 300") {
        let rows = st.query_map(params![pid, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default();
        for (id, title, at, msgs) in rows {
            let mut snippet = String::new();
            let mut hit = crate::textfold::ascii_fold(&title).to_lowercase().contains(&needle);
            if let Ok(Value::Array(list)) = serde_json::from_str::<Value>(&msgs) {
                for m in &list {
                    let text = m.get("content").and_then(Value::as_str).unwrap_or("");
                    let folded = crate::textfold::ascii_fold(text).to_lowercase();
                    if let Some(at_byte) = folded.find(&needle) {
                        // (the fold almost always keeps the character count, so the offset in it is a good place in the original)
                        let at_char = folded[..at_byte].chars().count();
                        let start = at_char.saturating_sub(40);
                        snippet = text.chars().skip(start).take(120).collect::<String>().replace('\n', " ");
                        if start > 0 { snippet.insert(0, '…'); }
                        hit = true;
                        break;
                    }
                }
            }
            if hit {
                out.push(json!({"id": id, "title": title, "updated_at": at, "snippet": snippet}));
            }
        }
    }
    json!({"ok": true, "chats": out, "q": q.trim()})
}

fn list_chats(db: &Connection, wid: i64, pid: i64) -> Value {
    let mut out = Vec::new();
    if let Ok(mut st) = db.prepare("SELECT id, title, updated_at FROM ai_project_chats WHERE project_id=?1 AND world_id=?2 ORDER BY updated_at DESC, id DESC LIMIT 100") {
        out = st.query_map(params![pid, wid], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "title": r.get::<_, String>(1)?, "updated_at": r.get::<_, i64>(2)?}))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default();
    }
    json!({"ok": true, "chats": out})
}

/// One agent run as the investigation shell shows it: its steps and report, the question it waits on, and the ledger of what it read
fn investigation(db: &Connection, wid: i64, pid: i64, jid: i64) -> Option<Value> {
    let mut job = db.query_row(
        "SELECT status, result_json, COALESCE(error,''), created_at, updated_at FROM ai_project_jobs WHERE id=?1 AND project_id=?2 AND world_id=?3 AND playbook='agent'",
        params![jid, pid, wid],
        |r| Ok(json!({"id": jid, "status": r.get::<_, String>(0)?, "result": serde_json::from_str::<Value>(&r.get::<_, String>(1)?).unwrap_or(json!({})), "error": r.get::<_, String>(2)?, "created_at": r.get::<_, i64>(3)?, "updated_at": r.get::<_, i64>(4)?})),
    ).ok()?;
    // the saved conversation is the server's own
    job["result"].as_object_mut()?.remove("state");
    let cites = job["result"]["citations"].as_array().cloned().unwrap_or_default();
    let report = job["result"]["artifact_id"].as_i64().and_then(|id| db.query_row("SELECT body FROM ai_project_artifacts WHERE id=?1 AND project_id=?2 AND world_id=?3", params![id, pid, wid], |r| r.get::<_, String>(0)).ok());
    let asked = (job["status"] == "waiting").then(|| job["result"]["ask_id"].as_i64().and_then(|id| ask::saved(db, id))).flatten();
    Some(json!({"ok": true, "ledger": crate::sources::ledger(&cites), "report": report, "ask": asked, "job": job}))
}

fn list_jobs(db: &Connection, wid: i64, pid: i64) -> Value {
    let mut out = Vec::new();
    let active_jobs = db
        .query_row(
            "SELECT COUNT(*) FROM ai_project_jobs j WHERE j.project_id=?1 AND j.world_id=?2 AND
             COALESCE((SELECT c.status FROM chat_jobs c WHERE c.world_id=j.world_id AND
                c.id=CASE WHEN json_valid(j.result_json) THEN CAST(json_extract(j.result_json,'$.chat_job_id') AS INTEGER) ELSE 0 END), j.status)
             IN ('pending','generating','running','waiting')",
            params![pid, wid],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0);
    let mut st = match db.prepare(
        "SELECT id, playbook, status, plan_json, result_json, error, created_at, updated_at
         FROM ai_project_jobs WHERE project_id=?1 AND world_id=?2 AND playbook<>'style_guide' AND (playbook<>'entity_step' OR status IN ('error','failed')) ORDER BY id DESC",
    ) {
        Ok(st) => st,
        Err(_) => return json!({"ok": true, "jobs": out, "active_jobs": active_jobs}),
    };
    let mut rows = st.query_map(params![pid, wid], |r| {
        Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "playbook": r.get::<_, String>(1)?,
            "status": r.get::<_, String>(2)?,
            "plan": serde_json::from_str::<Value>(&r.get::<_, String>(3)?).unwrap_or(json!([])),
            // a waiting agent's saved conversation is large and the page does not read it
            "result": serde_json::from_str::<Value>(&r.get::<_, String>(4)?).map(|mut v| { if let Some(o) = v.as_object_mut() { o.remove("state"); } v }).unwrap_or(json!({})),
            "error": r.get::<_, String>(5)?,
            "created_at": r.get::<_, i64>(6)?,
            "updated_at": r.get::<_, i64>(7)?
        }))
    }).and_then(|it| Ok(it.flatten().collect::<Vec<_>>())).unwrap_or_default();
    for row in rows.iter_mut() {
        if let Some(chat_id) = row["result"].get("chat_job_id").and_then(Value::as_i64) {
            if let Ok((status, result, error)) = db.query_row(
                "SELECT status, COALESCE(result,''), COALESCE(error,'') FROM chat_jobs WHERE id=?1 AND world_id=?2",
                params![chat_id,wid],
                |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)),
            ) {
                row["status"] = json!(status);
                row["result"]["status"] = json!(status);
                if status == "done" {
                    row["result"]["text"] = json!(result);
                }
                if !error.is_empty() {
                    row["error"] = json!(error);
                }
            }
        }
    }
    out.extend(rows);
    json!({"ok": true, "jobs": out, "active_jobs": active_jobs})
}

fn list_media(db: &Connection, wid: i64, pid: i64) -> Value {
    let mut out = Vec::new();
    let mut st = match db.prepare(
        "SELECT id, kind, title, prompt, negative_prompt, source_ref, file_url, visible_to_players, status, created_at, updated_at
         FROM ai_project_media WHERE project_id=?1 AND world_id=?2 ORDER BY id DESC",
    ) { Ok(st) => st, Err(_) => return json!({"ok": true, "media": out}) };
    let mut rows = st
        .query_map(params![pid, wid], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "title": r.get::<_, String>(2)?,
                "prompt": r.get::<_, String>(3)?,
                "negative_prompt": r.get::<_, String>(4)?,
                "source_ref": r.get::<_, String>(5)?,
                "file_url": r.get::<_, String>(6)?,
                "visible_to_players": r.get::<_, i64>(7)? != 0,
                "status": r.get::<_, String>(8)?,
                "created_at": r.get::<_, i64>(9)?,
                "updated_at": r.get::<_, i64>(10)?
            }))
        })
        .and_then(|it| Ok(it.flatten().collect::<Vec<_>>()))
        .unwrap_or_default();
    for row in rows.iter_mut() {
        let source_ref = row["source_ref"].as_str().unwrap_or("").to_string();
        if let Some(rest) = source_ref.strip_prefix("image-job:") {
            let image_id = rest
                .split(':')
                .next()
                .and_then(|x| x.parse::<i64>().ok())
                .unwrap_or(0);
            if image_id > 0 {
                if let Ok((status,file_urls,error)) = db.query_row(
                    "SELECT status, COALESCE(result_urls_json,'[]'), COALESCE(error,'') FROM image_jobs WHERE id=?1 AND world_id=?2",
                    params![image_id,wid],
                    |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)),
                ) {
                    row["status"] = json!(status);
                    if !error.is_empty() { row["error"] = json!(error); }
                    if status == "done" {
                        if let Ok(urls) = serde_json::from_str::<Value>(&file_urls) {
                            if let Some(url) = urls.as_array().and_then(|a| a.first()).and_then(|v| v.as_str()) {
                                row["file_url"] = json!(url);
                            }
                        }
                    }
                }
            }
        } else if let Some(rest) = source_ref.strip_prefix("video-job:") {
            let video_id = rest
                .split(':')
                .next()
                .and_then(|x| x.parse::<i64>().ok())
                .unwrap_or(0);
            if video_id > 0 {
                if let Ok((status,clip_id,error)) = db.query_row(
                    "SELECT status, clip_id, COALESCE(error,'') FROM video_jobs WHERE id=?1 AND world_id=?2",
                    params![video_id,wid],
                    |r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<i64>>(1)?,r.get::<_,String>(2)?)),
                ) {
                    row["status"] = json!(status);
                    if !error.is_empty() { row["error"] = json!(error); }
                    if let Some(clip_id) = clip_id {
                        if let Ok(url) = db.query_row(
                            "SELECT file_url FROM video_clips WHERE id=?1 AND world_id=?2",
                            params![clip_id,wid],
                            |r| r.get::<_,String>(0),
                        ) {
                            row["file_url"] = json!(url);
                        }
                    }
                }
            }
        }
    }
    out.extend(rows);
    json!({"ok": true, "media": out})
}

/// What one player could be shown: the entities visible to players or shared with this player (`entity_player_access`), the quests and facts marked visible to
/// players, each with the hiding blocks stripped for this viewer — ranked by passages like `evidence`, with labels `[P1]`... that match the order returned.
fn player_evidence_preview(
    db: &Connection,
    wid: i64,
    query: &str,
    player_id: i64,
    limit: usize,
) -> Value {
    let terms = query_terms(query);
    // (kind, id, title, text)
    let mut items: Vec<(&str, i64, String, String)> = Vec::new();
    if let Ok(mut st) = db.prepare(
        "SELECT id,name,COALESCE(summary,''),COALESCE(body,'') FROM entities
         WHERE world_id=?1 AND (visible_to_players IS NOT 0 OR id IN (SELECT entity_id FROM entity_player_access WHERE user_id=?2))",
    ) {
        for (id, name, sum, body) in st.query_map(params![wid, player_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))
            .map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            items.push(("entity", id, name, format!("{sum}\n\n{body}")));
        }
    }
    if let Ok(mut st) = db.prepare("SELECT id,title,COALESCE(summary,''),COALESCE(body,'') FROM quests WHERE world_id=?1 AND visible_to_players IS NOT 0") {
        for (id, title, sum, body) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))
            .map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            items.push(("quest", id, title, format!("{sum}\n\n{body}")));
        }
    }
    if let Ok(mut st) = db.prepare("SELECT id,content FROM facts WHERE world_id=?1 AND visible_to_players IS NOT 0") {
        for (id, content) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            items.push(("fact", id, format!("Fact #{id}"), content));
        }
    }
    let now = nd_render::now_minute();
    let mut ranked: Vec<(i64, &str, i64, String, String)> = Vec::new();
    for (kind, id, title, raw) in items {
        // what the player's own view would show: hiding blocks removed for this viewer (None = the text cannot be filtered safely, so it is not shown)
        let Some(stripped) = nd_perm::gmonly::strip_gm_only(&raw, Some(player_id), now) else { continue };
        let text = clean(stripped.trim(), 12000);
        if text.is_empty() {
            continue;
        }
        let title_lower = title.to_lowercase();
        let title_hits = terms.iter().filter(|t| title_lower.contains(t.as_str())).count() as i64;
        let mut pieces: Vec<(usize, String, i64)> = split_pieces(&text, 1200)
            .into_iter()
            .map(|(start, piece)| {
                let lower = piece.to_lowercase();
                let s: i64 = terms.iter().map(|t| lower.matches(t.as_str()).count().min(3) as i64 * 10).sum();
                (start, piece, s)
            })
            .collect();
        if terms.is_empty() {
            pieces.truncate(1);
            ranked.push((1, kind, id, title, pieces.iter().map(|p| p.1.trim().to_string()).collect::<Vec<_>>().join("\n\n")));
            continue;
        }
        let best = pieces.iter().map(|p| p.2).max().unwrap_or(0);
        let score = best + title_hits * 15;
        if score <= 0 {
            continue;
        }
        pieces.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
        let mut top: Vec<(usize, String, i64)> = pieces.into_iter().filter(|p| p.2 > 0).take(2).collect();
        top.sort_by_key(|p| p.0);
        let excerpt = top.iter().map(|(start, t, _)| if *start > 0 { format!("…{}", t.trim()) } else { t.trim().to_string() }).collect::<Vec<_>>().join("\n\n");
        ranked.push((score, kind, id, title, excerpt));
    }
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.2.cmp(&b.2)));
    ranked.truncate(limit);
    let mut matches = Vec::new();
    let mut citations = Vec::new();
    for (n, (score, kind, id, title, excerpt)) in ranked.into_iter().enumerate() {
        let cid = format!("P{}", n + 1);
        matches.push(json!({"citation":cid,"kind":kind,"source_id":id,"title":title,"score":score,"excerpt":excerpt,"why":"Matched text this player may see"}));
        citations.push(json!({"id":cid,"kind":kind,"source_id":id,"title":title,"excerpt":excerpt}));
    }
    json!({"ok":true,"query":query,"player_id":player_id,"matches":matches,"citations":citations})
}

/// Scripts written without spaces between words (Chinese, Japanese, Korean): matched by overlapping two-character groups, since a whole sentence is never a word.
fn is_unspaced(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F)
}

/// The query's words: lower-case (any script), at least two characters, punctuation stripped, no repeats, common English question words dropped. Text in
/// Chinese / Japanese / Korean (no spaces between words) becomes overlapping character pairs, so "光る石を運ぶ" finds "光る石".
fn query_terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (u, cjk) in rank::units(query) {
        let w = if cjk {
            u
        } else {
            // the same stopword list as chat retrieval; the word is stemmed like the passages' tokens
            if u.chars().count() < 2 || crate::retrieval::is_stopword(&u) {
                continue;
            }
            crate::retrieval::stem(&u)
        };
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// A source's text cut into pieces of about `size` characters at line breaks (a very long line is cut hard), each with its start offset in characters.
fn split_pieces(text: &str, size: usize) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut cur = String::new();
    let mut cur_start = 0usize;
    let mut pos = 0usize;
    for line in text.split_inclusive('\n') {
        let len = line.chars().count();
        if !cur.is_empty() && cur.chars().count() + len > size {
            out.push((cur_start, std::mem::take(&mut cur)));
        }
        if len > size {
            let chars: Vec<char> = line.chars().collect();
            for (i, part) in chars.chunks(size).enumerate() {
                out.push((pos + i * size, part.iter().collect()));
            }
        } else {
            if cur.is_empty() {
                cur_start = pos;
            }
            cur.push_str(line);
        }
        pos += len;
    }
    if !cur.trim().is_empty() {
        out.push((cur_start, cur));
    }
    out.into_iter().filter(|(_, t)| !t.trim().is_empty()).collect()
}

/// Ranked retrieval: every included source is cut into pieces, each piece is scored by how many of the question's words it holds (a title match and a pin
/// weigh in), and only each source's best pieces are returned — as `[S#]` citations — so a long source costs its relevant paragraphs, not its whole text.
fn evidence(db: &Connection, wid: i64, pid: i64, query: &str, limit: usize) -> Value {
    evidence_budget(db, wid, pid, query, limit, None)
}

/// `evidence` filled to a TOKEN budget instead of a fixed count: `budget` = (max tokens, passages kept per source). Passages that repeat one already
/// included (the same text in two sources, e.g. a note quoted in a recap) are dropped, and the list stops when the budget is spent.
fn evidence_budget(db: &Connection, wid: i64, pid: i64, query: &str, limit: usize, budget: Option<(usize, usize)>) -> Value {
    evidence_page(db, wid, pid, query, limit, budget, 0, 0, false, false, &[])
}

/// The same, starting `offset` ranked sources down and numbering the citations from `label_base` + 1: a long question is read in pages ("deep read"), each page
/// fitting the window, until `more` says the ranked sources are used up.
/// `open_only`: `[gmonly]`, `[for=]` and `[reveal=]` blocks are left out of what is read (an image prompt, whose picture players may see)
#[allow(clippy::too_many_arguments)]
fn evidence_page(db: &Connection, wid: i64, pid: i64, query: &str, limit: usize, budget: Option<(usize, usize)>, offset: usize, label_base: usize, open_only: bool, open_pictures: bool, skip: &[i64]) -> Value {
    let per_source = budget.map(|b| b.1.clamp(1, 4)).unwrap_or(2);
    ensure_world_groups(db, wid, pid);
    let mut st = match db.prepare(
        "SELECT id, included, pinned, title, kind, ref, COALESCE(full_text,''), COALESCE(excerpt,'')
         FROM ai_project_sources WHERE project_id=?1 AND world_id=?2",
    ) {
        Ok(st) => st,
        Err(_) => return json!({"ok":true,"query":query,"matches":[],"citations":[]}),
    };
    let rows = st
        .query_map(params![pid, wid], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        })
        .and_then(|it| it.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default();
    let terms = query_terms(query);
    let now = now_secs();
    type Cand = (i64, i64, String, String, String, Vec<(usize, String, i64)>);
    let mut candidates: Vec<Cand> = Vec::new();
    // a source (or world item) whose pieces are scored together once every candidate piece of this question is known (BM25 needs the whole set)
    struct Pending { base: i64, sid: i64, title: String, kind: String, reference: String, title_tokens: Vec<String>, pieces: Vec<(usize, String, Vec<String>)> }
    let mut pending: Vec<Pending> = Vec::new();
    // the built-in world groups switched on, and the (kind, ref) of the sources added by hand (those are not searched twice)
    let groups_on: Vec<String> = rows.iter().filter(|r| r.1 != 0 && r.4 == "world").map(|r| r.5.clone()).collect();
    let explicit: std::collections::HashSet<(String, String)> = rows.iter().filter(|r| r.1 != 0 && r.4 != "world").map(|r| (r.4.clone(), r.5.clone())).collect();
    let skipped = |kind: &str, reference: &str| kind == "entity" && reference.parse::<i64>().is_ok_and(|id| skip.contains(&id));
    for (sid, included, pinned, title, kind, reference, full, excerpt) in rows {
        if included == 0 || kind == "world" || skipped(&kind, &reference) || (kind == "made_file" && !made_file_policy_allows(db, wid, pid)) {
            continue;
        }
        let text = if full.is_empty() { excerpt } else { full };
        if text.trim().is_empty() {
            continue;
        }
        let clean_text = clean(&text, SEARCH_CHARS);
        let pieces = split_pieces(&clean_text, 1200);
        // the chunk table is written once per source (a retrieval must not rewrite hundreds of rows every time)
        let have: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_source_chunks WHERE source_id=?1 AND world_id=?2 AND project_id=?3", params![sid,wid,pid], |r| r.get(0)).unwrap_or(0);
        if have == 0 {
            for (index, (start, piece)) in pieces.iter().enumerate() {
                let end = start + piece.chars().count();
                let _ = db.execute("INSERT INTO ai_project_source_chunks (world_id,project_id,source_id,chunk_index,heading,text,start_char,end_char,hash,created_at) VALUES (?1,?2,?3,?4,'',?5,?6,?7,?8,?9)",
                    params![wid, pid, sid, index as i64, piece, *start as i64, end as i64, content_hash(piece), now]);
            }
        }
        // after the chunk table, which keeps the source as it is
        let pieces = if open_only { split_pieces(&without_hidden(&clean_text), 1200) } else { pieces };
        if terms.is_empty() {
            // no question words: each source's opening stands in
            candidates.push((pinned * 15 + 1, sid, title, kind, reference, pieces.into_iter().take(1).map(|(s, p)| (s, p, 0)).collect()));
            continue;
        }
        let title_tokens = rank::tokens(&title);
        let pieces = pieces.into_iter().map(|(start, piece)| { let tk = rank::tokens(&piece); (start, piece, tk) }).collect();
        pending.push(Pending { base: pinned * 15, sid, title, kind, reference, title_tokens, pieces });
    }
    // the whole world, ranked by passage like any source (only when the question has words: with none there is nothing to rank by)
    if !terms.is_empty() {
        for group in groups_on.iter().filter(|g| policy_allows(db, wid, pid, g)) {
            for (kind, id, title, text) in world_corpus(db, wid, pid, group, open_pictures) {
                let text = if open_only { without_hidden(&text) } else { text };
                if explicit.contains(&(kind.to_string(), id.clone())) || skipped(kind, &id) {
                    continue;
                }
                // a cheap pre-check before tokenizing: every token that matches a term contains it as text
                let lower = text.to_lowercase();
                let title_lower = title.to_lowercase();
                if !terms.iter().any(|t| lower.contains(t.as_str()) || title_lower.contains(t.as_str())) {
                    continue;
                }
                let title_tokens = rank::tokens(&title);
                let pieces = split_pieces(&clean(&text, SEARCH_CHARS), 1200).into_iter().map(|(start, piece)| { let tk = rank::tokens(&piece); (start, piece, tk) }).collect();
                pending.push(Pending { base: 0, sid: 0, title, kind: kind.to_string(), reference: id, title_tokens, pieces });
            }
        }
    }
    if !pending.is_empty() {
        let all: Vec<&[String]> = pending.iter().flat_map(|p| p.pieces.iter().map(|x| x.2.as_slice())).collect();
        let bm = rank::Bm25::new(&all);
        for p in pending {
            let title_hits = terms.iter().filter(|t| p.title_tokens.contains(t)).count() as i64;
            let scored: Vec<(usize, String, i64)> = p.pieces.into_iter().map(|(start, piece, tk)| { let sc = (bm.score(&tk, &terms) * 100.0).round() as i64; (start, piece, sc) }).collect();
            let best = scored.iter().map(|x| x.2).max().unwrap_or(0);
            let score = p.base + best + title_hits * 15;
            if score <= 0 {
                continue;
            }
            // the best matching pieces, back in reading order; a pinned or title-matched source with no matching piece still shows its opening
            let mut ranked = scored.clone();
            ranked.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
            let mut top: Vec<(usize, String, i64)> = ranked.into_iter().filter(|x| x.2 > 0).take(per_source).collect();
            if top.is_empty() {
                top = scored.into_iter().take(1).collect();
            }
            top.sort_by_key(|x| x.0);
            candidates.push((score, p.sid, p.title, p.kind, p.reference, top));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.4.cmp(&b.4)));
    let mut matches = Vec::new();
    let mut citations = Vec::new();
    let mut spent = 0usize;
    let mut seen_starts: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut kept = 0usize;
    let total = candidates.len();
    let mut consumed = 0usize;
    for (score, sid, title, kind, reference, pieces) in candidates.into_iter().skip(offset).take(limit) {
        // a passage already in the list (same opening words) adds nothing but tokens
        let pieces: Vec<(usize, String, i64)> = pieces.into_iter().filter(|p| { let key: String = p.1.split_whitespace().take(14).collect::<Vec<_>>().join(" ").to_lowercase(); key.is_empty() || seen_starts.insert(key) }).collect();
        if pieces.is_empty() { consumed += 1; continue; }
        if let Some((max_tokens, _)) = budget {
            let chars: usize = pieces.iter().map(|p| p.1.chars().count()).sum();
            let tokens = (chars as f64 / crate::ai::chars_per_token(&pieces.iter().map(|p| p.1.as_str()).collect::<String>()) as f64).ceil() as usize;
            if kept > 0 && spent + tokens > max_tokens { break; }
            spent += tokens;
        }
        kept += 1;
        consumed += 1;
        let cid = format!("S{}", label_base + kept);
        let parts: Vec<String> = pieces
            .iter()
            .map(|(start, text, _)| {
                let t = text.trim();
                if *start > 0 { format!("…{t}") } else { t.to_string() }
            })
            .collect();
        let excerpt = parts.join("\n\n");
        matches.push(json!({"citation":cid,"source_id":sid,"title":title,"kind":kind,"ref":reference,"score":score,"excerpt":excerpt,"why":"Best-matching passages for the question's words"}));
        citations.push(json!({"id":cid,"source_id":sid,"title":title,"kind":kind,"ref":reference,"excerpt":excerpt}));
    }
    let next_offset = offset + consumed;
    json!({"ok":true,"query":query,"matches":matches,"citations":citations,"tokens_estimate":spent,"next_offset":next_offset,"total":total,"more":next_offset < total})
}

fn without_hidden(text: &str) -> String {
    let (mut out, kept) = entity_steps::hide_parts(text);
    for i in 0..kept.len() {
        out = out.replace(&format!("<<HIDDEN-{}>>", i + 1), "");
    }
    out
}

fn artifact_row(db: &Connection, wid: i64, pid: i64) -> Value {
    let mut rows: Vec<Value> = Vec::new();
    let mut st=match db.prepare("SELECT id,kind,title,body,citations_json,status,created_at,updated_at FROM ai_project_artifacts WHERE project_id=?1 AND world_id=?2 ORDER BY id DESC"){Ok(s)=>s,Err(_)=>return json!({"ok":true,"artifacts":rows})};
    let _=st.query_map(params![pid,wid],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"kind":r.get::<_,String>(1)?,"title":r.get::<_,String>(2)?,"body":r.get::<_,String>(3)?,"citations":serde_json::from_str::<Value>(&r.get::<_,String>(4)?).unwrap_or(json!([])),"status":r.get::<_,String>(5)?,"created_at":r.get::<_,i64>(6)?,"updated_at":r.get::<_,i64>(7)?})))
        .and_then(|it|it.collect::<Result<Vec<_>,_>>()).map(|v|rows=v);
    for row in rows.iter_mut() {
        if row["kind"] == "file" {
            row["file"] = files::for_artifact(db, pid, row["id"].as_i64().unwrap_or(0)).unwrap_or(Value::Null);
        }
    }
    json!({"ok":true,"artifacts":rows})
}

/// The first kind of hiding block (`gmonly`, `for`, `reveal`) that is opened more often than it is closed in `text`.
fn unclosed_directive(text: &str) -> Option<&'static str> {
    let t = text.to_lowercase();
    [("gmonly", "[gmonly]", "[/gmonly]"), ("for", "[for=", "[/for]"), ("reveal", "[reveal=", "[/reveal]")].into_iter()
        .find(|(_, open, close)| t.matches(open).count() > t.matches(close).count()).map(|(n, _, _)| n)
}

/// The quick audit's findings (rule-based, no model), most severe first.
fn audit_findings(db: &Connection, wid: i64) -> Vec<Value> {
    let mut findings = Vec::new();
    if let Ok(mut st)=db.prepare("SELECT lower(trim(name)),COUNT(*),GROUP_CONCAT(id) FROM entities WHERE world_id=?1 AND trim(name)<>'' GROUP BY lower(trim(name)) HAVING COUNT(*)>1"){
        let _=st.query_map(params![wid],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?))).and_then(|it|it.collect::<Result<Vec<_>,_>>()).map(|rows|{for(name,count,ids) in rows{findings.push(json!({"severity":"medium","kind":"duplicate_name","title":format!("Duplicate entity name: {name}"),"detail":format!("{count} entities share this name"),"entity_ids":ids,"suggested_repair":"Merge or rename the duplicate entities"}));}});
    }
    if let Ok(mut st)=db.prepare("SELECT id,name,COALESCE(summary,'') FROM entities WHERE world_id=?1 AND (trim(COALESCE(summary,''))='' OR trim(name)='') LIMIT 100"){
        let _=st.query_map(params![wid],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).and_then(|it|it.collect::<Result<Vec<_>,_>>()).map(|rows|{for(id,name,_summary) in rows{findings.push(json!({"severity":"low","kind":"missing_summary","title":format!("Incomplete entity: {name}"),"detail":"The entity has no summary","entity_id":id,"suggested_repair":"Add a concise canon summary"}));}});
    }
    if let Ok(mut st)=db.prepare("SELECT id,title FROM quests WHERE world_id=?1 AND (trim(COALESCE(summary,''))='' OR trim(COALESCE(body,''))='') LIMIT 100"){
        let _=st.query_map(params![wid],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).and_then(|it|it.collect::<Result<Vec<_>,_>>()).map(|rows|{for(id,title) in rows{findings.push(json!({"severity":"low","kind":"incomplete_quest","title":format!("Incomplete quest: {title}"),"detail":"The quest has no summary or body","quest_id":id,"suggested_repair":"Add a quest summary and GM/session notes"}));}});
    }
    // [gmonly] / [for=..] / [reveal=..] blocks are how a page hides text from players, so their presence is normal. What leaks is a block that is never closed
    // (the player view only strips complete blocks): that is the finding.
    if let Ok(mut st)=db.prepare("SELECT id,name,COALESCE(body,'') FROM entities WHERE world_id=?1 AND COALESCE(visible_to_players,1)=1 AND (lower(COALESCE(body,'')) LIKE '%[gmonly]%' OR lower(COALESCE(body,'')) LIKE '%[for=%' OR lower(COALESCE(body,'')) LIKE '%[reveal=%') LIMIT 500"){
        let rows=st.query_map(params![wid],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).and_then(|it|it.collect::<Result<Vec<_>,_>>()).unwrap_or_default();
        for (id,name,body) in rows {
            if let Some(which)=unclosed_directive(&body) {
                findings.push(json!({"severity":"high","kind":"visibility_boundary","title":format!("Unclosed {which} block in player-visible entity: {name}"),
                    "detail":format!("A {which} block is opened but never closed, so the player view does not strip it and the text after it can reach players"),
                    "entity_id":id,"suggested_repair":"Close the block, or set the entity to GM-only"}));
            }
        }
    }
    let severity_rank = |v: &Value| match v["severity"].as_str() {
        Some("high") => 3,
        Some("medium") => 2,
        _ => 1,
    };
    findings.sort_by(|a, b| severity_rank(b).cmp(&severity_rank(a)));
    findings
}

fn audit(db: &Connection, wid: i64, pid: i64) -> Value {
    let findings = audit_findings(db, wid);
    findings::record(db, wid, pid, &findings);
    findings::close_unfound(db, wid, pid, &["duplicate_name", "missing_summary", "incomplete_quest", "visibility_boundary"], &findings);
    let now = now_secs();
    let _=db.execute("INSERT INTO ai_project_artifacts (world_id,project_id,kind,title,body,citations_json,status,created_at,updated_at) VALUES (?1,?2,'audit','Continuity audit',?3,'[]','review',?4,?5)",
        params![wid,pid,nd_render::py_dumps_compact(&Value::Array(findings.clone())),now,now]);
    json!({"ok":true,"findings":findings,"applied":false})
}

/// At start-up: the chat turns that were running when the server stopped are marked interrupted (in their rows and in their saved chats)
pub(crate) fn sweep_turns(db: &Connection) -> usize {
    turn::sweep(db)
}

/// The cached readings of each entity's pictures and clips, as one text per entity id (cache and stored transcripts only; never a model call)
pub(crate) fn media_texts(db: &Connection, wid: i64) -> std::collections::HashMap<i64, String> {
    media::corpus_texts(db, wid, false)
}

/// What the cache holds for one file of this world (a picture, clip or page), by its url
pub(crate) fn media_cached(db: &Connection, wid: i64, url: &str) -> Option<String> {
    db.query_row("SELECT text FROM ai_media_reads WHERE world_id=?1 AND url=?2 AND trim(text)<>'' ORDER BY created_at DESC LIMIT 1", params![wid, url], |r| r.get::<_, String>(0)).optional().ok().flatten()
}

/// The turns table (made with the other Workbench tables)
pub(crate) fn ensure_turn_table(db: &Connection) -> bool {
    turn::ensure_table(db)
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse_route(&method, uri.path())?;
    // a chat turn carries what was attached to the question (transcripts and documents as text)
    // (WB-46) a saved chat is bigger than 64 KB long before it is too long: the page saves the whole chat (the old limit refused it as "Request body is too large")
    let limit = if matches!(route, Route::SaveChat(_)) { 8 * 1024 * 1024 } else if matches!(route, Route::EntityDraftSave(..)) { 512 * 1024 } else if matches!(route, Route::TurnStart(_) | Route::FileCreate(_) | Route::RunTool(..) | Route::NoteAdd(_)) { 2 * 1024 * 1024 } else { 64 * 1024 };
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), limit).await {
            Ok(b) => b,
            Err(_) => {
                return Some(detail(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Request body is too large",
                ))
            }
        }
    } else {
        bytes::Bytes::new()
    };
    tokio::task::spawn_blocking(move || blocking(&cfg, route, &method, &uri, &headers, &body))
        .await
        .ok()
}

/// Questions the AI asked that nobody has answered yet, across the world. A job or a stats run can ask while
/// the GM is on another page, so the Workbench asks for this list and shows a badge.
fn pending_asks(db: &Connection, wid: i64) -> Value {
    let mut st = match db.prepare("SELECT id, origin, project_id, chat_id, turn_id, job_id, run_id, entity_id, questions_json, created_at FROM ai_asks WHERE world_id=?1 AND status='waiting' ORDER BY created_at DESC LIMIT 60") {
        Ok(s) => s,
        Err(_) => return json!({"ok": true, "asks": []}),
    };
    let rows = st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?, r.get::<_, i64>(6)?, r.get::<_, i64>(7)?, r.get::<_, String>(8)?, r.get::<_, i64>(9)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default();
    let ask_url = |origin: &str, pid: i64, cid: i64, jid: i64, rid: i64, eid: i64| match origin {
        "stats" | "stats_bulk" => format!("/entity/{eid}#ai-stats={rid}"),
        "job" => format!("/workbench/investigate?project={pid}&job={jid}"),
        _ => format!("/workbench?project={pid}&chat={cid}#chat"),
    };
    let asks = rows.into_iter().map(|(id, origin, pid, cid, tid, jid, rid, eid, blob, created)| {
        let v = serde_json::from_str::<Value>(&blob).unwrap_or(Value::Null);
        let qs = v.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
        let url = ask_url(&origin, pid, cid, jid, rid, eid);
        json!({"id": id, "origin": origin, "project_id": pid, "chat_id": cid, "turn_id": tid, "job_id": jid, "run_id": rid, "entity_id": eid,
               "first_question": qs.first().and_then(|q| q.get("question").and_then(Value::as_str)).unwrap_or("").chars().take(200).collect::<String>(),
               "count": qs.len(), "created_at": created, "url": url})
    }).collect::<Vec<Value>>();
    let mut attention = Map::new();
    if let Ok(mut st) = db.prepare(
        "SELECT project_id, origin, chat_id, job_id, run_id, entity_id
         FROM ai_asks WHERE world_id=?1 AND status='waiting' ORDER BY created_at DESC, id DESC",
    ) {
        let all = st
            .query_map(params![wid], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })
            .map(|it| it.flatten().collect::<Vec<_>>())
            .unwrap_or_default();
        for (pid, origin, cid, jid, rid, eid) in all {
            let key = pid.to_string();
            if let Some(row) = attention.get_mut(&key) {
                row["asks"] = json!(row["asks"].as_i64().unwrap_or(0) + 1);
            } else {
                attention.insert(key, json!({"asks": 1, "url": ask_url(&origin, pid, cid, jid, rid, eid)}));
            }
        }
    }
    json!({"ok": true, "asks": asks, "attention": attention})
}

fn blocking(
    cfg: &Config,
    route: Route,
    method: &Method,
    uri: &axum::http::Uri,
    headers: &axum::http::HeaderMap,
    body: &[u8],
) -> Response<Body> {
    let Some(db) = writes::open(cfg) else {
        return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable");
    };
    let _ = crate::startup::ensure_world_workbench(&db);
    let Some(actor) = writes::actor_for(
        &db,
        cfg,
        method.as_str(),
        uri,
        headers,
        now_secs() as u64,
        None,
    ) else {
        return detail(StatusCode::UNAUTHORIZED, "Authentication required");
    };
    if !di::actor_is_gm(&db, actor.user_id) {
        return detail(StatusCode::FORBIDDEN, "GM access required");
    }
    let wid = actor.world_id;
    let input: Map<String, Value> = if body.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(m)) => m,
            _ => return detail(StatusCode::BAD_REQUEST, "Send a JSON object"),
        }
    };

    match route {
        Route::PendingAsks => reply(StatusCode::OK, &pending_asks(&db, wid)),
        Route::Web => reply(StatusCode::OK, &internet::view(&db)),
        Route::WebSave => internet::save_settings(&db, &input),
        Route::WebSiteAdd => internet::add_site(&db, &input),
        Route::WebRestore => internet::restore_defaults(&db),
        Route::WebSite(id) => internet::update_site(&db, id, &input),
        Route::WebSiteDelete(id) => internet::delete_site(&db, id),
        Route::WebTry => internet::try_it(&db, &input),
        Route::ImageGuides(pid) | Route::ImageGuideReset(pid, _) if !project_exists(&db, wid, pid) => detail(StatusCode::NOT_FOUND, "No such project in this world"),
        Route::TagEntities(pid) | Route::ChatPrimary(pid, _) if !project_exists(&db, wid, pid) => detail(StatusCode::NOT_FOUND, "No such project in this world"),
        Route::TagEntities(_) => primary::search(&db, wid, &crate::pages::query_param(uri, "q").unwrap_or_default()),
        Route::ChatPrimary(pid, cid) => primary::save_route(&db, wid, pid, cid, &input),
        Route::StyleGuide(pid) | Route::StyleGuideAct(pid, _) if !project_exists(&db, wid, pid) => detail(StatusCode::NOT_FOUND, "No such project in this world"),
        Route::StyleGuide(_) => style_guide::status(&db, wid),
        Route::StyleGuideAct(pid, act) => match act {
            "scan" => style_guide::scan(cfg, &db, wid, pid, &input, crate::i18n::reply_language_line(headers)),
            "stop" => style_guide::stop(&db, wid),
            "resume" => style_guide::resume(cfg, &db, wid, pid),
            "accept" => style_guide::accept(&db, wid, &input),
            "discard" => style_guide::discard(&db, wid),
            "save" => style_guide::save(&db, wid, &input),
            _ => style_guide::delete(&db, wid),
        },
        Route::ImageGuides(_) if method == Method::GET => image_guides::list(&db),
        Route::ImageGuides(_) => image_guides::save(&db, &input),
        Route::ImageGuideReset(_, gid) => image_guides::reset(&db, &gid),
        Route::EntityDrafts(pid) | Route::EntityDraftNew(pid) | Route::EntityDraft(pid, _) | Route::EntityDraftSave(pid, _) | Route::EntityDraftPreview(pid, _) | Route::EntityDraftCreate(pid, _) | Route::EntityDraftDelete(pid, _) | Route::EntityDraftRun(pid, _) | Route::EntityDraftStop(pid, _) | Route::EntityDraftOffer(pid, _) | Route::EntityDraftAnswers(pid, _) | Route::EntityDraftIdea(pid, _) | Route::EntityDraftEdit(pid) | Route::EntityDraftReview(pid, _) | Route::EntityDraftApply(pid, _) | Route::EntityDraftUnsave(pid, _) | Route::EntityDraftRebase(pid, _) if !project_exists(&db, wid, pid) => {
            detail(StatusCode::NOT_FOUND, "No such project in this world")
        }
        Route::EntityDrafts(pid) => entity_draft::list(cfg, &db, wid, pid),
        Route::EntityDraftNew(pid) => entity_draft::create_draft(cfg, &db, wid, pid, actor.user_id, &input),
        Route::EntityDraft(pid, did) => entity_draft::read(cfg, &db, wid, pid, did),
        Route::EntityDraftRun(pid, did) => entity_run::start(cfg, &db, wid, pid, did, &input, &crate::i18n::page_code(headers)),
        Route::EntityDraftStop(pid, did) => entity_run::stop(cfg, &db, wid, pid, did),
        Route::EntityDraftOffer(pid, did) => entity_run::offer(cfg, &db, wid, pid, did, &input),
        Route::EntityDraftAnswers(pid, did) => entity_ask::answers(cfg, &db, wid, pid, did, &input),
        Route::EntityDraftIdea(pid, did) => entity_ideas::act(cfg, &db, wid, pid, did, &input),
        Route::EntityDraftSave(pid, did) => entity_draft::save(&db, wid, pid, did, &input),
        Route::EntityDraftPreview(pid, did) => entity_draft::preview(&db, wid, pid, did, &input),
        Route::EntityDraftCreate(pid, did) => entity_draft::create(cfg, &db, wid, pid, did, actor.user_id, &input),
        Route::EntityDraftDelete(pid, did) => entity_draft::delete(&db, wid, pid, did),
        Route::EntityDraftEdit(pid) => entity_edit::open(cfg, &db, wid, pid, actor.user_id, &input),
        Route::EntityDraftReview(pid, did) => entity_edit::review(&db, wid, pid, did, &input),
        Route::EntityDraftApply(pid, did) => entity_edit::apply(&db, wid, pid, did, actor.user_id, &input),
        Route::EntityDraftUnsave(pid, did) => entity_edit::unsave(&db, wid, pid, did),
        Route::EntityDraftRebase(pid, did) => entity_edit::rebase(cfg, &db, wid, pid, did, &input),
        Route::PlayerEvidencePreview(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let player_id = input.get("player_id").and_then(Value::as_i64).unwrap_or(0);
            if player_id <= 0 {
                return detail(StatusCode::BAD_REQUEST, "player_id is required");
            }
            let member = db
                .query_row(
                    "SELECT 1 FROM world_memberships WHERE world_id=?1 AND user_id=?2",
                    params![wid, player_id],
                    |_| Ok(()),
                )
                .is_ok();
            if !member {
                return detail(StatusCode::NOT_FOUND, "That player is not in this world");
            }
            let query = clean(
                input.get("query").and_then(Value::as_str).unwrap_or(""),
                500,
            );
            let limit = input
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(8)
                .clamp(1, 20) as usize;
            reply(
                StatusCode::OK,
                &player_evidence_preview(&db, wid, &query, player_id, limit),
            )
        }
        Route::Schedule(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            if method == Method::GET {
                match schedule_row(&db, wid, pid) {
                    Some(row)=>reply(StatusCode::OK,&row),
                    None=>reply(StatusCode::OK,&json!({"ok":true,"enabled":false,"mode":"refresh","interval_hours":24,"next_run_at":0,"last_run_at":0,"use_model":false,"live_start":false}))
                }
            } else {
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mode = input
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("refresh");
                let mode = if ["refresh", "audit"].contains(&mode) {
                    mode
                } else {
                    "refresh"
                };
                let interval = input
                    .get("interval_hours")
                    .and_then(Value::as_i64)
                    .unwrap_or(24)
                    .clamp(1, 168);
                // the model reads only when the GM says so: a request that leaves it out turns it off
                let use_model = mode == "audit" && input.get("use_model").and_then(Value::as_bool) == Some(true);
                // starting at session time: also only when said
                let live_start = input.get("live_start").and_then(Value::as_bool) == Some(true);
                let now = now_secs();
                let next = if enabled { now + interval * 3600 } else { 0 };
                let run_now = input
                    .get("run_now")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let _=db.execute("INSERT INTO ai_project_schedules (world_id,project_id,enabled,mode,interval_hours,next_run_at,last_run_at,created_at,updated_at,use_model,enabled_by,live_start) VALUES (?1,?2,?3,?4,?5,?6,0,?7,?8,?9,?10,?11) ON CONFLICT(world_id,project_id) DO UPDATE SET enabled=excluded.enabled,mode=excluded.mode,interval_hours=excluded.interval_hours,next_run_at=excluded.next_run_at,updated_at=excluded.updated_at,use_model=excluded.use_model,enabled_by=excluded.enabled_by,live_start=excluded.live_start",
                    params![wid,pid,enabled as i64,mode,interval,next,now,now,use_model as i64,actor.user_id,live_start as i64]);
                if run_now {
                    let _=db.execute("UPDATE ai_project_schedules SET last_run_at=?1,updated_at=?2 WHERE project_id=?3 AND world_id=?4",params![now,now,pid,wid]);
                    if mode == "audit" {
                        let _ = findings::start(cfg, &db, wid, pid, use_model, "manual");
                    }
                }
                match schedule_row(&db, wid, pid) {
                    Some(row)=>reply(StatusCode::OK,&row),
                    None=>reply(StatusCode::INTERNAL_SERVER_ERROR,&json!({"ok":false,"detail":"Could not save schedule"}))
                }
            }
        }
        Route::Plan(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let goal = clean(
                input
                    .get("goal")
                    .and_then(Value::as_str)
                    .unwrap_or("Review and produce project work"),
                500,
            );
            let mode = input
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("continuity_sweep");
            let allowed = [
                "lore_architect",
                "rules_analyst",
                "continuity_sweep",
                "session_designer",
                "deep_research",
                "lore_import",
                "new_campaign",
            ];
            let mode = if allowed.contains(&mode) {
                mode
            } else {
                "continuity_sweep"
            };
            let plan = json!({
                "goal":goal,
                "mode":mode,
                "status":"awaiting_approval",
                "steps":[
                    {"tool":"search_project_sources","status":"pending","detail":"Retrieve scoped evidence"},
                    {"tool":"search_entities","status":"pending","detail":"Find related world entities"},
                    {"tool":"get_rules","status":"pending","detail":"Check world rules when relevant"},
                    {"tool":"stage_artifacts","status":"pending","detail":"Draft reviewable findings and media briefs"},
                    {"tool":"review","status":"pending","detail":"Stop before all staged writes"}
                ],
                "max_steps":5
            });
            let now = now_secs();
            let plan_text = nd_render::py_dumps_compact(&plan);
            let _=db.execute("INSERT INTO ai_project_artifacts (world_id,project_id,kind,title,body,citations_json,status,created_at,updated_at) VALUES (?1,?2,'agent_plan',?3,?4,'[]','awaiting_approval',?5,?6)",
                params![wid,pid,format!("Plan: {goal}"),plan_text,now,now]);
            reply(
                StatusCode::OK,
                &json!({"ok":true,"plan":plan,"approved":false}),
            )
        }
        Route::ExecutePlan(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            if input.get("approved").and_then(Value::as_bool) != Some(true) {
                return detail(StatusCode::BAD_REQUEST, "Plan approval is required");
            }
            let evidence = evidence(
                &db,
                wid,
                pid,
                &clean(input.get("goal").and_then(Value::as_str).unwrap_or(""), 500),
                8,
            );
            let audit = audit(&db, wid, pid);
            let artifact = json!({"status":"executed","max_steps":5,"evidence":evidence,"audit":audit["findings"],"writes":[],"note":"No world writes were applied by the agent loop"});
            let now = now_secs();
            let _=db.execute("INSERT INTO ai_project_artifacts (world_id,project_id,kind,title,body,citations_json,status,created_at,updated_at) VALUES (?1,?2,'agent_result','Approved agent plan result',?3,?4,'executed',?5,?6)",
                params![wid,pid,nd_render::py_dumps_compact(&artifact),nd_render::py_dumps_compact(&evidence["citations"]),now,now]);
            reply(StatusCode::OK, &artifact)
        }
        Route::Refresh(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let ids=db.prepare("SELECT id FROM ai_project_sources WHERE project_id=?1 AND world_id=?2 AND included=1").ok().and_then(|mut st|st.query_map(params![pid,wid],|r|r.get::<_,i64>(0)).ok().map(|rows|rows.flatten().collect::<Vec<_>>())).unwrap_or_default();
            for sid in ids {
                if let Some(row) = source_row(&db, wid, pid, sid) {
                    let kind = row["kind"].as_str().unwrap_or("");
                    let reference = row["ref"].as_str().unwrap_or("");
                    if let Some((title, _resolved_kind, excerpt)) =
                        resolve_source(&db, wid, kind, reference)
                    {
                        let now = now_secs();
                        let snapshot = json!({"kind":kind,"ref":reference,"title":title,"excerpt":excerpt,"captured_at":now});
                        let full = full_text_for(&db, wid, kind, reference).unwrap_or_else(|| excerpt.clone());
                        store_source_text(&db, wid, pid, sid, &title, &excerpt, &snapshot, &full, now);
                    } else {
                        let _=db.execute("UPDATE ai_project_sources SET status='missing',updated_at=?1 WHERE id=?2 AND project_id=?3 AND world_id=?4",params![now_secs(),sid,pid,wid]);
                    }
                }
            }
            reply(StatusCode::OK, &list_sources(&db, wid, pid))
        }
        Route::RunTool(pid, name) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let _query = input
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(500)
                .collect::<String>();
            let _limit = input
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(20)
                .clamp(1, 100) as usize;
            let _operation_id = input
                .get("operation_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(128)
                .collect::<String>();
            let result = if tools::WORK_TOOLS.contains(&name.as_str()) {
                tools::run(cfg, &db, wid, pid, &name, &Value::Object(input.clone()), "gm", 0)
            } else {
                run_read_tool(&db, wid, pid, &name, &Value::Object(input.clone()))
            };
            reply(StatusCode::OK, &result)
        }
        Route::Tools(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(
                StatusCode::OK,
                &{ let mut tools_list: Vec<Value> = json!([
                    {"name":"search_entities","access":"read","world_scoped":true},
                    {"name":"get_entity","access":"read","world_scoped":true},
                    {"name":"search_facts","access":"read","world_scoped":true},
                    {"name":"list_quests","access":"read","world_scoped":true},
                    {"name":"get_rules","access":"read","world_scoped":true},
                    {"name":"list_sessions","access":"read","world_scoped":true},
                    {"name":"search_project_sources","access":"read","world_scoped":true},
                    {"name":"stage_entity","access":"write_preview","world_scoped":true},
                    {"name":"stage_quest","access":"write_preview","world_scoped":true},
                    {"name":"stage_fact","access":"write_preview","world_scoped":true},
                    {"name":"stage_rule","access":"write_preview","world_scoped":true},
                    {"name":"stage_session","access":"write_preview","world_scoped":true},
                    {"name":"stage_random_table","access":"write_preview","world_scoped":true},
                    {"name":"create_media_artifact","access":"write_preview","world_scoped":true}
                ]).as_array().cloned().unwrap_or_default(); tools_list.extend(tools::definitions()); json!({"ok":true,"tools":tools_list}) },
            )
        }
        Route::Retrieve(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let query = input
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(500)
                .collect::<String>();
            // a token budget (the page works it out from the model's window) replaces the fixed count: as many passages as fit, up to 60
            let budget = input.get("max_tokens").and_then(Value::as_i64).filter(|n| *n >= 20).map(|n| (n.min(200_000) as usize, input.get("per_source").and_then(Value::as_i64).unwrap_or(2).clamp(1, 4) as usize));
            let limit = input
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(8)
                .clamp(1, if budget.is_some() { 60 } else { 20 }) as usize;
            let offset = input.get("offset").and_then(Value::as_i64).unwrap_or(0).clamp(0, 10_000) as usize;
            let label_base = input.get("label_base").and_then(Value::as_i64).unwrap_or(0).clamp(0, 10_000) as usize;
            reply(StatusCode::OK, &evidence_page(&db, wid, pid, &query, limit, budget, offset, label_base, false, false, &[]))
        }
        Route::Files(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &files::list(&db, wid, pid))
        }
        Route::FileCreate(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            match files::create_file(cfg, &db, wid, pid, &Value::Object(input.clone()), "gm", 0) {
                Ok(f) => reply(StatusCode::OK, &json!({"ok": true, "file": f})),
                Err(e) => detail(StatusCode::BAD_REQUEST, &e),
            }
        }
        Route::FileGet(pid, fid, inline) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            files::serve(&db, wid, pid, fid, inline)
        }
        Route::FileDelete(pid, fid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            files::delete(&db, wid, pid, fid)
        }
        Route::FileUseAsSource(pid, fid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            match files::use_as_source(&db, wid, pid, fid) {
                Ok(()) => reply(StatusCode::OK, &list_sources(&db, wid, pid)),
                Err((code, msg)) => detail(code, &msg),
            }
        }
        Route::FileNotSource(pid, fid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            if !files::remove_as_source(&db, wid, pid, fid) {
                return detail(StatusCode::NOT_FOUND, "No such file in this project");
            }
            reply(StatusCode::OK, &list_sources(&db, wid, pid))
        }
        Route::DeleteArtifact(pid, aid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            // a report only: staged changes it mentions are separate rows and stay; a `file` report takes its file with it
            files::delete_for_artifact(&db, pid, aid);
            let n = db.execute("DELETE FROM ai_project_artifacts WHERE id=?1 AND project_id=?2 AND world_id=?3", params![aid, pid, wid]).unwrap_or(0);
            if n == 0 {
                return detail(StatusCode::NOT_FOUND, "No such report in this project");
            }
            reply(StatusCode::OK, &artifact_row(&db, wid, pid))
        }
        Route::ListArtifacts(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &artifact_row(&db, wid, pid))
        }
        Route::AddArtifact(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let kind = clean(
                input
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("report"),
                32,
            );
            let title = clean(
                input
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Untitled artifact"),
                256,
            );
            let body = clean(
                input.get("body").and_then(Value::as_str).unwrap_or(""),
                60000,
            );
            let citations = input
                .get("citations")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let now = now_secs();
            let _=db.execute("INSERT INTO ai_project_artifacts (world_id,project_id,kind,title,body,citations_json,status,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,'draft',?7,?8)",
                params![wid,pid,kind,title,body,nd_render::py_dumps_compact(&Value::Array(citations)),now,now]);
            reply(StatusCode::OK, &artifact_row(&db, wid, pid))
        }
        Route::Duplicate(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let stamp = "strftime('%Y-%m-%d %H:%M:%S.000000','now')";
            let made = db.execute(&format!("INSERT INTO ai_projects (world_id, name, notes, instructions_json, wb_settings_json, created_at, updated_at) SELECT world_id, substr(name,1,100) || ' (copy)', notes, instructions_json, COALESCE(wb_settings_json,'{{}}'), {stamp}, {stamp} FROM ai_projects WHERE id=?1 AND world_id=?2"), params![pid, wid]).is_ok();
            if !made {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not duplicate the project");
            }
            let new = db.last_insert_rowid();
            // the sources (with what is included and pinned, and their cut-up text) come along (not a made file used as a source: the files stay with the original); chats, reports, drafts and schedules stay with the original
            let cols = |table: &str| -> Vec<String> {
                db.prepare(&format!("PRAGMA table_info({table})")).and_then(|mut st| st.query_map([], |r| r.get::<_, String>(1)).map(|it| it.flatten().collect())).unwrap_or_default()
            };
            let src_cols: Vec<String> = cols("ai_project_sources").into_iter().filter(|c| c != "id").collect();
            let chunk_cols: Vec<String> = cols("ai_project_source_chunks").into_iter().filter(|c| c != "id").collect();
            let old_sources: Vec<i64> = db.prepare("SELECT id FROM ai_project_sources WHERE project_id=?1 AND world_id=?2 AND kind<>'made_file' ORDER BY id").and_then(|mut st| st.query_map(params![pid, wid], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
            let sel_src: Vec<String> = src_cols.iter().map(|c| if c == "project_id" { new.to_string() } else { c.clone() }).collect();
            for old in old_sources {
                let ok = db.execute(&format!("INSERT INTO ai_project_sources ({}) SELECT {} FROM ai_project_sources WHERE id=?1", src_cols.join(","), sel_src.join(",")), [old]).is_ok();
                if !ok {
                    continue;
                }
                let new_src = db.last_insert_rowid();
                let sel_chunk: Vec<String> = chunk_cols.iter().map(|c| match c.as_str() { "project_id" => new.to_string(), "source_id" => new_src.to_string(), other => other.to_string() }).collect();
                let _ = db.execute(&format!("INSERT INTO ai_project_source_chunks ({}) SELECT {} FROM ai_project_source_chunks WHERE source_id=?1", chunk_cols.join(","), sel_chunk.join(",")), [old]);
            }
            let name: String = db.query_row("SELECT name FROM ai_projects WHERE id=?1", [new], |r| r.get(0)).unwrap_or_default();
            reply(StatusCode::OK, &json!({"ok": true, "id": new, "name": name}))
        }
        Route::WbSettings(pid) => {
            let think = crate::pages::query_param(uri, "think").is_some_and(|v| v == "1" || v == "true");
            settings::serve(cfg, &db, wid, pid, method == Method::POST, think, &input)
        }
        Route::ThinkLevels(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            if let (Some(b), Ok(h)) = (crate::ai::backend(&db), tokio::runtime::Handle::try_current()) {
                let m = b.model.clone();
                h.block_on(refresh_levels(&b, &m)); // this runs on a blocking thread: Studio's own Effort list for the loaded model
            }
            reply(StatusCode::OK, &report_of(settings::backend_for(&db, wid, pid)))
        }
        Route::DeepAudit(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let think = Think::for_project(&db, wid, pid, &input);
            // (LM-15) "full" reads every piece; the default, "quick", the first ones
            let full = input.get("mode").and_then(Value::as_str) == Some("full");
            match audit::start(cfg, &db, wid, pid, language::of_flow(&db, wid, pid, None, "", &crate::i18n::page_code(headers)).tail(), think, full) {
                Some(job_id) => reply(StatusCode::OK, &json!({"ok":true,"job_id":job_id,"jobs":list_jobs(&db, wid, pid)["jobs"]})),
                None => detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the audit"),
            }
        }
        Route::AuditEstimate(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &audit::estimate(&db, wid, pid, &Think::for_project(&db, wid, pid, &input)))
        }
        Route::MediaCoverage(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &media::coverage(&db, wid, pid))
        }
        Route::MediaRead(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            if !policy_allows(&db, wid, pid, "entities") {
                return detail(StatusCode::CONFLICT, "This project's source policy leaves the world's entities out, so their media is not read for it");
            }
            if media::running(&db, wid, pid) {
                return detail(StatusCode::CONFLICT, "A media read is already running for this project");
            }
            let only: Option<Vec<i64>> = match input.get("entity_ids") {
                None | Some(Value::Null) => None,
                Some(Value::Array(a)) => Some(a.iter().filter_map(Value::as_i64).filter(|n| *n > 0).take(500).collect()),
                Some(_) => return detail(StatusCode::BAD_REQUEST, "entity_ids must be a list of entity ids"),
            };
            let max_items = input.get("max_items").and_then(Value::as_i64).unwrap_or(media::DEFAULT_PER_RUN as i64).clamp(1, media::MAX_PER_RUN as i64) as usize;
            let unread = media::pending_count(&db, wid, only.as_deref());
            if unread == 0 {
                return reply(StatusCode::OK, &json!({"ok": true, "job_id": Value::Null, "total": 0, "message": "Nothing left to read: every readable picture and recording is already read.", "coverage": media::coverage(&db, wid, pid)}));
            }
            match media::start(cfg, &db, wid, pid, only, max_items) {
                Some(job_id) => reply(StatusCode::OK, &json!({"ok": true, "job_id": job_id, "total": unread.min(max_items), "unread": unread, "jobs": list_jobs(&db, wid, pid)["jobs"]})),
                None => detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start reading the media"),
            }
        }
        Route::Agent(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let goal = clean(input.get("goal").and_then(Value::as_str).unwrap_or(""), 1000);
            if goal.is_empty() {
                return detail(StatusCode::BAD_REQUEST, "Say what the agent should do (goal)");
            }
            let think = Think::for_project(&db, wid, pid, &input);
            // what the request leaves out is what the GM last chose for the project
            let filled = settings::remembered(&db, wid, pid, &input, &Map::new());
            let rules = policy::Policy::of(input.get("intent").and_then(Value::as_str), filled.get("creativity").and_then(Value::as_str), &goal);
            // (Pass 1b) the goal is what Automatic reads
            let out = match language::override_of(&input) {
                Ok(over) => language::of_flow(&db, wid, pid, over.as_deref(), &goal, &crate::i18n::page_code(headers)),
                Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, &e),
            };
            // none asked: the Think level decides (and the model's tier: LM-18)
            let steps = input.get("max_steps").and_then(Value::as_i64);
            match agent::start_agent(cfg, &db, wid, pid, &goal, steps, if matches!(out.code.as_str(), "en" | "ru") { out.tail() } else { format!("{}{}", out.rules(false, false), out.tail()) }, think, rules, (input.get("web").and_then(Value::as_bool) == Some(true)).then(|| clean(input.get("web_lang").and_then(Value::as_str).unwrap_or(""), 5).to_lowercase())) {
                Some(job_id) => reply(StatusCode::OK, &json!({"ok":true,"job_id":job_id,"jobs":list_jobs(&db, wid, pid)["jobs"]})),
                None => detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the agent"),
            }
        }
        Route::Audit(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &audit(&db, wid, pid))
        }
        Route::AuditRun(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            match findings::start(cfg, &db, wid, pid, input.get("model").and_then(Value::as_bool) == Some(true), "manual") {
                Ok(job_id) => reply(StatusCode::OK, &json!({"ok":true,"job_id":job_id,"jobs":list_jobs(&db, wid, pid)["jobs"]})),
                Err(Some(job_id)) => reply(StatusCode::CONFLICT, &json!({"ok":false,"detail":"An audit is already running or paused for this project","job_id":job_id})),
                Err(None) => detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the audit"),
            }
        }
        Route::Findings(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &findings::list(&db, wid, pid, &crate::pages::query_param(uri, "status").unwrap_or_default()))
        }
        Route::FindingDecide(pid, fid) => {
            let status = input.get("status").and_then(Value::as_str).unwrap_or("");
            if !["open", "dismissed", "resolved"].contains(&status) {
                return detail(StatusCode::BAD_REQUEST, "status is open, dismissed or resolved");
            }
            if !project_exists(&db, wid, pid) || !findings::decide(&db, wid, pid, fid, status) {
                return detail(StatusCode::NOT_FOUND, "No such finding in this project");
            }
            reply(StatusCode::OK, &findings::list(&db, wid, pid, "open"))
        }
        Route::LiveState(pid) | Route::LiveStart(pid) if !project_exists(&db, wid, pid) => detail(StatusCode::NOT_FOUND, "No such project in this world"),
        Route::LiveState(pid) => reply(StatusCode::OK, &live::state(&db, wid, pid, now_secs())),
        Route::LiveStart(pid) => {
            let plan = input.get("plan_id").filter(|v| !v.is_null());
            if plan.is_some_and(|v| v.as_i64().is_none()) {
                return detail(StatusCode::BAD_REQUEST, "plan_id is a number");
            }
            live::start(cfg, &db, wid, pid, actor.user_id, plan.and_then(Value::as_i64))
        }
        Route::JobDetail(pid, jid) => match investigation(&db, wid, pid, jid) {
            Some(view) => reply(StatusCode::OK, &view),
            None => detail(StatusCode::NOT_FOUND, "No such investigation in this project"),
        },
        Route::PauseJob(pid, jid) => {
            if !findings::pause(&db, wid, pid, jid) {
                return detail(StatusCode::CONFLICT, "Only a running audit can be paused");
            }
            reply(StatusCode::OK, &list_jobs(&db, wid, pid))
        }
        Route::List(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &list_sources(&db, wid, pid))
        }
        Route::Add(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let Some(kind) = input.get("kind").and_then(Value::as_str) else {
                return detail(StatusCode::BAD_REQUEST, "kind is required");
            };
            let reference = input
                .get("ref")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let allowed = [
                "entity",
                "quest",
                "fact",
                "session",
                "rule",
                "project_file",
                "web",
            ];
            if !allowed.contains(&kind) {
                return detail(StatusCode::BAD_REQUEST, "Unknown source kind");
            }
            let Some((resolved_title, _resolved_kind, excerpt)) =
                resolve_source(&db, wid, kind, reference)
            else {
                return detail(StatusCode::NOT_FOUND, "That source is not in this world");
            };
            let title = clean(
                input
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(&resolved_title),
                256,
            );
            let pinned = input
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let included = input
                .get("included")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            // the same thing added twice is one source (re-adding pins it when asked to)
            if let Some(existing) = db.query_row("SELECT id FROM ai_project_sources WHERE project_id=?1 AND world_id=?2 AND kind=?3 AND ref=?4", params![pid, wid, kind, reference], |r| r.get::<_, i64>(0)).optional().ok().flatten() {
                if input.get("pinned").and_then(Value::as_bool) == Some(true) {
                    let _ = db.execute("UPDATE ai_project_sources SET pinned=1, included=1 WHERE id=?1", params![existing]);
                }
                return reply(StatusCode::OK, &list_sources(&db, wid, pid));
            }
            let status = if kind == "web" { "snapshot" } else { "live" };
            let snapshot = json!({
                "kind": kind,
                "ref": reference,
                "title": title,
                "excerpt": excerpt,
                "captured_at": now_secs()
            });
            let sort: i64 = db
                .query_row(
                    "SELECT COALESCE(MAX(sort),0)+1 FROM ai_project_sources WHERE project_id=?1 AND kind<>'world'",
                    [pid],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            let snapshot_text = nd_render::py_dumps_compact(&snapshot);
            let full = full_text_for(&db, wid, &kind, &reference).unwrap_or_else(|| excerpt.clone());
            let ok = db.execute(
                "INSERT INTO ai_project_sources
                 (world_id, project_id, kind, ref, title, excerpt, snapshot_json, included, pinned, status, sort, updated_at, full_text, hash, retrieved_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                params![wid, pid, kind, reference, title, excerpt, snapshot_text, included as i64, pinned as i64, status, sort, now_secs(), full, content_hash(&full), now_secs()],
            )
            .is_ok();
            if !ok {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save source");
            }
            let sid = db.last_insert_rowid();
            let mut value = list_sources(&db, wid, pid);
            value["added"] = json!(sid);
            reply(StatusCode::OK, &value)
        }
        Route::Update(pid, sid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let exists = source_row(&db, wid, pid, sid);
            if exists.is_none() {
                return detail(StatusCode::NOT_FOUND, "No such source");
            }
            if let Some(v) = input.get("included").and_then(Value::as_bool) {
                let _ = db.execute(
                    "UPDATE ai_project_sources SET included=?1, updated_at=?2 WHERE id=?3 AND project_id=?4 AND world_id=?5",
                    params![v as i64, now_secs(), sid, pid, wid],
                );
            }
            if let Some(v) = input.get("pinned").and_then(Value::as_bool) {
                let _ = db.execute(
                    "UPDATE ai_project_sources SET pinned=?1, updated_at=?2 WHERE id=?3 AND project_id=?4 AND world_id=?5",
                    params![v as i64, now_secs(), sid, pid, wid],
                );
            }
            if let Some(title) = input.get("title").and_then(Value::as_str) {
                let title = clean(title, 256);
                let _ = db.execute(
                    "UPDATE ai_project_sources SET title=?1, updated_at=?2 WHERE id=?3 AND project_id=?4 AND world_id=?5",
                    params![title, now_secs(), sid, pid, wid],
                );
            }
            if input
                .get("refresh")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                if let Some(row) = exists {
                    let kind = row["kind"].as_str().unwrap_or("");
                    let reference = row["ref"].as_str().unwrap_or("");
                    if let Some((title, _resolved_kind, excerpt)) =
                        resolve_source(&db, wid, kind, reference)
                    {
                        let now = now_secs();
                        let snapshot = json!({"kind":kind,"ref":reference,"title":title,"excerpt":excerpt,"captured_at":now});
                        let full = full_text_for(&db, wid, kind, reference).unwrap_or_else(|| excerpt.clone());
                        store_source_text(&db, wid, pid, sid, &title, &excerpt, &snapshot, &full, now);
                    } else {
                        let now = now_secs();
                        let _ = db.execute(
                            "UPDATE ai_project_sources SET status='missing', updated_at=?1 WHERE id=?2 AND project_id=?3 AND world_id=?4",
                            params![now, sid, pid, wid],
                        );
                    }
                }
            }
            reply(StatusCode::OK, &list_sources(&db, wid, pid))
        }
        Route::ListChanges(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &list_changes(&db, wid, pid))
        }
        Route::AddChange(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            match stage_change(&db, wid, pid, &Value::Object(input.clone())) {
                Ok(value) => reply(StatusCode::OK, &value),
                Err((status, message)) => detail(status, &message),
            }
        }
        Route::ApplyChange(pid, cid) => apply_change_by(&db, wid, pid, cid, actor.user_id),
        Route::ChangeDiff(pid, cid) => match change_diff(&db, wid, pid, cid) {
            Some(v) => reply(StatusCode::OK, &v),
            None => detail(StatusCode::NOT_FOUND, "No such change, or it is not one that changes text"),
        },
        Route::EditChange(pid, cid) => {
            let Some(change) = change_row(&db, wid, pid, cid) else {
                return detail(StatusCode::NOT_FOUND, "No such change");
            };
            if change["status"].as_str() != Some("draft") {
                return detail(StatusCode::CONFLICT, "Only a draft can be edited");
            }
            let Some(raw) = input.get("payload").and_then(Value::as_object) else {
                return detail(StatusCode::BAD_REQUEST, "payload must be a JSON object");
            };
            let (kind, action) = (change["kind"].as_str().unwrap_or(""), change["action"].as_str().unwrap_or(""));
            let mut payload = raw.clone();
            let mut checks = change["checks"].as_object().cloned().unwrap_or_default();
            if kind == "entity" {
                if action == "create" && payload.get("name").and_then(Value::as_str).unwrap_or("").trim().is_empty() {
                    return detail(StatusCode::BAD_REQUEST, "Entity name is required");
                }
                let (clean_payload, found) = drafts::normalize_entity(&db, wid, pid, &payload, action == "create");
                payload = clean_payload;
                // what the review remembers about where the draft came from survives an edit (WB-24 batch)
                let kept_batch: Vec<(&str, Value)> = ["batch", "batch_k", "retargeted", "merge_left", "put", "fill"].into_iter().filter_map(|k| checks.get(k).map(|v| (k, v.clone()))).collect();
                checks = found.as_object().cloned().unwrap_or_default();
                for (k, v) in kept_batch { checks.insert(k.into(), v); }
                // (WB-26) the local lore hints are about the new text, and the draft's own old text is not "the world"; a model check (lore_check) was about the old text, so it is gone
                checks.remove("lore");
                if let Some(l) = lore::local_checks(&db, wid, pid, &payload, cid) { checks.insert("lore".into(), l); }
                if action == "create" {
                    let hits = drafts::dupes(&db, wid, pid, &payload, cid);
                    if !hits.is_empty() {
                        checks.insert("dupes".into(), json!(hits));
                    }
                }
            }
            if kind == "entity" && action == "update" {
                let id = change["ref"].as_str().and_then(|r| r.parse::<i64>().ok()).unwrap_or(0);
                let plan = update::plan(&db, wid, id, &payload, write_policy(&db, wid, pid) == "auto_apply", &sets::Scope::of(&db, wid, pid, cid));
                update::listed(&mut checks, &payload, plan.as_ref());
            }
            if kind == notes::KIND {
                let entity = change["ref"].as_str().and_then(|r| r.parse::<i64>().ok()).unwrap_or(0);
                match notes::draft_of(&db, wid, entity, &payload) {
                    Ok((clean_payload, found)) => {
                        payload = clean_payload;
                        checks.insert("warnings".into(), found["warnings"].clone());
                    }
                    Err((status, why)) => return detail(status, &why),
                }
            }
            checks.insert("edited".into(), json!(true));
            let title = if kind == "entity" && action == "create" { payload.get("name").and_then(Value::as_str).map(|n| clean(n, 256)).filter(|n| !n.is_empty()) } else { None };
            let _ = db.execute(
                "UPDATE ai_project_changes SET payload_json=?1, checks_json=?2, title=COALESCE(?3,title), updated_at=?4 WHERE id=?5 AND project_id=?6 AND world_id=?7 AND status='draft'",
                params![nd_render::py_dumps_compact(&Value::Object(payload)), Value::Object(checks).to_string(), title, now_secs(), cid, pid, wid],
            );
            reply(StatusCode::OK, &list_changes(&db, wid, pid))
        }
        Route::RetargetChange(pid, cid) => {
            let Some(change) = change_row(&db, wid, pid, cid) else {
                return detail(StatusCode::NOT_FOUND, "No such change");
            };
            if change["status"].as_str() != Some("draft") {
                return detail(StatusCode::CONFLICT, "Only a draft can be merged into another entity");
            }
            // "Add below": the text a merge left out goes after the entity's own
            if input.get("add_below").and_then(Value::as_bool) == Some(true) {
                let mut checks = change["checks"].as_object().cloned().unwrap_or_default();
                let mut unused = checks.get("merge_left").and_then(Value::as_array).cloned().unwrap_or_default();
                let Some(at) = unused.iter().position(|x| x["code"] == "body_kept") else {
                    return detail(StatusCode::CONFLICT, "This draft has no unused text to add");
                };
                let id = change["ref"].as_str().and_then(|r| r.parse::<i64>().ok()).unwrap_or(0);
                let now_row = drafts::entity_now(&db, wid, id);
                if now_row.is_null() {
                    return detail(StatusCode::NOT_FOUND, "No such entity in this world");
                }
                let mut payload = change["payload"].as_object().cloned().unwrap_or_default();
                let base = payload.get("body").and_then(Value::as_str).or_else(|| now_row["body"].as_str()).unwrap_or("").trim_end().to_string();
                let added = unused.remove(at)["value"].as_str().unwrap_or("").to_string();
                payload.insert("body".into(), json!(if base.is_empty() { added } else { format!("{base}\n\n{added}") }));
                let mut before = change["before"].as_object().cloned().unwrap_or_default();
                before.insert("body".into(), now_row["body"].clone());
                checks.insert("merge_left".into(), Value::Array(unused));
                let plan = update::plan(&db, wid, id, &payload, write_policy(&db, wid, pid) == "auto_apply", &sets::Scope::of(&db, wid, pid, cid));
                update::listed(&mut checks, &payload, plan.as_ref());
                let _ = db.execute(
                    "UPDATE ai_project_changes SET payload_json=?1, before_json=?2, checks_json=?3, updated_at=?4 WHERE id=?5 AND project_id=?6 AND world_id=?7 AND status='draft'",
                    params![nd_render::py_dumps_compact(&Value::Object(payload)), nd_render::py_dumps_compact(&Value::Object(before)), Value::Object(checks).to_string(), now_secs(), cid, pid, wid],
                );
                return reply(StatusCode::OK, &list_changes(&db, wid, pid));
            }
            if change["kind"].as_str() != Some("entity") || change["action"].as_str() != Some("create") {
                return detail(StatusCode::BAD_REQUEST, "Only a draft of a new entity can be turned into a merge");
            }
            let target = input.get("target_id").and_then(Value::as_i64).unwrap_or(0);
            let now_row = drafts::entity_now(&db, wid, target);
            if now_row.is_null() {
                return detail(StatusCode::NOT_FOUND, "No such entity in this world");
            }
            let strategy = input.get("strategy").and_then(Value::as_str).unwrap_or("fill");
            if !["fill", "append", "replace"].contains(&strategy) {
                return detail(StatusCode::BAD_REQUEST, "strategy must be fill, append or replace");
            }
            if strategy == "replace" && input.get("confirm_replace").and_then(Value::as_bool) != Some(true) {
                return detail(StatusCode::CONFLICT, "Replace overwrites the entity's text; send confirm_replace: true to do it");
            }
            let new = change["payload"].as_object().cloned().unwrap_or_default();
            let (payload, unused) = update::merge(&db, wid, target, &now_row, &new, strategy);
            let mut checks = change["checks"].as_object().cloned().unwrap_or_default();
            checks.remove("dupes");
            checks.insert("retargeted".into(), json!({"from": "create", "target_id": target, "strategy": strategy}));
            checks.insert("merge_left".into(), Value::Array(unused));
            let plan = update::plan(&db, wid, target, &payload, write_policy(&db, wid, pid) == "auto_apply", &sets::Scope::of(&db, wid, pid, cid));
            update::listed(&mut checks, &payload, plan.as_ref());
            let title = format!("{} (merge into {})", change["title"].as_str().unwrap_or(""), now_row["name"].as_str().unwrap_or(""));
            let _ = db.execute(
                "UPDATE ai_project_changes SET action='update', ref=?1, title=?2, payload_json=?3, before_json=?4, checks_json=?5, updated_at=?6 WHERE id=?7 AND project_id=?8 AND world_id=?9 AND status='draft'",
                params![target.to_string(), clean(&title, 256), nd_render::py_dumps_compact(&Value::Object(payload)), nd_render::py_dumps_compact(&now_row), Value::Object(checks).to_string(), now_secs(), cid, pid, wid],
            );
            reply(StatusCode::OK, &list_changes(&db, wid, pid))
        }
        Route::DraftsFromText(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let (status, body) = gen::from_text(cfg, &db, wid, pid, &input);
            reply(StatusCode::from_u16(status).unwrap_or(StatusCode::OK), &body)
        }
        Route::AskStats(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &ask::stats(&db, wid, pid))
        }
        // (WB-41) what an entity page would show for this markdown: the entity renderer, then the names of the world linked as on the page (GM-only route)
        Route::RenderMd(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let text = input.get("text").and_then(Value::as_str).unwrap_or("");
            if text.chars().count() > 400_000 {
                return detail(StatusCode::BAD_REQUEST, "The text is too long to preview");
            }
            let html = nd_render::md::render_md(text);
            let linked = crate::pages::autolink_names_all(&db, wid, "1").and_then(|names| nd_render::text::autolink_entities_excluding(&html, &names, None)).unwrap_or(html);
            reply(StatusCode::OK, &json!({"ok": true, "html": linked}))
        }
        // (WB-42) the budget for a length target before anything starts: words, tokens, the share of the window, one go or sections, the time
        Route::LengthEstimate(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let words = input.get("words").and_then(Value::as_i64).unwrap_or(0);
            if words < tune::MIN_WORDS || words > tune::MAX_WORDS {
                return detail(StatusCode::BAD_REQUEST, &format!("words must be from {} to {}", tune::MIN_WORDS, tune::MAX_WORDS));
            }
            let russian = input.get("language").and_then(Value::as_str).map(|l| l == "ru").unwrap_or_else(|| tune::is_russian(input.get("text").and_then(Value::as_str).unwrap_or("")));
            let window = input.get("window").and_then(Value::as_i64).unwrap_or(0);
            let think = input.get("think").and_then(Value::as_str).unwrap_or("off");
            let tier = crate::ai::backend(&db).map_or(light::Tier::Large, |b| light::caps_for(&b, &b.model, input.get("light").and_then(Value::as_str), window).tier);
            reply(StatusCode::OK, &json!({"ok": true, "russian": russian, "estimate": tune::estimate(words, russian, window, 0, think, tier), "threshold_words": tune::sections_above(tier, russian)}))
        }
        Route::CheckChange(pid, cid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let (status, mut body) = lore::model_check(cfg, &db, wid, pid, cid, &language::of_flow(&db, wid, pid, None, "", &crate::i18n::page_code(headers)).tail());
            if status == 200 {
                body["changes"] = list_changes(&db, wid, pid)["changes"].clone();
            }
            reply(StatusCode::from_u16(status).unwrap_or(StatusCode::OK), &body)
        }
        Route::LongStart(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let (status, mut body) = longtext::start(cfg, &db, wid, pid, &input, &crate::i18n::page_code(headers));
            if status == 200 { body["jobs"] = list_jobs(&db, wid, pid)["jobs"].clone(); }
            reply(StatusCode::from_u16(status).unwrap_or(StatusCode::OK), &body)
        }
        Route::Thin(pid) | Route::ThinStart(pid) if !project_exists(&db, wid, pid) => detail(StatusCode::NOT_FOUND, "No such project in this world"),
        Route::Thin(pid) => reply(StatusCode::OK, &thin::list(cfg, &db, wid, pid)),
        Route::ThinStart(pid) => {
            let (status, mut body) = thin::start(cfg, &db, wid, pid, &input, &crate::i18n::page_code(headers));
            if status == 200 {
                body["jobs"] = list_jobs(&db, wid, pid)["jobs"].clone();
            }
            reply(StatusCode::from_u16(status).unwrap_or(StatusCode::CONFLICT), &body)
        }
        Route::BatchStart(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let (status, body) = batch::start(cfg, &db, wid, pid, &input, &crate::i18n::page_code(headers));
            if status == 200 {
                let mut body = body;
                body["jobs"] = list_jobs(&db, wid, pid)["jobs"].clone();
                return reply(StatusCode::OK, &body);
            }
            reply(StatusCode::from_u16(status).unwrap_or(StatusCode::OK), &body)
        }
        Route::Suggest(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let (status, body) = gen::suggest(cfg, &db, wid, pid, &input, &crate::i18n::page_code(headers));
            reply(StatusCode::from_u16(status).unwrap_or(StatusCode::OK), &body)
        }
        Route::ApplyMany(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let ids: Vec<i64> = input.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
            if ids.is_empty() || ids.len() > MAX_APPLY_MANY {
                return detail(StatusCode::BAD_REQUEST, &format!("ids must hold 1 to {MAX_APPLY_MANY} change ids"));
            }
            // (sets.rs) a likely duplicate is held back unless the GM says to create it anyway
            let anyway: Vec<i64> = input.get("allow_duplicate").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
            let mut results = Vec::new();
            let mut applied = Vec::new();
            for id in ids {
                if !anyway.contains(&id) {
                    if let Some(hit) = sets::held(&db, wid, pid, id) {
                        results.push(json!({"id": id, "ok": false, "status": 409, "held": true, "detail": format!("Held back: there is already a {}.", hit["duplicate"]["name"].as_str().unwrap_or("entry with this name")),
                            "duplicates": hit["duplicates"], "ref": Value::Null}));
                        continue;
                    }
                }
                let was = change_row(&db, wid, pid, id).is_some_and(|r| r["status"] == "applied");
                let (status, body) = response_json(apply_change_by(&db, wid, pid, id, actor.user_id));
                let ok = status.is_success();
                if ok && !was {
                    applied.push(id);
                }
                let row = change_row(&db, wid, pid, id);
                results.push(json!({
                    "id": id, "ok": ok, "status": status.as_u16(),
                    "detail": if ok { Value::Null } else { body.get("detail").cloned().unwrap_or(json!("Could not apply this change")) },
                    "ref": row.as_ref().map(|r| r["result_ref"].clone()).unwrap_or(Value::Null),
                }));
            }
            sets::mark(&db, &applied);
            let mut out = list_changes(&db, wid, pid);
            out["results"] = json!(results);
            reply(StatusCode::OK, &out)
        }
        Route::UndoSet(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            sets::undo_set(&db, wid, pid, input.get("set").and_then(Value::as_i64).unwrap_or(0))
        }
        Route::DiscardChange(pid, cid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let Some(change) = change_row(&db, wid, pid, cid) else {
                return detail(StatusCode::NOT_FOUND, "No such change");
            };
            if change["status"].as_str() != Some("draft") {
                return detail(StatusCode::CONFLICT, "Only a draft can be discarded (an applied change is undone instead)");
            }
            let _ = db.execute("UPDATE ai_project_changes SET status='discarded',updated_at=?1 WHERE id=?2 AND project_id=?3 AND world_id=?4", params![now_secs(), cid, pid, wid]);
            reply(StatusCode::OK, &list_changes(&db, wid, pid))
        }
        Route::UndoChange(pid, cid) => undo_change(&db, wid, pid, cid, input.get("force").and_then(Value::as_bool) == Some(true)),
        Route::ListPlaybooks(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(
                StatusCode::OK,
                &json!({"ok":true,"playbooks":[
                    {"id":"new_campaign","title":"New Campaign","description":"Build a campaign overview, factions, regions, opening quest and central threat."},
                    {"id":"prepare_session","title":"Prepare Next Session","description":"Combine prior sessions, party state, quests and pinned lore into a session plan."},
                    {"id":"lore_import","title":"Lore Import","description":"Extract candidates from project sources and stage entity imports."},
                    {"id":"rules_audit","title":"Rules Audit","description":"Find contradictions and produce a player-facing rules summary."},
                    {"id":"continuity_sweep","title":"Continuity Sweep","description":"Find contradictions, stale facts and dangling references."},
                    {"id":"deep_research","title":"Deep Research","description":"Plan cited research and stage canon/speculation separately."}
                ]}),
            )
        }
        Route::RunPlaybook(pid, name) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let allowed = [
                "new_campaign",
                "prepare_session",
                "lore_import",
                "rules_audit",
                "continuity_sweep",
                "deep_research",
            ];
            if !allowed.contains(&name.as_str()) {
                return detail(StatusCode::BAD_REQUEST, "Unknown playbook");
            }
            let plan: Vec<Value> = match name.as_str() {
                "prepare_session" => vec![
                    json!({"step":"load","detail":"Load prior sessions and party state"}),
                    json!({"step":"retrieve","detail":"Retrieve relevant quests, facts and evidence"}),
                    json!({"step":"draft","detail":"Draft scenes, NPC briefs, clues and GM twists"}),
                    json!({"step":"review","detail":"Review player-safe and GM-only sections"}),
                ],
                "lore_import" => vec![
                    json!({"step":"read","detail":"Read project source files"}),
                    json!({"step":"extract","detail":"Extract named lore candidates"}),
                    json!({"step":"deduplicate","detail":"Detect duplicate entities and facts"}),
                    json!({"step":"stage","detail":"Stage entity/import drafts for approval"}),
                ],
                "rules_audit" => vec![
                    json!({"step":"index","detail":"Index world rules sections"}),
                    json!({"step":"compare","detail":"Find ambiguous or contradictory rules"}),
                    json!({"step":"draft","detail":"Draft clarifications and a player-facing summary"}),
                    json!({"step":"review","detail":"Review with GM approval"}),
                ],
                "continuity_sweep" => vec![
                    json!({"step":"index","detail":"Index entities and facts"}),
                    json!({"step":"scan","detail":"Detect timelines, factions and dangling references"}),
                    json!({"step":"rank","detail":"Rank contradictions by severity"}),
                    json!({"step":"stage","detail":"Stage repair drafts"}),
                ],
                "deep_research" => vec![
                    json!({"step":"scope","detail":"Create a source and claim scope"}),
                    json!({"step":"research","detail":"Collect approved external/world sources"}),
                    json!({"step":"cite","detail":"Rank and cite supporting claims"}),
                    json!({"step":"separate","detail":"Separate canon, inference and speculation"}),
                    json!({"step":"draft","detail":"Stage entity/fact drafts"}),
                ],
                _ => vec![
                    json!({"step":"scope","detail":"Define campaign tone and scope"}),
                    json!({"step":"draft","detail":"Draft overview, factions and regions"}),
                    json!({"step":"stage","detail":"Stage opening quest and central threat"}),
                    json!({"step":"review","detail":"Review player-safe and GM-only content"}),
                ],
            };
            let plan_text = nd_render::py_dumps_compact(&Value::Array(plan.clone()));
            // what the playbook works on: the goal typed for this run, else the project's own goal, else the playbook's usual task - never nothing (the model would wait for input)
            let (notes, instructions_raw): (String, String) = db.query_row("SELECT COALESCE(notes,''), COALESCE(instructions_json,'{}') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or_default();
            let ins: Value = serde_json::from_str(&instructions_raw).unwrap_or(json!({}));
            let ins_text = |k: &str| ins.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
            let asked_goal = clean(input.get("goal").and_then(Value::as_str).unwrap_or(""), 1000);
            let default_task = match name.as_str() {
                "prepare_session" => "Prepare the next game session for this world: where things stand, which quests and threads are open, what each faction and key NPC wants, then scenes, NPC notes, clues and a few GM twists.",
                "continuity_sweep" => "Sweep the world for continuity problems: contradictions (dates, leaders, memberships, rules stated two ways), duplicate or near-duplicate pages, and loose threads. Quote the passages that clash.",
                "lore_import" => "Find the named people, places, factions and items the sources mention that have no page of their own, and propose a draft page for each of the important ones using only what the sources say.",
                "rules_audit" => "Review the world's rules text for ambiguous, contradictory or missing rules and suggest precise rewrites.",
                "deep_research" => "Research this world's sources thoroughly: what they establish, how it fits together, what is uncertain or unknown, and the most interesting open questions.",
                _ => "Outline a campaign for this world: its tone and scope, the central threat, the factions and regions involved, and a strong opening quest.",
            };
            let goal = if !asked_goal.is_empty() { asked_goal } else if !ins_text("goal").is_empty() { ins_text("goal") } else { default_task.to_string() };
            // the evidence the playbook reads: the project's included sources ranked against the goal and notes (pinned first), as cited passages
            let think = Think::for_project(&db, wid, pid, &input);
            let ev = evidence(&db, wid, pid, &clean(&format!("{goal} {notes}"), 400), think.evidence_limit(10));
            let source_context: String = ev["citations"].as_array().map(|c| {
                c.iter().map(|x| format!("[{}] {}:\n{}", x["id"].as_str().unwrap_or(""), x["title"].as_str().unwrap_or(""), x["excerpt"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n\n")
            }).unwrap_or_default();
            let mut brief = String::new();
            for (label, key) in [("Role", "role"), ("Scope", "scope"), ("Style", "style"), ("Output", "output_policy"), ("Players", "player_boundary")] {
                let v = ins_text(key);
                if !v.is_empty() {
                    brief.push_str(&format!("{label}: {v}\n"));
                }
            }
            if !notes.trim().is_empty() {
                brief.push_str(&format!("Project notes: {}\n", clean(&notes, 1500)));
            }
            let method = think.method();
            let system = format!(
                "You are a careful analyst and writer working for the game master of a tabletop campaign world. Work only from the evidence you are given; mark anything the evidence does not support as inference or unknown, and never invent canon beyond it. Keep GM-only and player-visible material apart. Deliver the finished result in this reply: do not ask the GM for more input and do not describe your own status or protocol; if something is missing, say what you assumed and carry on.{}{}",
                method, language::of_flow(&db, wid, pid, None, &goal, &crate::i18n::page_code(headers)).tail()
            );
            let prompt = format!(
                "Playbook: {name}.\n\nGoal: {goal}\n\n{}Evidence sources (cite them as [S1], [S2] ... where you use them):\n{}\n\nSteps to follow:\n{}\n\nWrite the result now.",
                if brief.is_empty() { String::new() } else { format!("{brief}\n") },
                if source_context.is_empty() { "(No evidence matched; work from the goal and say what is unknown.)" } else { &source_context },
                plan.iter().map(|st| format!("- {}", st["detail"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n")
            );
            let messages = nd_render::py_dumps_compact(&json!([{"role":"user","content":prompt}]));
            let chat_id = db.execute(
                "INSERT INTO chat_jobs (world_id,created_by_user_id,prompt,messages_json,system,model,options_json,status,created_at,updated_at)
                 VALUES (?1,?2,?3,?4,?5,'',?8,'pending',?6,?7)",
                params![wid,actor.user_id,clean(&prompt,500),messages,system,now_secs(),now_secs(),
                    if think.on { json!({"_think": true, "_effort": think.effort, "_level": think.effort, "_preserve": think.preserve, "_extra_passes": think.extra_passes, "_light": think.light}).to_string() } else { "{}".to_string() }],
            ).is_ok().then(|| db.last_insert_rowid());
            let Some(chat_id) = chat_id else {
                return detail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not start playbook AI job",
                );
            };
            crate::ai::start_chat_job(chat_id);
            let result = json!({"ok":true,"chat_job_id":chat_id,"goal":goal,"think":think.label(),"summary":"AI planning job started","citations":ev["citations"]});
            let result_text = nd_render::py_dumps_compact(&result);
            let now = now_secs();
            let inserted = db.execute(
                "INSERT INTO ai_project_jobs (world_id,project_id,playbook,status,plan_json,result_json,created_at,updated_at)
                 VALUES (?1,?2,?3,'pending',?4,?5,?6,?7)",
                params![wid,pid,name,plan_text,result_text,now,now],
            ).is_ok();
            if !inserted {
                return detail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not start playbook",
                );
            }
            reply(StatusCode::OK, &list_jobs(&db, wid, pid))
        }
        Route::ListJobs(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let mut jobs = list_jobs(&db, wid, pid);
            // (LM-11) a job standing aside for a chat turn says so
            for job in jobs["jobs"].as_array_mut().into_iter().flatten() {
                if job["status"] == json!("running") && job["id"].as_i64().is_some_and(|id| priority::is_waiting(&cfg.db_path, id)) {
                    job["waiting_for_chat"] = json!(true);
                }
            }
            reply(StatusCode::OK, &jobs)
        }
        Route::AnswerJob(pid, jid, skip) => {
            let Some((ask_id, status)) = db.query_row("SELECT COALESCE(json_extract(result_json,'$.ask_id'),0), status FROM ai_project_jobs WHERE id=?1 AND project_id=?2 AND world_id=?3", params![jid, pid, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).ok() else {
                return detail(StatusCode::NOT_FOUND, "No such job in this project");
            };
            if status != "waiting" || ask_id <= 0 {
                return detail(StatusCode::CONFLICT, "This job is not waiting for an answer");
            }
            let Some(ask) = ask::saved(&db, ask_id).and_then(|v| ask::Ask::from_value(&v)) else {
                return detail(StatusCode::CONFLICT, "The questions are gone");
            };
            let (text, row) = if skip {
                (ask::skip_text().to_string(), "skipped")
            } else {
                match ask::validate_answers(&ask, &Value::Object(input.clone())).map(|a| {
                    let ids: Vec<String> = input.get("remember").and_then(Value::as_array).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                    settings::remember(&db, wid, pid, &ask::pref_lines(&ask, &a, &ids));
                    ask::answer_text(&ask, &a)
                }) {
                    Ok(t) => (t, "answered"),
                    Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, &e),
                }
            };
            let claimed = db.execute("UPDATE ai_asks SET status=?1, answers_json=?2, answered_by=?3, answered_at=?4 WHERE id=?5 AND status='waiting'", params![row, input.get("answers").map(|a| a.to_string()).unwrap_or_default(), actor.user_id, now_secs(), ask_id]).unwrap_or(0);
            if claimed == 0 {
                return detail(StatusCode::CONFLICT, "Those questions were already answered");
            }
            if !agent::resume_agent(cfg, &db, wid, pid, jid, text) {
                return detail(StatusCode::CONFLICT, "The job could not be continued");
            }
            reply(StatusCode::OK, &json!({"ok": true, "job_id": jid}))
        }
        Route::CancelJob(pid, jid) => {
            // pictures a fill job is looking at are skipped at once
            thin::request_stop(&cfg.db_path, &db, wid, pid, jid);
            let _ = db.execute("UPDATE ai_asks SET status='cancelled' WHERE job_id=?1 AND status='waiting'", params![jid]);
            if let Ok(result_text) = db.query_row(
                "SELECT result_json FROM ai_project_jobs WHERE id=?1 AND project_id=?2 AND world_id=?3",
                params![jid,pid,wid],
                |r| r.get::<_,String>(0),
            ) {
                if let Ok(result) = serde_json::from_str::<Value>(&result_text) {
                    if let Some(chat_id) = result.get("chat_job_id").and_then(Value::as_i64) {
                        let status: Option<String> = db.query_row(
                            "SELECT status FROM chat_jobs WHERE id=?1 AND world_id=?2",
                            params![chat_id,wid],
                            |r| r.get(0),
                        ).ok();
                        if matches!(status.as_deref(), Some("pending")|Some("generating")) {
                            crate::jobs::abort("chat_jobs", chat_id);
                            let _ = db.execute("UPDATE chat_jobs SET status='cancelled',error='Cancelled from World Workbench.',updated_at=?1 WHERE id=?2 AND world_id=?3",
                                params![now_secs(),chat_id,wid]);
                        }
                    }
                }
            }
            let _ = db.execute("UPDATE ai_project_jobs SET status='cancelled',updated_at=?1 WHERE id=?2 AND project_id=?3 AND world_id=?4",
                params![now_secs(),jid,pid,wid]);
            reply(StatusCode::OK, &list_jobs(&db, wid, pid))
        }
        Route::RestartJob(pid, jid) => {
            // (WB-24) a batch continues where it stopped: the finished items stay
            let playbook_of = db.query_row("SELECT playbook FROM ai_project_jobs WHERE id=?1 AND project_id=?2 AND world_id=?3", params![jid, pid, wid], |r| r.get::<_, String>(0)).optional().ok().flatten();
            if playbook_of.as_deref() == Some("agent") {
                if agent::resume_interrupted_confirmed(cfg, &db, wid, pid, jid) {
                    return reply(StatusCode::OK, &list_jobs(&db, wid, pid));
                }
                return detail(StatusCode::CONFLICT, "This agent checkpoint cannot be continued");
            }
            if playbook_of.as_deref() == Some(findings::PLAYBOOK) {
                if findings::resume(cfg, &db, wid, pid, jid) {
                    return reply(StatusCode::OK, &list_jobs(&db, wid, pid));
                }
                return detail(StatusCode::CONFLICT, "This audit cannot be continued yet: try again in a moment");
            }
            if playbook_of.as_deref() == Some(longtext::PLAYBOOK) {
                return match longtext::resume(cfg, &db, wid, pid, jid) {
                    Ok(()) => reply(StatusCode::OK, &list_jobs(&db, wid, pid)),
                    Err((status, why)) => detail(StatusCode::from_u16(status).unwrap_or(StatusCode::CONFLICT), &why),
                };
            }
            if playbook_of.as_deref() == Some(thin::PLAYBOOK) {
                return match thin::resume(cfg, &db, wid, pid, jid) {
                    Ok(()) => reply(StatusCode::OK, &list_jobs(&db, wid, pid)),
                    Err((status, why)) => detail(StatusCode::from_u16(status).unwrap_or(StatusCode::CONFLICT), &why),
                };
            }
            if playbook_of.as_deref() == Some(batch::PLAYBOOK) {
                return match batch::resume(cfg, &db, wid, pid, jid) {
                    Ok(()) => reply(StatusCode::OK, &list_jobs(&db, wid, pid)),
                    Err((status, why)) => detail(StatusCode::from_u16(status).unwrap_or(StatusCode::CONFLICT), &why),
                };
            }
            let result_text = db.query_row(
                "SELECT result_json FROM ai_project_jobs WHERE id=?1 AND project_id=?2 AND world_id=?3",
                params![jid,pid,wid],
                |r| r.get::<_,String>(0),
            ).optional().ok().flatten();
            if let Some(result_text) = result_text {
                if let Ok(result) = serde_json::from_str::<Value>(&result_text) {
                    if let Some(chat_id) = result.get("chat_job_id").and_then(Value::as_i64) {
                        if crate::ai::restart_chat_job(&db, chat_id).is_some() {
                            let _ = db.execute("UPDATE ai_project_jobs SET status='pending',error='',updated_at=?1 WHERE id=?2 AND project_id=?3 AND world_id=?4",
                                params![now_secs(),jid,pid,wid]);
                            return reply(StatusCode::OK, &list_jobs(&db, wid, pid));
                        }
                    }
                }
            }
            detail(
                StatusCode::CONFLICT,
                "This playbook job cannot be restarted",
            )
        }
        Route::TurnStart(pid) => {
            // who is asking, for a note an auto-applying project writes at once (never taken from the request)
            let mut input = input.clone();
            input.insert("_actor".into(), json!(actor.user_id));
            turn::start(cfg, &db, wid, pid, &input, &crate::i18n::page_code(headers))
        }
        Route::NoteAdd(pid) | Route::NoteWrite(pid) if !project_exists(&db, wid, pid) => detail(StatusCode::NOT_FOUND, "No such project in this world"),
        Route::NoteAdd(pid) => {
            let (status, body) = notes::add(&db, wid, pid, actor.user_id, &input);
            reply(status, &body)
        }
        Route::NoteWrite(pid) => {
            let (status, body) = notes::write(cfg, &db, wid, pid, &input, &crate::i18n::page_code(headers));
            reply(status, &body)
        }
        Route::TurnGet(pid, tid) => turn::get(&db, wid, pid, tid, uri),
        Route::TurnResume(pid, tid) => turn::resume(cfg, &db, wid, pid, tid, &input),
        Route::TurnCancel(pid, tid) => {
            // pictures being looked at for it stop too
            entity_pictures::request_skip(&cfg.db_path, &format!("turn:{tid}"));
            turn::cancel(&db, wid, pid, tid)
        }
        Route::TurnSkipLook(pid, tid) => {
            let here = db.query_row("SELECT 1 FROM ai_chat_turns WHERE id=?1 AND project_id=?2 AND world_id=?3 AND status='running'", params![tid, pid, wid], |_| Ok(())).is_ok();
            if here { entity_pictures::request_skip(&cfg.db_path, &format!("turn:{tid}")); }
            reply(StatusCode::OK, &json!({"ok": here}))
        }
        Route::EntityDraftSkipLook(pid, did) => {
            let here = entity_draft::fetch(&db, wid, pid, did).is_some();
            if here { entity_pictures::request_skip(&cfg.db_path, &format!("draft:{did}")); }
            reply(StatusCode::OK, &json!({"ok": here}))
        }
        Route::PictureLook(pid) if !project_exists(&db, wid, pid) => detail(StatusCode::NOT_FOUND, "No such project in this world"),
        Route::PictureLook(pid) => {
            let entity = input.get("entity_id").and_then(Value::as_i64).unwrap_or(0);
            let url = input.get("url").and_then(Value::as_str).unwrap_or("");
            let again = input.get("again").and_then(Value::as_bool) == Some(true);
            drop(db);
            match tokio::runtime::Handle::current().block_on(entity_pictures::look_route(cfg, wid, pid, entity, url, again)) {
                Ok(text) => reply(StatusCode::OK, &json!({"ok": true, "description": text})),
                Err((status, why)) => detail(status, &why),
            }
        }
        Route::TurnAnswer(pid, tid, skip) => turn::answer(cfg, &db, wid, pid, tid, actor.user_id, &input, skip),
        Route::TurnAnswerChange(pid, tid) => turn::change_answer(cfg, &db, wid, pid, tid, actor.user_id, &input),
        Route::TurnChoose(pid, tid) => turn::choose(cfg, &db, wid, pid, tid, &input),
        Route::TurnStageTakes(pid, tid) => turn::stage_picks(&db, wid, pid, tid, &input),
        Route::TurnMixTakes(pid, tid) => turn::mix_takes(&db, wid, pid, tid, &input),
        Route::TurnRegenerate(pid, tid, slot) => turn::regenerate(cfg, &db, wid, pid, tid, slot, &input),
        Route::ListChats(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &search_chats(&db, wid, pid, &crate::pages::query_param(uri, "q").unwrap_or_default()))
        }
        Route::GetChat(pid, cid) => {
            let row = db.query_row("SELECT id, title, messages_json, updated_at FROM ai_project_chats WHERE id=?1 AND project_id=?2 AND world_id=?3", params![cid, pid, wid],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))).optional().ok().flatten();
            match row {
                Some((id, title, msgs, at)) => {
                    let mut list = serde_json::from_str::<Value>(&msgs).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
                    // (WB-29) a card the server no longer waits for is not shown as waiting
                    turn::reconcile_waiting(&db, id, &mut list);
                    // (WB-46) "Load earlier": the newest N first (limit), then the N before an index (before); without limit the whole chat (the archives of the summaries are never sent)
                    let num = |k: &str| crate::pages::query_param(uri, k).and_then(|v| v.parse::<usize>().ok());
                    let mut out = compact::page_of(&list, num("limit"), num("before"));
                    out["ok"] = json!(true); out["id"] = json!(id); out["title"] = json!(title); out["updated_at"] = json!(at);
                    out["primary"] = json!(primary::chips(&db, wid, &primary::saved(&db, wid, pid, id)));
                    reply(StatusCode::OK, &out)
                }
                None => detail(StatusCode::NOT_FOUND, "No such chat"),
            }
        }
        Route::SaveChat(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            // a rename sends only {id, title}: change the title and leave every saved message exactly as it is
            if input.get("messages").is_none() {
                if let (Some(cid), Some(title)) = (input.get("id").and_then(Value::as_i64), input.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty())) {
                    let title = clean(title, 80).replace('\n', " ");
                    let n = db.execute("UPDATE ai_project_chats SET title=?1, updated_at=?2 WHERE id=?3 AND project_id=?4 AND world_id=?5", params![title, now_secs(), cid, pid, wid]).unwrap_or(0);
                    if n == 0 {
                        return detail(StatusCode::NOT_FOUND, "No such chat");
                    }
                    let mut out = list_chats(&db, wid, pid);
                    out["id"] = json!(cid);
                    return reply(StatusCode::OK, &out);
                }
            }
            // messages: [{role: "user"|"assistant", content, citations?}] - kept as the page sent them, bounded
            let Some(list) = input.get("messages").and_then(Value::as_array) else { return detail(StatusCode::BAD_REQUEST, "messages must be a list") };
            let mut kept: Vec<Value> = Vec::new();
            for m in list.iter().rev().take(compact::CHAT_MESSAGES_KEPT).collect::<Vec<_>>().into_iter().rev() {
                let role = m.get("role").and_then(Value::as_str).unwrap_or("");
                let content = m.get("content").and_then(Value::as_str).unwrap_or("");
                // an answer still being written by a server-side turn has no text yet but is kept (its turn id and state say what it is)
                let running_turn = role == "assistant" && ["running", "waiting"].contains(&m.get("state").and_then(Value::as_str).unwrap_or("")) && m.get("turn").and_then(Value::as_i64).is_some();
                if !["user", "assistant"].contains(&role) || (content.is_empty() && !running_turn) {
                    continue;
                }
                let mut one = json!({"role": role, "content": clean(content, 60000)});
                if let Some(c) = m.get("citations").and_then(Value::as_array) {
                    one["citations"] = json!(turn::slim_cites(c, turn::EXCERPT_KEEP));
                }
                // what was attached to a question (pictures, audio with its transcript, documents): kept so the chat can be reopened and continued
                if role == "user" {
                    let kept_att = turn::kept_attachments(m.get("attachments"));
                    if !kept_att.is_empty() {
                        one["attachments"] = json!(kept_att);
                    }
                }
                // questions the model asked, the GM's structured answers, and the variants of an answer (kept whole, bounded)
                if let Some(a) = m.get("ask").filter(|a| a.is_object()).filter(|a| a.to_string().len() <= 20_000) {
                    one["ask"] = a.clone();
                }
                if let Some(a) = m.get("answers").filter(|a| a.is_object()).filter(|a| a.to_string().len() <= 5_000) {
                    one["answers"] = a.clone();
                }
                if let Some(i) = m.get("ask_id").and_then(Value::as_i64) {
                    one["ask_id"] = json!(i);
                }
                if let Some(vs) = m.get("variants").and_then(Value::as_array).filter(|v| !v.is_empty()) {
                    let vs: Vec<Value> = vs.iter().take(4).filter(|v| v.is_object()).map(|v| {
                        let mut v = v.clone();
                        if let Some(c) = v.get("content").and_then(Value::as_str) { v["content"] = json!(clean(c, 60000)); }
                        if let Some(c) = v.get("label").and_then(Value::as_str) { v["label"] = json!(clean(c, 60)); }
                        v
                    }).collect();
                    one["variants"] = json!(vs);
                }
                if let Some(n) = m.get("chosen").and_then(Value::as_i64).filter(|n| (1..=4).contains(n)) {
                    one["chosen"] = json!(n);
                }
                if let Some(n) = m.get("parent").and_then(Value::as_i64) {
                    one["parent"] = json!(n);
                }
                // (WB-46) a starred message, and an auto-summary with the originals it stands for, are kept as they are
                if m.get("starred").and_then(Value::as_bool) == Some(true) { one["starred"] = json!(true); }
                if compact::is_summary(m) {
                    for k in ["auto_summary", "id", "summarised", "compacted_at", "fallback", "edited", "archive"] {
                        if let Some(v) = m.get(k) { one[k] = v.clone(); }
                    }
                }
                // what the Think levels add to an answer: the working notes, the level, how long it took
                if role == "assistant" {
                    if let Some(n) = m.get("notes").and_then(Value::as_str).filter(|n| !n.is_empty()) {
                        one["notes"] = json!(clean(n, 20000));
                    }
                    if let Some(d) = m.get("ask_diag").and_then(Value::as_array).filter(|d| !d.is_empty()) {
                        one["ask_diag"] = json!(d.iter().filter_map(Value::as_str).take(8).map(|x| clean(x, 300)).collect::<Vec<_>>());
                    }
                    if let Some(t) = m.get("think").and_then(Value::as_str) {
                        one["think"] = json!(clean(t, 24));
                    }
                    if let Some(ms) = m.get("ms").and_then(Value::as_i64).filter(|n| *n >= 0) {
                        one["ms"] = json!(ms);
                    }
                    // what it was sampled with (the meta line), and the explicit options kept for "ask again"
                    if let Some(sl) = m.get("sampling").and_then(Value::as_str).filter(|n| !n.is_empty()) {
                        one["sampling"] = json!(clean(sl, 120));
                    }
                    if let Some(o) = m.get("sampling_opts").and_then(|o| settings::validate(o).ok()).filter(|o| !o.is_empty()) {
                        one["sampling_opts"] = Value::Object(o);
                    }
                    // which server-side turn wrote it and how it ended (running / done / error / cancelled / interrupted)
                    if let Some(tid) = m.get("turn").and_then(Value::as_i64) {
                        one["turn"] = json!(tid);
                        if let Some(s) = m.get("state").and_then(Value::as_str).filter(|s| ["running", "done", "error", "cancelled", "interrupted", "waiting", "answered", "superseded"].contains(s)) {
                            one["state"] = json!(s);
                        }
                        if let Some(e) = m.get("error").and_then(Value::as_str).filter(|e| !e.is_empty()) {
                            one["error"] = json!(clean(e, 600));
                        }
                    }
                }
                kept.push(one);
            }
            let text = nd_render::py_dumps_compact(&Value::Array(kept.clone()));
            if text.len() > turn::CHAT_MAX {
                return detail(StatusCode::PAYLOAD_TOO_LARGE, "This chat is too long to keep; compact the old messages or start a new chat");
            }
            let title = clean(input.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| kept.iter().find(|m| m["role"] == "user").and_then(|m| m["content"].as_str()).unwrap_or("New chat")), 80).replace('\n', " ");
            let now = now_secs();
            let id = match input.get("id").and_then(Value::as_i64) {
                Some(cid) => {
                    let n = db.execute("UPDATE ai_project_chats SET messages_json=?1, title=CASE WHEN ?2<>'' THEN ?2 ELSE title END, updated_at=?3 WHERE id=?4 AND project_id=?5 AND world_id=?6", params![text, if input.get("title").is_some() { title.clone() } else { String::new() }, now, cid, pid, wid]).unwrap_or(0);
                    if n == 0 {
                        return detail(StatusCode::NOT_FOUND, "No such chat");
                    }
                    cid
                }
                None => {
                    if db.execute("INSERT INTO ai_project_chats (world_id, project_id, title, messages_json, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?5)", params![wid, pid, title, text, now]).is_err() {
                        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the chat");
                    }
                    db.last_insert_rowid()
                }
            };
            let mut out = list_chats(&db, wid, pid);
            out["id"] = json!(id);
            reply(StatusCode::OK, &out)
        }
        // (WB-46) the old messages of a chat lose their bulk (and, deeply, their long text) so the chat can go on; order and the newest messages stay
        Route::PutPreview(pid) | Route::PutApply(pid) | Route::PutBulk(pid) | Route::PutEntities(pid) | Route::PutFields(pid, _) if !project_exists(&db, wid, pid) => detail(StatusCode::NOT_FOUND, "No such project in this world"),
        Route::PutPreview(pid) => match put::preview(&db, wid, pid, &Value::Object(input)) { Ok(v) => reply(StatusCode::OK, &v), Err((c, m)) => detail(c, &m) },
        Route::PutApply(pid) => { let (c, v) = put::apply(&db, wid, pid, actor.user_id, &Value::Object(input)); reply(c, &v) }
        Route::PutBulk(pid) => { let (c, v) = put::bulk(&db, wid, pid, actor.user_id, &Value::Object(input)); reply(c, &v) }
        Route::PutEntities(pid) => {
            let q = |k: &str| crate::pages::query_param(uri, k).unwrap_or_default();
            reply(StatusCode::OK, &put::entities(&db, wid, pid, &q("q"), q("chat_id").parse().unwrap_or(0), &q("hint")))
        }
        Route::PutFields(_, eid) => reply(StatusCode::OK, &put::fields_of(&db, wid, eid)),
        Route::ChatArchive(pid, cid) => compact::archive_route(&db, wid, pid, cid, &crate::pages::query_param(uri, "id").unwrap_or_default()),
        Route::ChatSummarise(pid, cid) => compact::summarise_route(&db, wid, pid, cid, &input),
        Route::ChatUndoCompact(pid, cid) => compact::undo_route(&db, wid, pid, cid),
        Route::ChatEditSummary(pid, cid) => compact::edit_route(&db, wid, pid, cid, &input),
        Route::ChatStar(pid, cid) => compact::star_route(&db, wid, pid, cid, &input),
        Route::CompactChat(pid, cid) => {
            let Some(raw) = db.query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1 AND project_id=?2 AND world_id=?3", params![cid, pid, wid], |r| r.get::<_, String>(0)).ok() else {
                return detail(StatusCode::NOT_FOUND, "No such chat");
            };
            let mut msgs = serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let before = raw.len();
            let mut saved = turn::compact_chat(&mut msgs, 6, false);
            if before.saturating_sub(saved) > turn::CHAT_MAX / 100 * 65 { saved += turn::compact_chat(&mut msgs, 6, true); }
            let text = nd_render::py_dumps_compact(&Value::Array(msgs));
            let _ = db.execute("UPDATE ai_project_chats SET messages_json=?1 WHERE id=?2", params![text, cid]);
            reply(StatusCode::OK, &json!({"ok": true, "saved_bytes": saved, "bytes": text.len()}))
        }
        Route::DeleteChat(pid, cid) => {
            let n = db.execute("DELETE FROM ai_project_chats WHERE id=?1 AND project_id=?2 AND world_id=?3", params![cid, pid, wid]).unwrap_or(0);
            if n == 0 {
                return detail(StatusCode::NOT_FOUND, "No such chat");
            }
            reply(StatusCode::OK, &list_chats(&db, wid, pid))
        }
        Route::ListMedia(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            reply(StatusCode::OK, &list_media(&db, wid, pid))
        }
        Route::AddMedia(pid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let kind = input.get("kind").and_then(Value::as_str).unwrap_or("");
            if !["image", "audio", "video", "storyboard"].contains(&kind) {
                return detail(
                    StatusCode::BAD_REQUEST,
                    "kind must be image, audio, video or storyboard",
                );
            }
            let title = clean(
                input
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Untitled media"),
                256,
            );
            let prompt = clean(
                input.get("prompt").and_then(Value::as_str).unwrap_or(""),
                8000,
            );
            let negative = clean(
                input
                    .get("negative_prompt")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                4000,
            );
            let source_ref = clean(
                input
                    .get("source_ref")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                128,
            );
            let file_url = clean(
                input.get("file_url").and_then(Value::as_str).unwrap_or(""),
                500,
            );
            let visible = input
                .get("visible_to_players")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let status = if kind == "video" && file_url.is_empty() {
                "needs_verified_backend"
            } else if kind == "image" {
                "queued"
            } else {
                "draft"
            };
            let now = now_secs();
            let ok = db.execute(
                "INSERT INTO ai_project_media (world_id,project_id,kind,title,prompt,negative_prompt,source_ref,file_url,visible_to_players,status,created_at,updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![wid,pid,kind,title,prompt,negative,source_ref,file_url,visible as i64,status,now,now],
            ).is_ok();
            if !ok {
                return detail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not save media draft",
                );
            }
            if kind == "image" && prompt.len() > 0 {
                let model = std::env::var("UNSLOTH_IMAGE_MODEL").unwrap_or_default();
                let params = json!({
                    "prompt": prompt,
                    "negative": negative,
                    "model": model,
                    "width": 512,
                    "height": 768,
                    "steps": 30,
                    "cfg": 7.0,
                    "seed": -1,
                    "sampler": "euler",
                    "scheduler": "normal",
                    "batch_size": 1
                });
                let params_text = nd_render::py_dumps_compact(&params);
                if let Some(image_id) = crate::orm::insert(
                    &db,
                    "image_jobs",
                    &[
                        ("world_id", rusqlite::types::Value::Integer(wid)),
                        ("prompt", rusqlite::types::Value::Text(prompt.clone())),
                        ("params_json", rusqlite::types::Value::Text(params_text)),
                        (
                            "created_by_user_id",
                            rusqlite::types::Value::Integer(actor.user_id),
                        ),
                        ("status", rusqlite::types::Value::Text("pending".into())),
                    ],
                ) {
                    let _ = db.execute(
                        "UPDATE ai_project_media SET source_ref=?1, updated_at=?2
                         WHERE project_id=?3 AND world_id=?4 AND kind='image' AND prompt=?5",
                        params![
                            format!(
                                "image-job:{}{}",
                                image_id,
                                if source_ref.is_empty() {
                                    String::new()
                                } else {
                                    format!(":{}", source_ref)
                                }
                            ),
                            now_secs(),
                            pid,
                            wid,
                            prompt
                        ],
                    );
                    crate::ai::start_image_job(image_id);
                }
            }
            if kind == "video"
                && prompt.len() > 0
                && file_url.is_empty()
                && std::env::var("UNSLOTH_VIDEO_CONTRACT")
                    .map(|v| v.eq_ignore_ascii_case("verified"))
                    .unwrap_or(false)
            {
                let seconds = input
                    .get("seconds")
                    .and_then(Value::as_i64)
                    .unwrap_or(5)
                    .clamp(1, 60);
                let size = input
                    .get("size")
                    .and_then(Value::as_str)
                    .unwrap_or("1280x720")
                    .chars()
                    .take(32)
                    .collect::<String>();
                let model = input
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(128)
                    .collect::<String>();
                let params = json!({"prompt":prompt,"name":title,"model":model,"seconds":seconds,"size":size});
                if let Some(video_id) = crate::orm::insert(
                    &db,
                    "video_jobs",
                    &[
                        ("world_id", rusqlite::types::Value::Integer(wid)),
                        (
                            "created_by_user_id",
                            rusqlite::types::Value::Integer(actor.user_id),
                        ),
                        ("prompt", rusqlite::types::Value::Text(prompt.clone())),
                        (
                            "params_json",
                            rusqlite::types::Value::Text(nd_render::py_dumps_compact(&params)),
                        ),
                        ("status", rusqlite::types::Value::Text("pending".into())),
                    ],
                ) {
                    let _ = db.execute(
                        "UPDATE ai_project_media SET source_ref=?1, status='queued', updated_at=?2
                         WHERE project_id=?3 AND world_id=?4 AND kind='video' AND prompt=?5",
                        params![
                            format!(
                                "video-job:{}{}",
                                video_id,
                                if source_ref.is_empty() {
                                    String::new()
                                } else {
                                    format!(":{}", source_ref)
                                }
                            ),
                            now_secs(),
                            pid,
                            wid,
                            prompt
                        ],
                    );
                    crate::ai::start_video_job(video_id);
                }
            }
            reply(StatusCode::OK, &list_media(&db, wid, pid))
        }
        Route::DeleteMedia(pid, mid) => {
            let _ = db.execute(
                "DELETE FROM ai_project_media WHERE id=?1 AND project_id=?2 AND world_id=?3",
                params![mid, pid, wid],
            );
            reply(StatusCode::OK, &list_media(&db, wid, pid))
        }
        Route::RegenerateMedia(pid, mid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project");
            }
            let row=db.query_row("SELECT kind,prompt,COALESCE(negative_prompt,''),source_ref FROM ai_project_media WHERE id=?1 AND project_id=?2 AND world_id=?3",params![mid,pid,wid],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional().ok().flatten();
            let Some((kind, prompt, negative, source_ref)) = row else {
                return detail(StatusCode::NOT_FOUND, "No such media artifact");
            };
            if kind == "video"
                && !std::env::var("UNSLOTH_VIDEO_CONTRACT")
                    .map(|v| v.eq_ignore_ascii_case("verified"))
                    .unwrap_or(false)
            {
                let _=db.execute("UPDATE ai_project_media SET status='needs_verified_backend',updated_at=?1 WHERE id=?2",params![now_secs(),mid]);
                return reply(
                    StatusCode::CONFLICT,
                    &json!({"ok":false,"detail":"Video generation is gated until a Studio video backend contract is verified"}),
                );
            }
            let now = now_secs();
            let _ = db.execute(
                "UPDATE ai_project_media SET status='queued',file_url='',updated_at=?1 WHERE id=?2",
                params![now, mid],
            );
            if kind == "image" {
                let image_params = json!({"prompt":prompt,"negative":negative,"model":std::env::var("UNSLOTH_IMAGE_MODEL").unwrap_or_default(),"width":512,"height":768,"steps":30,"cfg":7.0,"seed":-1,"sampler":"euler","scheduler":"normal","batch_size":1});
                if let Some(image_id) = crate::orm::insert(
                    &db,
                    "image_jobs",
                    &[
                        ("world_id", rusqlite::types::Value::Integer(wid)),
                        ("prompt", rusqlite::types::Value::Text(prompt)),
                        (
                            "params_json",
                            rusqlite::types::Value::Text(nd_render::py_dumps_compact(
                                &image_params,
                            )),
                        ),
                        (
                            "created_by_user_id",
                            rusqlite::types::Value::Integer(actor.user_id),
                        ),
                        ("status", rusqlite::types::Value::Text("pending".into())),
                    ],
                ) {
                    let new_ref = format!(
                        "image-job:{}{}",
                        image_id,
                        if source_ref.is_empty() {
                            String::new()
                        } else {
                            format!(":{}", source_ref)
                        }
                    );
                    let _ = db.execute(
                        "UPDATE ai_project_media SET source_ref=?1,updated_at=?2 WHERE id=?3",
                        params![new_ref, now, mid],
                    );
                    crate::ai::start_image_job(image_id);
                }
            }
            reply(StatusCode::OK, &list_media(&db, wid, pid))
        }
        Route::AttachMedia(pid, mid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project");
            }
            let kind = clean(input.get("kind").and_then(Value::as_str).unwrap_or(""), 32);
            let reference = clean(input.get("ref").and_then(Value::as_str).unwrap_or(""), 128);
            if !["entity", "quest", "session", "fact", "gallery", "handout"]
                .contains(&kind.as_str())
                || reference.is_empty()
            {
                return detail(
                    StatusCode::BAD_REQUEST,
                    "A valid attachment kind/ref is required",
                );
            }
            let old=db.query_row("SELECT COALESCE(source_ref,'') FROM ai_project_media WHERE id=?1 AND project_id=?2 AND world_id=?3",params![mid,pid,wid],|r|r.get::<_,String>(0)).unwrap_or_default();
            let attachment = format!("attach:{}:{}", kind, reference);
            let combined = if old.is_empty() {
                attachment
            } else {
                format!("{}|{}", old, attachment)
            };
            let n=db.execute("UPDATE ai_project_media SET source_ref=?1,updated_at=?2 WHERE id=?3 AND project_id=?4 AND world_id=?5",params![combined,now_secs(),mid,pid,wid]).unwrap_or(0);
            if n == 0 {
                return detail(StatusCode::NOT_FOUND, "No such media artifact");
            }
            reply(StatusCode::OK, &list_media(&db, wid, pid))
        }
        Route::Delete(pid, sid) => {
            if !project_exists(&db, wid, pid) {
                return detail(StatusCode::NOT_FOUND, "No such project in this world");
            }
            let builtin: bool = db.query_row("SELECT kind='world' FROM ai_project_sources WHERE id=?1 AND project_id=?2 AND world_id=?3", params![sid, pid, wid], |r| r.get(0)).unwrap_or(false);
            if builtin {
                return detail(StatusCode::BAD_REQUEST, "The built-in world sources can be switched off (Exclude), not removed");
            }
            let _ = db.execute(
                "DELETE FROM ai_project_sources WHERE id=?1 AND project_id=?2 AND world_id=?3",
                params![sid, pid, wid],
            );
            reply(StatusCode::OK, &list_sources(&db, wid, pid))
        }
    }
}

#[cfg(test)]
mod term_tests {
    use super::query_terms;

    #[test]
    fn terms_for_every_script() {
        assert_eq!(query_terms("Who is the tax collector?"), ["tax", "collector"]);
        assert_eq!(query_terms("Кто такой Орло?"), ["кто", "такой", "орло"]);
        assert_eq!(query_terms("光る石を運ぶ"), ["光る", "る石", "石を", "を運", "運ぶ"]);
        assert_eq!(query_terms("港口走私者"), ["港口", "口走", "走私", "私者"]);
        assert_eq!(query_terms("Orlo 港口"), ["orlo", "港口"]);
        assert_eq!(query_terms("石"), ["石"]);
    }
}

/// The model thinks by itself: it has Effort levels of its own (what Studio reported, or an override) or its profile says so. Then the extra
/// written-notes passes are skipped (LM-05).
pub(crate) fn native_thinking(b: &crate::ai::Backend, model: &str) -> bool {
    !studio_levels(model).is_empty() || crate::model_profile::active(&b.per_model, model).is_some_and(|p| p.native_reasoning())
        || b.per_model.get(model).and_then(|m| m.get("thinking_levels")).and_then(Value::as_array).is_some_and(|l| !l.is_empty())
}

/// What the effort controls need to know about the model the app talks to: its levels (Off first), where they came from, whether the model reasons natively,
/// and what the Off entry really sends (Inkling has no off switch: Off is its lowest level, `none` only with the experimental switch).
pub(crate) fn levels_report(db: &Connection) -> Value {
    report_of(crate::ai::backend(db))
}

fn report_of(backend: Option<crate::ai::Backend>) -> Value {
    let Some(b) = backend else {
        return json!({"ok": true, "levels": DEFAULT_LEVELS, "model": "", "native": false, "source": "default", "off_sends": Value::Null});
    };
    let (levels, source) = model_levels_from(&b, &b.model);
    let native = native_thinking(&b, &b.model);
    let off_sends = if crate::model_profile::active(&b.per_model, &b.model).is_some_and(|p| p.effort_only) {
        if crate::model_profile::short_none(&b.per_model, &b.model) { Some("none".to_string()) } else { levels.iter().find(|l| l.as_str() != "off").cloned() }
    } else { None };
    // Inkling's template maps xhigh and max to the same strength (0.99; docs/MODEL_PROFILES.md): said plainly next to both
    let same: Vec<&str> = if crate::model_profile::active(&b.per_model, &b.model).is_some_and(|p| p.effort_only) && ["xhigh", "max"].iter().all(|l| levels.iter().any(|x| x == l)) { vec!["xhigh", "max"] } else { vec![] };
    // an on/off template with no levels anywhere: the on-levels only choose how much is read
    let switch_only = source == "default" && crate::model_profile::active(&b.per_model, &b.model).is_some_and(|p| p.thinking_switch && p.effort_levels.is_empty());
    json!({"ok": true, "levels": levels, "model": b.model, "native": native, "source": source, "off_sends": off_sends, "same_strength": same, "switch_only": switch_only})
}

/// `GET /api/ai/unsloth/effort-levels`: the same report for the chat page's Effort list (asks Studio first)
pub(crate) async fn levels_route(cfg: std::sync::Arc<Config>, b: &crate::ai::Backend) -> Value {
    let m = b.model.clone();
    refresh_levels(b, &m).await;
    tokio::task::spawn_blocking(move || crate::writes::open(&cfg).map(|d| levels_report(&d))).await.ok().flatten().unwrap_or(json!({"ok": false}))
}

#[cfg(test)]
mod effort_level_tests {
    use super::*;

    #[test]
    fn studios_status_is_read_with_all_fields_none_and_for_another_model() {
        let all = json!({"active_model": "unsloth/Qwen4-35B-A3B-GGUF", "gguf_variant": "UD-IQ2_XXS", "is_vision": true, "context_length": 65536, "reasoning_effort_levels": ["off", "low", "high", "xhigh"], "n_moe_layers": 40, "speculative_type": "auto", "supports_reasoning": true, "reasoning_always_on": false});
        let f = facts_from_status(&all, "unsloth/Qwen4-35B-A3B-GGUF").unwrap();
        assert_eq!((f.variant.as_deref(), f.is_vision, f.context, f.n_moe_layers, f.speculative_type.as_deref(), f.thinking_switchable), (Some("UD-IQ2_XXS"), Some(true), Some(65536), Some(40), Some("auto"), Some(true)));
        assert_eq!(f.effort_levels, ["low", "high", "xhigh"]);
        // an older Studio: unknown, not "no"
        let f = facts_from_status(&json!({"active_model": "m-9b"}), "m-9b").unwrap();
        assert_eq!(f, ModelFacts::default());
        // another model is active: what was known about this one is forgotten
        assert_eq!(facts_from_status(&all, "unsloth/Qwen3.5-9B-GGUF"), Some(ModelFacts::default()));
        // nothing loaded: keep the earlier answer
        assert_eq!(facts_from_status(&json!({"active_model": null}), "m"), None);
    }

    #[test]
    fn facts_stored_under_the_configured_name_are_found_by_the_resolved_id() {
        let kept = ModelFacts { variant: Some("UD-IQ2_XXS".into()), ..Default::default() };
        STUDIO_FACTS.lock().unwrap().push(("zephyr-quill-7b".into(), kept.clone(), std::time::Instant::now()));
        assert_eq!(model_facts("unsloth/Zephyr-Quill-7B-GGUF"), Some(kept.clone()));
        assert_eq!(model_facts("zephyr-quill-7b"), Some(kept));
        assert_eq!(model_facts("unsloth/Other-Model-GGUF"), None);
        assert_eq!(model_facts(""), None);
        assert_eq!(crate::model_profile::loaded_quant("unsloth/Zephyr-Quill-7B-GGUF").as_deref(), crate::model_profile::loaded_quant("zephyr-quill-7b").as_deref());
        STUDIO_FACTS.lock().unwrap().retain(|e| e.0 != "zephyr-quill-7b");
    }

    fn lv(a: &[&str]) -> Vec<String> { a.iter().map(|s| s.to_string()).collect() }

    #[test]
    fn none_is_the_off_entry_never_an_on_level() {
        assert_eq!(normalize_levels(["none", "minimal", "low", "medium", "high", "xhigh", "max"]), lv(&["minimal", "low", "medium", "high", "xhigh", "max"]));
        assert_eq!(normalize_levels(["off", "NONE", "Low", "low", " ", "high"]), lv(&["low", "high"]));
        assert_eq!(normalize_levels(["a", "b", "c", "d", "e", "f", "g", "h", "i"]).len(), 7);
        assert!(normalize_levels(Vec::<&str>::new()).is_empty());
    }

    #[test]
    fn tiers_cut_the_levels_into_thirds() {
        let tiers = |n: usize| (0..n).map(|p| tier_of(p, n)).collect::<Vec<_>>();
        assert_eq!(tiers(6), ["low", "low", "medium", "medium", "high", "high"]);
        assert_eq!(tiers(1), ["medium"]);
        assert_eq!(tiers(2), ["low", "high"]);
        assert_eq!(tiers(3), ["low", "medium", "high"]);
        assert_eq!(tiers(4), ["low", "medium", "medium", "high"]);
    }

    #[test]
    fn think_level_maps_none_to_off_and_uses_the_tiers() {
        let levels = lv(&["off", "minimal", "low", "medium", "high", "xhigh", "max"]);
        for off in ["none", "off", "", "NONE"] { assert_eq!(Think::level(off, &levels), Some(Think::default()), "{off}"); }
        let got: Vec<(String, String)> = ["minimal", "low", "medium", "high", "xhigh", "max"].iter().map(|l| { let t = Think::level(l, &levels).unwrap(); (t.effort.clone(), t.name().to_string()) }).collect();
        let want: Vec<(String, String)> = [("minimal", "low"), ("low", "low"), ("medium", "medium"), ("high", "medium"), ("xhigh", "high"), ("max", "high")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        assert_eq!(got, want);
        assert!(Think::level("extreme", &levels).is_none());
        // a list that wrongly carries `none` among its levels does not shift the tiers
        let dirty = lv(&["off", "none", "minimal", "low", "medium", "high", "xhigh", "max"]);
        assert_eq!(Think::level("medium", &dirty).map(|t| t.name().to_string()), Some("medium".into()));
    }
}
