//! Automatic backups (docs/AUTO_BACKUP.md): restic repositories on a folder, a PC / NAS or a cloud service (through rclone), for the whole instance and for
//! each world on its own. GM only, every route. Off until a destination and a schedule are saved.
//!
//! * `GET  /export/auto-backup`                               the page
//! * `GET  /api/backups/auto`                                 settings (no secrets), the latest runs, the job that is running
//! * `POST /api/backups/auto/settings`                        schedule, retention, check interval, per-world copies
//! * `POST /api/backups/auto/passphrase`                      make a passphrase (shown until confirmed)
//! * `POST /api/backups/auto/passphrase/confirm`              the GM saved it: never shown again
//! * `POST /api/backups/auto/destinations`                    add or change a destination
//! * `POST /api/backups/auto/destinations/{id}/delete`        forget a destination (its backups stay where they are)
//! * `POST /api/backups/auto/destinations/{id}/test`          can it be reached, is there a repository, does the passphrase open it
//! * `POST /api/backups/auto/identity`                        a new name for this server's snapshots (after its data folder was cloned)
//! * `POST /api/backups/auto/run`                             back up now
//! * `POST /api/backups/auto/dismiss`                         `{token}`: hide the failure banner until something fails again
//! * `GET  /api/backups/auto/destinations/{id}/snapshots`     what is there
//! * `POST /api/backups/auto/destinations/{id}/restore`       `{snapshot, action: full | add_files | world_download | world_import, confirm}`
//! * `GET  /api/backups/auto/download/{name}`                 a world import file made by `world_download`
//! * `GET  /api/backups/auto/estimate`                        how much each content choice holds now
//! * `GET  /api/backups/auto/discover`                        networks worth searching for PCs and NASes (`discover`)
//! * `POST /api/backups/auto/discover`                        `{kind: smb | sftp | webdav, subnet}`: what is there
//! * `POST /api/backups/auto/shares`                          `{host, user, pass, domain, port}`: the SMB shares of a PC or NAS

pub mod content;
pub mod discover;
pub mod engine;
pub mod job;
pub mod restore;
pub mod settings;
pub mod stage;
pub mod world_import;

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, Response, StatusCode, Uri};
use serde_json::{json, Map, Value};

use crate::config::Config;
use engine::Repo;
use settings::Settings;

const API: &str = "/api/backups/auto";

#[derive(Debug, PartialEq)]
enum Route {
    Status,
    Settings,
    Passphrase,
    Confirm,
    Save,
    Delete(String),
    Test(String),
    Run,
    Dismiss,
    Identity,
    Snapshots(String),
    Restore(String),
    Download(String),
    Estimate,
    Networks,
    Discover,
    Shares,
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let rest = path.strip_prefix(API)?;
    let parts: Vec<&str> = if rest.is_empty() { vec![] } else { rest.strip_prefix('/')?.split('/').collect() };
    let id = |s: &str| (!s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_string());
    Some(match (method.as_str(), parts.as_slice()) {
        ("GET", []) => Route::Status,
        ("POST", ["settings"]) => Route::Settings,
        ("POST", ["passphrase"]) => Route::Passphrase,
        ("POST", ["passphrase", "confirm"]) => Route::Confirm,
        ("POST", ["destinations"]) => Route::Save,
        ("POST", ["destinations", d, "delete"]) => Route::Delete(id(d)?),
        ("POST", ["destinations", d, "test"]) => Route::Test(id(d)?),
        ("POST", ["run"]) => Route::Run,
        ("POST", ["dismiss"]) => Route::Dismiss,
        ("GET", ["estimate"]) => Route::Estimate,
        ("GET", ["discover"]) => Route::Networks,
        ("POST", ["discover"]) => Route::Discover,
        ("POST", ["shares"]) => Route::Shares,
        ("POST", ["identity"]) => Route::Identity,
        ("GET", ["destinations", d, "snapshots"]) => Route::Snapshots(id(d)?),
        ("POST", ["destinations", d, "restore"]) => Route::Restore(id(d)?),
        ("GET", ["download", name]) => {
            let ok = name.ends_with("-export.json") && !name.starts_with('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
            Route::Download(ok.then(|| name.to_string())?)
        }
        _ => return None,
    })
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn reply(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder().status(status).header("content-type", "application/json").header("cache-control", "private, no-store").body(Body::from(value.to_string())).expect("response")
}

fn refuse(status: StatusCode, message: impl Into<String>) -> Response<Body> {
    reply(status, &json!({"ok": false, "detail": message.into()}))
}

fn bad(message: impl Into<String>) -> Response<Body> {
    refuse(StatusCode::BAD_REQUEST, message)
}

/// The GM, and the name a restore must be confirmed with. Err is the answer to send.
pub(crate) fn gm(cfg: &Config, method: &Method, uri: &Uri, headers: &HeaderMap) -> Result<String, Response<Body>> {
    let db = crate::writes::open(cfg).ok_or_else(|| refuse(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable"))?;
    let actor = crate::writes::actor_for(&db, cfg, method.as_str(), uri, headers, crate::util::now_secs(), None).ok_or_else(|| refuse(StatusCode::UNAUTHORIZED, "Authentication required"))?;
    if !crate::direct_interactions::actor_is_gm(&db, actor.user_id) {
        return Err(refuse(StatusCode::FORBIDDEN, "GM access required"));
    }
    let world: Option<String> = db.query_row("SELECT name FROM worlds WHERE id = ?1", [actor.world_id], |r| r.get(0)).ok();
    Ok(world.unwrap_or_else(|| "RESTORE".into()))
}

/// Everything the page shows. Nothing secret is in it: the generated passphrase only until the GM confirms it.
fn status(cfg: &Config, confirm_name: &str, server: &BTreeSet<String>) -> Result<Value, String> {
    let s = settings::load(cfg)?;
    let state = settings::load_state(cfg);
    let destinations: Vec<Value> = s
        .destinations
        .iter()
        .map(|d| {
            let conf = std::fs::read_to_string(settings::conf_path(cfg, &d.id)).map(|t| settings::conf_values(&t)).unwrap_or_default();
            let secrets: Vec<&str> = settings::kind(&d.kind)
                .map(|k| k.fields.iter().filter(|(key, _, sort, _)| *sort != settings::Field::Plain && (conf.contains_key(*key) || *key == "section")).map(|(key, ..)| *key).collect())
                .unwrap_or_default();
            // a copy on the machine nd-world runs on is lost with it (a hint: see discover::server_hosts)
            let at = d.options.get("host").or_else(|| d.options.get("url")).map(|a| discover::host_of(a));
            json!({"same_machine": at.is_some_and(|a| server.contains(&a)), "id": d.id, "name": d.name, "kind": d.kind, "path": d.path, "encrypted": d.encrypted, "own_passphrase": d.own_passphrase.is_some(),
                "enabled": d.enabled, "content": content::Content::parse(&d.content).unwrap_or_default().key(), "worlds": d.worlds, "tight": d.tight, "schedule": d.schedule.as_ref().map(|s| json!({"mode": s.mode, "hour": s.hour, "weekday": s.weekday})), "keep": d.keep, "fields": d.options, "secrets_saved": secrets, "last": state.destinations.get(&d.id)})
        })
        .collect();
    let kinds: Vec<Value> = settings::KINDS
        .iter()
        .map(|k| json!({"id": k.id, "fields": k.fields.iter().map(|(key, label, sort, required)| json!({"key": key, "label": label,
            "secret": *sort != settings::Field::Plain, "required": required})).collect::<Vec<_>>()}))
        .collect();
    Ok(json!({
        "ok": true,
        "tools": {"restic": engine::tool("restic").is_some(), "rclone": engine::tool("rclone").is_some()},
        "passphrase": {"exists": s.passphrase.is_some(), "confirmed": s.confirmed, "value": if s.confirmed { None } else { s.passphrase.clone() }},
        "schedule": {"mode": s.schedule.mode, "hour": s.schedule.hour, "weekday": s.schedule.weekday},
        "keep": s.keep, "check_days": s.check_days, "worlds": s.worlds, "skip_previews": s.skip_previews,
        "destinations": destinations, "kinds": kinds,
        "job": job::current(cfg), "last_job": job::last_job(cfg),
        "restore_waiting": settings::data_dir(cfg).join("restore_staging").join("world.db").exists(),
        "confirm_name": confirm_name,
    }))
}

fn number(v: &Value, label: &str, max: u64) -> Result<u32, String> {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).filter(|n| *n <= max).map(|n| n as u32).ok_or(format!("{label}: a number from 0 to {max}"))
}

/// A schedule as the page sends it. One that did not change keeps its starting moment.
fn schedule_of(sc: &Value, previous: Option<&settings::Schedule>) -> Result<settings::Schedule, String> {
    let mode = sc["mode"].as_str().unwrap_or("off");
    if !matches!(mode, "off" | "daily" | "weekly") {
        return Err("The schedule is off, daily or weekly".into());
    }
    let (hour, weekday) = (number(&sc["hour"], "Hour", 23)?, number(&sc["weekday"], "Day", 6).unwrap_or(0));
    Ok(match previous {
        Some(p) if (p.mode.as_str(), p.hour, p.weekday) == (mode, hour, weekday) => p.clone(),
        _ => settings::Schedule { mode: mode.into(), hour, weekday, since: crate::util::now_secs() as i64 },
    })
}

fn keep_of(k: &Value) -> Result<settings::Keep, String> {
    Ok(settings::Keep { daily: number(&k["daily"], "Daily", 3650)?, weekly: number(&k["weekly"], "Weekly", 520)?, monthly: number(&k["monthly"], "Monthly", 600)? })
}

fn save_schedule(cfg: &Config, input: &Value) -> Result<(), String> {
    settings::update(cfg, |s: &mut Settings| {
        if let Some(sc) = input.get("schedule") {
            s.schedule = schedule_of(sc, Some(&s.schedule))?;
        }
        if let Some(k) = input.get("keep") {
            s.keep = keep_of(k)?;
        }
        if let Some(v) = input.get("check_days") {
            s.check_days = number(v, "Check interval", 365)?;
        }
        if let Some(v) = input.get("worlds").and_then(Value::as_bool) {
            s.worlds = v;
        }
        if let Some(v) = input.get("skip_previews").and_then(Value::as_bool) {
            s.skip_previews = v;
        }
        Ok(())
    })
}

/// A OneDrive token alone does not say which drive to use: Microsoft is asked, with the token just pasted.
async fn onedrive_drive(input: &mut Map<String, Value>) -> Result<(), String> {
    let field = |k: &str| input.get("fields").and_then(|f| f.get(k)).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (token, drive_id) = (field("token"), field("drive_id"));
    if input.get("kind").and_then(Value::as_str) != Some("onedrive") || token.is_empty() || !drive_id.is_empty() {
        return Ok(());
    }
    const MANUAL: &str = "Microsoft did not tell which drive to use. Run \"rclone authorize\" again and save right away, or fill in Drive ID and Drive type (see the steps below)";
    let token: Value = token.find('{').zip(token.rfind('}')).and_then(|(a, b)| serde_json::from_str(token.get(a..=b)?).ok()).ok_or(MANUAL)?;
    let access = token["access_token"].as_str().ok_or(MANUAL)?;
    let graph = std::env::var("ND_GRAPH_URL").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "https://graph.microsoft.com/v1.0".into());
    let request = hyper::Request::builder()
        .uri(format!("{graph}/me/drive"))
        .header("authorization", format!("Bearer {access}"))
        .header("accept", "application/json")
        .body(http_body_util::Full::new(bytes::Bytes::new()))
        .map_err(|_| MANUAL)?;
    let answer = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        use http_body_util::BodyExt;
        let response = crate::net::client().request(request).await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = http_body_util::Limited::new(response.into_body(), 1 << 20).collect().await.ok()?.to_bytes();
        serde_json::from_slice::<Value>(&body).ok()
    })
    .await
    .ok()
    .flatten()
    .ok_or(MANUAL)?;
    let id = answer["id"].as_str().filter(|s| !s.is_empty()).ok_or(MANUAL)?.to_string();
    let drive_type = answer["driveType"].as_str().unwrap_or("personal").to_string();
    if let Some(fields) = input.get_mut("fields").and_then(Value::as_object_mut) {
        fields.insert("drive_id".into(), json!(id));
        fields.insert("drive_type".into(), json!(drive_type));
    }
    Ok(())
}

/// The shares of a PC or NAS, with the sign-in the GM typed. It goes to that one private address, in a 0600 file that is removed at once.
async fn shares(cfg: &Arc<Config>, input: &Value) -> Result<Value, String> {
    let text = |k: &str| input[k].as_str().unwrap_or("").trim().to_string();
    let ip = discover::private_address(&text("host"), &discover::net()).await?;
    let (user, pass, domain, port) = (text("user"), text("pass"), text("domain"), text("port"));
    if user.is_empty() || pass.is_empty() {
        return Err("Fill in the user and password first".into());
    }
    if [&user, &pass, &domain].iter().any(|v| v.contains(['\n', '\r', '\0'])) || (!port.is_empty() && port.parse::<u16>().is_err()) {
        return Err("The user, password, domain or port cannot be used".into());
    }
    let cfg = cfg.clone();
    tokio::task::spawn_blocking(move || {
        let mut section = std::collections::BTreeMap::from([("type".to_string(), "smb".to_string()), ("host".to_string(), ip.to_string()), ("user".to_string(), user)]);
        section.insert("pass".into(), engine::obscure(&cfg, &pass)?);
        for (k, v) in [("domain", domain), ("port", port)] {
            if !v.is_empty() {
                section.insert(k.into(), v);
            }
        }
        engine::smb_shares(&cfg, &section).map(|list| json!({"ok": true, "shares": list}))
    })
    .await
    .map_err(|_| "Internal error".to_string())?
}

fn save_destination(cfg: &Config, input: &Map<String, Value>) -> Result<Value, String> {
    // held so that no run (and no rclone renewing a token) is writing while the settings are rewritten
    let _slot = job::Slot::take(cfg, "settings").ok_or("A backup is running. Try again when it has finished")?;
    let s = settings::load(cfg)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let previous = if id.is_empty() { None } else { Some(s.destination(id).ok_or("That destination is not there")?.clone()) };
    let conf = previous.as_ref().and_then(|d| std::fs::read_to_string(settings::conf_path(cfg, &d.id)).ok()).map(|t| settings::conf_values(&t)).unwrap_or_default();
    let checked = settings::check_destination(cfg, input, previous.as_ref().map(|d| (d, &conf)), &|p| engine::obscure(cfg, p))?;
    let mut destination = checked.destination;
    // null: as the shared settings say; not sent: as it was
    if let Some(v) = input.get("schedule") {
        destination.schedule = if v.is_null() { None } else { Some(schedule_of(v, destination.schedule.as_ref())?) };
    }
    if let Some(v) = input.get("keep") {
        destination.keep = if v.is_null() { None } else { Some(keep_of(v)?) };
    }
    s.passphrase_for(&destination)?;
    if let Some(mut section) = checked.section {
        section.remove("known_hosts_file");
        settings::write_conf(cfg, &destination.id, &section, checked.host_key.as_deref())?;
    }
    let id = destination.id.clone();
    settings::update(cfg, |s| {
        if previous.is_none() && s.destinations.len() >= 20 {
            return Err("Twenty destinations is the most".into());
        }
        match s.destinations.iter_mut().find(|d| d.id == destination.id) {
            Some(d) => *d = destination.clone(),
            None => s.destinations.push(destination.clone()),
        }
        Ok(())
    })?;
    // another folder or passphrase starts afresh; a renamed destination keeps its history, a failed check included
    if !destination.initialized {
        settings::update_state(cfg, |st| {
            st.destinations.remove(&id);
        });
    }
    Ok(json!({"ok": true, "id": id}))
}

fn delete_destination(cfg: &Config, id: &str) -> Result<Value, String> {
    let _slot = job::Slot::take(cfg, "settings").ok_or("A backup is running. Try again when it has finished")?;
    settings::update(cfg, |s| {
        let before = s.destinations.len();
        s.destinations.retain(|d| d.id != id);
        (s.destinations.len() < before).then_some(()).ok_or_else(|| "That destination is not there".to_string())
    })?;
    settings::remove_conf(cfg, id);
    settings::update_state(cfg, |st| {
        st.destinations.remove(id);
    });
    Ok(json!({"ok": true}))
}

fn test_destination(cfg: &Config, id: &str) -> Result<Value, String> {
    let _slot = job::Slot::take(cfg, "test").ok_or("A backup is running. Try again when it has finished")?;
    let s = settings::load(cfg)?;
    let dest = s.destination(id).ok_or("That destination is not there")?;
    let repo = Repo::open(cfg, dest, s.passphrase_for(dest)?)?;
    let there = repo.probe()?;
    let message = if there {
        "The connection works and the backups there open with this passphrase"
    } else if dest.initialized {
        "The connection works, but the backups that were here are gone. Is the disk or share mounted?"
    } else {
        "The connection works. No backups there yet: the first run makes the repository"
    };
    let free = repo.free_space();
    let content = content::Content::parse(&dest.content).unwrap_or_default();
    let warning = free.and_then(|free| job::room_warning(cfg, &repo, content, s.skip_previews, free));
    let warning = warning.filter(|_| !there);
    Ok(json!({"ok": there || !dest.initialized, "repository": there, "message": message, "free_bytes": free, "warning": warning}))
}

fn start_restore(cfg: &Arc<Config>, id: String, input: &Value, confirm_name: &str) -> Response<Body> {
    let text = |k: &str| input[k].as_str().unwrap_or("").to_string();
    let (snapshot, action) = (text("snapshot"), text("action"));
    if snapshot.is_empty() || !snapshot.bytes().all(|b| b.is_ascii_hexdigit()) {
        return bad("Choose a snapshot");
    }
    if action == "full" && text("confirm").trim() != confirm_name {
        return bad(format!("Type \"{confirm_name}\" exactly to confirm."));
    }
    let started = match action.as_str() {
        "full" => job::start(cfg, "restore_full", move |cfg, slot| restore::stage_full(cfg, slot, &id, &snapshot)),
        "add_files" => job::start(cfg, "add_files", move |cfg, slot| restore::add_files(cfg, slot, &id, &snapshot)),
        "world_download" => job::start(cfg, "world_download", move |cfg, slot| restore::world_download(cfg, slot, &id, &snapshot)),
        "world_import" => job::start(cfg, "world_import", move |cfg, slot| restore::world_as_new(cfg, slot, &id, &snapshot)),
        _ => return bad("Unknown restore action"),
    };
    if started {
        reply(StatusCode::ACCEPTED, &json!({"ok": true}))
    } else {
        refuse(StatusCode::CONFLICT, "A backup or restore is already running")
    }
}

fn answer(cfg: &Arc<Config>, route: Route, input: Value, confirm_name: String, server: BTreeSet<String>) -> Response<Body> {
    let done = |r: Result<Value, String>| match r {
        Ok(v) => reply(StatusCode::OK, &v),
        Err(e) => bad(e),
    };
    let object = input.as_object().cloned().unwrap_or_default();
    match route {
        Route::Status => done(status(cfg, &confirm_name, &server)),
        // answered in `serve`: they wait for the network, not for the disk
        Route::Networks | Route::Discover | Route::Shares => refuse(StatusCode::NOT_FOUND, "Not found"),
        Route::Settings => done(save_schedule(cfg, &input).map(|_| json!({"ok": true}))),
        Route::Passphrase => done(settings::update(cfg, |s| {
            if s.confirmed {
                return Err("The passphrase is set and is not shown again. Changing it would leave the backups already made unreadable".into());
            }
            let p = settings::new_passphrase();
            s.passphrase = Some(p.clone());
            Ok(json!({"ok": true, "passphrase": p}))
        })),
        Route::Confirm => done(settings::update(cfg, |s| {
            if s.passphrase.is_none() || input["saved"] != json!(true) {
                return Err("Make the passphrase, save it somewhere safe, then confirm".into());
            }
            s.confirmed = true;
            Ok(json!({"ok": true}))
        })),
        Route::Save => done(save_destination(cfg, &object)),
        Route::Estimate => done(settings::load(cfg).map(|s| stage::estimate(cfg, s.skip_previews))),
        Route::Delete(id) => done(delete_destination(cfg, &id)),
        Route::Test(id) => done(test_destination(cfg, &id)),
        Route::Run => {
            let only = input["destination"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
            if job::start(cfg, "backup", move |cfg, slot| job::run(cfg, slot, only.as_ref().map(std::slice::from_ref))) {
                reply(StatusCode::ACCEPTED, &json!({"ok": true}))
            } else {
                refuse(StatusCode::CONFLICT, "A backup or restore is already running")
            }
        }
        Route::Dismiss => match input.get("token").and_then(Value::as_str).filter(|t| !t.is_empty() && t.len() <= 4000) {
            Some(token) => {
                settings::update_state(cfg, |s| s.dismissed = token.to_string());
                reply(StatusCode::OK, &json!({"ok": true}))
            }
            None => bad("Nothing to dismiss"),
        },
        Route::Identity => match job::Slot::take(cfg, "settings") {
            Some(_slot) => done(settings::new_instance(cfg).map(|id| json!({"ok": true, "server_id": id}))),
            None => refuse(StatusCode::CONFLICT, "A backup or restore is already running"),
        },
        Route::Snapshots(id) => done(restore::list(cfg, &id).and_then(|l| {
            let instance = settings::instance(cfg)?;
            Ok(json!({"ok": true, "snapshots": l.iter().map(|s| s.view(&instance)).collect::<Vec<_>>()}))
        })),
        Route::Restore(id) => start_restore(cfg, id, &input, &confirm_name),
        Route::Download(name) => match std::fs::read(restore::downloads_dir(cfg).join(&name)) {
            Ok(bytes) => Response::builder()
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))
                .header(header::CACHE_CONTROL, "private, no-store")
                .body(Body::from(bytes))
                .expect("response"),
            Err(_) => refuse(StatusCode::NOT_FOUND, "That file is no longer there. Prepare it again"),
        },
    }
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Response<Body> {
    let Some(route) = parse(req.method(), req.uri().path()) else { return refuse(StatusCode::NOT_FOUND, "Not found") };
    let (method, uri, headers) = (req.method().clone(), req.uri().clone(), req.headers().clone());
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    let checked = {
        let (cfg, method, headers) = (cfg.clone(), method.clone(), headers.clone());
        tokio::task::spawn_blocking(move || gm(&cfg, &method, &uri, &headers)).await
    };
    let confirm_name = match checked {
        Ok(Ok(name)) => name,
        Ok(Err(refusal)) => return refusal,
        Err(_) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "Internal error"),
    };
    let mut input = Value::Null;
    if method == Method::POST {
        // a form on another site can post text, but not JSON without this site's permission
        if !headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("application/json")) {
            return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Send JSON");
        }
        let Ok(bytes) = axum::body::to_bytes(req.into_body(), 64 << 10).await else { return refuse(StatusCode::PAYLOAD_TOO_LARGE, "Too large") };
        input = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => return bad("Send JSON"),
        };
    }
    if route == Route::Save {
        if let Some(object) = input.as_object_mut() {
            if let Err(e) = onedrive_drive(object).await {
                return bad(e);
            }
        }
    }
    let server = discover::server_hosts(&headers, cfg.trust_proxy);
    let done = |r: Result<Value, String>| match r {
        Ok(v) => reply(StatusCode::OK, &v),
        Err(e) => bad(e),
    };
    match route {
        Route::Networks => {
            let own = discover::own_addresses();
            return reply(StatusCode::OK, &json!({"ok": true, "subnets": discover::suggestions(&headers, peer, &own)}));
        }
        Route::Discover | Route::Shares => {
            let Ok(_one) = discover::BUSY.try_lock() else { return refuse(StatusCode::CONFLICT, "A search is already running") };
            if route == Route::Shares {
                return done(shares(&cfg, &input).await);
            }
            let text = |k: &str| input[k].as_str().unwrap_or("").to_string();
            let Some(kind) = discover::Kind::parse(&text("kind")) else { return bad("Searching works for Windows shares (SMB), SFTP and WebDAV") };
            return done(discover::find(kind, &text("subnet"), &server, &discover::net()).await);
        }
        _ => {}
    }
    // files, child processes and the database: not on the threads that serve pages and chat
    tokio::task::spawn_blocking(move || answer(&cfg, route, input, confirm_name, server)).await.unwrap_or_else(|_| refuse(StatusCode::INTERNAL_SERVER_ERROR, "Internal error"))
}
