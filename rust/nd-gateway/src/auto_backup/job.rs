//! Running a backup: one job at a time per server, on its own thread (never on the threads that answer pages or chat), and the schedule.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::content::Content;
use super::engine::Repo;
use super::settings::{self, Destination, RunState, Settings};
use super::stage;
use crate::config::Config;
use crate::util::now_secs;

/// Snapshots made before each server had its own name carry this host. They are listed and restored, never removed.
pub const UNNAMED_HOST: &str = "nd-world";

/// The host a server's snapshots carry, whatever the container is called today: retention and "what changed" are grouped by it, so that one server
/// never counts, or removes, another's.
pub fn host(instance: &str) -> String {
    format!("{UNNAMED_HOST}-{instance}")
}

type Jobs = Mutex<HashMap<PathBuf, Value>>;

fn running() -> &'static Jobs {
    static R: std::sync::OnceLock<Jobs> = std::sync::OnceLock::new();
    R.get_or_init(Default::default)
}

fn finished() -> &'static Jobs {
    static F: std::sync::OnceLock<Jobs> = std::sync::OnceLock::new();
    F.get_or_init(Default::default)
}

fn locked(jobs: &Jobs) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Value>> {
    jobs.lock().unwrap_or_else(|e| e.into_inner())
}

/// The one job slot of a data folder. Dropping it (also on a panic) frees the slot and keeps the job's result for the page.
pub struct Slot {
    key: PathBuf,
    result: Option<Value>,
    kind: String,
}

impl Slot {
    pub fn take(cfg: &Config, kind: &str) -> Option<Slot> {
        let key = settings::base(cfg);
        let mut map = locked(running());
        if map.contains_key(&key) {
            return None;
        }
        map.insert(key.clone(), json!({"kind": kind, "step": "Starting", "started": now_secs()}));
        Some(Slot { key, result: None, kind: kind.into() })
    }

    pub fn step(&self, step: &str, destination: &str) {
        if let Some(job) = locked(running()).get_mut(&self.key) {
            job["step"] = json!(step);
            job["destination"] = json!(destination);
        }
    }

    pub fn finish(&mut self, result: Result<Value, String>) {
        let mut v = match result {
            Ok(v) => json!({"ok": true, "result": v}),
            Err(e) => json!({"ok": false, "error": e}),
        };
        v["kind"] = json!(self.kind);
        v["at"] = json!(now_secs());
        self.result = Some(v);
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let result = self.result.take().unwrap_or_else(|| json!({"ok": false, "kind": self.kind, "error": "The job stopped unexpectedly", "at": now_secs()}));
        locked(finished()).insert(self.key.clone(), result);
        locked(running()).remove(&self.key);
    }
}

pub fn current(cfg: &Config) -> Option<Value> {
    locked(running()).get(&settings::base(cfg)).cloned()
}

pub fn last_job(cfg: &Config) -> Option<Value> {
    locked(finished()).get(&settings::base(cfg)).cloned()
}

/// What a destination's repository needs before it is written: it is there, or it is made (only the first time).
pub fn ensure_repository(cfg: &Config, repo: &Repo, dest: &Destination) -> Result<(), String> {
    if !repo.probe()? {
        if dest.initialized {
            return Err("The backup repository that was here is gone (is the disk or share mounted?). Nothing was made. If this is intended, remove the destination and add it again".into());
        }
        repo.ok(&["init"], false)?;
    }
    if !dest.initialized {
        let id = dest.id.clone();
        settings::update(cfg, |s| {
            if let Some(d) = s.destinations.iter_mut().find(|d| d.id == id) {
                d.initialized = true;
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[derive(Default)]
struct Totals {
    added: u64,
    processed: u64,
    warning: String,
    /// a snapshot was made without some files
    degraded: bool,
    /// another server writes under this one's name
    shared: bool,
    content: Content,
    /// files a partial backup leaves out
    omitted_files: u64,
    omitted_bytes: u64,
    /// "Smallest size"
    tight: bool,
    free: Option<u64>,
    /// the destination is new and looks too small
    room: String,
    worlds: u32,
}

fn backup_one(cfg: &Config, repo: &Repo, host: &str, tag: &str, excludes: &[String], paths: &[PathBuf], world: bool, totals: &mut Totals) -> Result<(), String> {
    let mut args: Vec<String> = ["backup", "--json", "--host", host, "--group-by", "host,tags", "--retry-lock", "2m", "--tag", tag, "--ignore-ctime"].map(String::from).to_vec();
    if world {
        // a staged copy (another disk) is new each time: size and time say whether it changed
        args.push("--ignore-inode".into());
    }
    args.extend(compression_args(totals.content, totals.tight).iter().map(|a| a.to_string()));
    for e in excludes {
        args.push("--exclude".into());
        args.push(e.clone());
    }
    args.extend(paths.iter().map(|p| p.to_string_lossy().to_string()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = repo.raw(&args, true, Some(Box::new(|_| {})))?;
    // 3: the snapshot was made, but some files could not be read
    if out.code != 0 && out.code != 3 {
        return Err(repo.failure(&out));
    }
    if out.code == 3 {
        totals.degraded = true;
        totals.warning = format!("Some files could not be read: {}", repo.redact(&out.stderr));
    }
    let summary = out.stdout.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|v| v["message_type"] == "summary").ok_or("restic gave no summary")?;
    totals.added += summary["data_added_packed"].as_u64().or_else(|| summary["data_added"].as_u64()).unwrap_or(0);
    totals.processed += summary["total_bytes_processed"].as_u64().unwrap_or(0);
    if let Some(id) = summary["snapshot_id"].as_str() {
        // at once: a snapshot this server does not remember making looks like another server's
        let id = id.to_string();
        settings::update_state(cfg, |st| {
            st.written.insert(id);
        });
    }
    Ok(())
}

/// Whether there are snapshots under this server's name that it did not make (its data folder was cloned, or its record of them was lost).
fn shares_name(cfg: &Config, repo: &Repo, host: &str) -> Result<bool, String> {
    let listing = repo.ok(&["snapshots", "--json", "--host", host, "--no-lock"], false)?;
    let rows: Vec<Value> = serde_json::from_str(listing.trim()).map_err(|_| "restic's list could not be read")?;
    let written = settings::load_state(cfg).written;
    Ok(rows.iter().any(|r| r["id"].as_str().is_some_and(|id| !written.contains(id))))
}

/// Text is all a "Database and text only" backup holds, and it packs better with more effort (media does not). "Smallest size" asks for the same anywhere.
fn compression_args(content: Content, tight: bool) -> &'static [&'static str] {
    if content == Content::Data || tight {
        &["--compression", "max"]
    } else {
        &[]
    }
}

/// What "Smallest size" adds to removing old snapshots: what is rewritten is packed hard, and no unused data is left in the repository.
fn prune_args(tight: bool) -> &'static [&'static str] {
    if tight {
        &["--compression", "max", "--max-unused", "0"]
    } else {
        &[]
    }
}

fn retention(repo: &Repo, host: &str, keep: &settings::Keep, tight: bool) -> Result<(), String> {
    if keep.daily + keep.weekly + keep.monthly == 0 {
        return Ok(());
    }
    let (d, w, m) = (keep.daily.to_string(), keep.weekly.to_string(), keep.monthly.to_string());
    let mut args = vec!["forget", "--prune", "--host", host, "--group-by", "host,tags", "--retry-lock", "2m"];
    for (flag, v, n) in [("--keep-daily", &d, keep.daily), ("--keep-weekly", &w, keep.weekly), ("--keep-monthly", &m, keep.monthly)] {
        if n > 0 {
            args.extend([flag, v.as_str()]);
        }
    }
    args.extend(prune_args(tight));
    repo.ok(&args, true).map(|_| ())
}

/// A warning when a destination that holds nothing yet has less free space than the choice holds now. Nothing is stopped: it may still fit.
pub fn room_warning(cfg: &Config, repo: &Repo, content: Content, skip_previews: bool, free: u64) -> Option<String> {
    let need = stage::estimate(cfg, skip_previews)[content.key()].as_u64()?;
    // 10: there is no repository there yet
    let empty = || repo.raw(&["snapshots", "--json", "--no-lock"], false, None).is_ok_and(|o| o.code == 10 || (o.code == 0 && o.stdout.trim() == "[]"));
    (free < need && empty()).then(|| format!("The destination has {} MB free and this choice holds {} MB now: it may not fit", free / (1024 * 1024), crate::disk::mb(need)))
}

struct Staged {
    host: String,
    full: stage::Full,
    worlds: Vec<stage::World>,
    /// worlds that could not be staged
    failed: Vec<String>,
}

fn destination_run(cfg: &Config, s: &Settings, dest: &Destination, staged: &Staged, slot: &Slot, totals: &mut Totals) -> Result<(), String> {
    let repo = Repo::open(cfg, dest, s.passphrase_for(dest)?)?;
    slot.step("Connecting", &dest.name);
    ensure_repository(cfg, &repo, dest)?;
    // only locks whose program is gone are removed
    let _ = repo.raw(&["unlock"], false, None);
    slot.step("Backing up everything", &dest.name);
    let host = &staged.host;
    let content = totals.content;
    totals.free = repo.free_space();
    if let Some(free) = totals.free {
        totals.room = room_warning(cfg, &repo, content, s.skip_previews, free).unwrap_or_default();
    }
    let chosen = staged.full.chosen(cfg, content, s.skip_previews)?;
    totals.omitted_files = chosen.omitted.len() as u64;
    totals.omitted_bytes = chosen.omitted.values().sum();
    backup_one(cfg, &repo, host, &content.tag("full"), &stage::excludes(cfg), &chosen.paths, false, totals)?;
    // one world's trouble does not stop the others
    let wanted = dest.worlds.unwrap_or(s.worlds);
    let mut failed = if wanted { staged.failed.clone() } else { vec![] };
    for w in staged.worlds.iter().filter(|_| wanted) {
        totals.worlds += 1;
        slot.step("Backing up each world", &dest.name);
        let tag = format!("world-{}-{}", w.id, w.slug.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(60).collect::<String>());
        let done = stage::world_for(cfg, w, content, s.skip_previews).and_then(|dir| backup_one(cfg, &repo, host, &content.tag(&tag), &[], std::slice::from_ref(&dir), true, totals));
        if let Err(e) = done {
            failed.push(format!("World \"{}\": {e}", w.name));
        }
    }
    totals.shared = shares_name(cfg, &repo, host)?;
    if totals.shared {
        totals.warning = "Another server writes backups under this server's name, so no old backups are removed here. Press \"Use a new identity\"".into();
    } else if !totals.degraded {
        // while a snapshot is missing files, the older ones are all there is of them
        slot.step("Removing old snapshots", &dest.name);
        retention(&repo, host, &s.keep_for(dest), totals.tight)?;
    }
    let last = settings::load_state(cfg).destinations.get(&dest.id).cloned().unwrap_or_default();
    let due = s.check_days > 0 && now_secs() as i64 - last.check_at >= i64::from(s.check_days) * 86400;
    // a failed check is repeated until one passes
    if due || !last.check_error.is_empty() {
        slot.step("Checking the repository", &dest.name);
        let result = repo.ok(&["check", "--retry-lock", "2m"], true);
        let id = dest.id.clone();
        let error = result.as_ref().err().cloned().unwrap_or_default();
        settings::update_state(cfg, |st| {
            let r = st.destinations.entry(id).or_default();
            if error.is_empty() {
                r.check_at = now_secs() as i64;
            }
            r.check_error = error;
        });
        result.map_err(|e| format!("The integrity check failed: {e}"))?;
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

fn record(cfg: &Config, id: &str, result: &Result<(), String>, totals: &Totals) {
    let now = now_secs() as i64;
    settings::update_state(cfg, |st| {
        let r: &mut RunState = st.destinations.entry(id.to_string()).or_default();
        r.at = now;
        r.ok = result.is_ok();
        r.error = result.as_ref().err().cloned().unwrap_or_default();
        r.warning = [totals.warning.as_str(), totals.room.as_str()].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        r.free_bytes = totals.free;
        r.degraded = totals.degraded;
        r.shared_identity = totals.shared;
        r.content = totals.content.key().into();
        r.omitted_files = totals.omitted_files;
        r.omitted_bytes = totals.omitted_bytes;
        r.added_bytes = totals.added;
        r.processed_bytes = totals.processed;
        r.worlds = totals.worlds;
        if result.is_ok() {
            r.failures = 0;
            if !totals.degraded {
                r.last_success = now;
            }
        } else {
            r.failures += 1;
        }
    });
}

/// Backs up to every enabled destination (or only `only`). One destination failing does not stop the others.
pub fn run(cfg: &Config, slot: &Slot, only: Option<&[String]>) -> Result<Value, String> {
    let s = settings::load(cfg)?;
    let chosen: Vec<Destination> = s.destinations.iter().filter(|d| match only {
        Some(ids) => ids.contains(&d.id),
        None => d.enabled,
    }).cloned().collect();
    if chosen.is_empty() {
        return Err("There is no destination to back up to".into());
    }
    slot.step("Preparing the copy of the database", "");
    let staged = stage::full(cfg).and_then(|full| {
        // the whole server is backed up whatever happens to the world copies
        let (worlds, failed) = if !chosen.iter().any(|d| d.worlds.unwrap_or(s.worlds)) {
            (vec![], vec![])
        } else {
            stage::worlds(cfg, &full.snapshot).unwrap_or_else(|e| (vec![], vec![e]))
        };
        Ok(Staged { host: host(&settings::instance(cfg)?), full, worlds, failed })
    });
    let skipped = stage::skipped(cfg);
    let mut report = vec![];
    let mut failed = vec![];
    for dest in &chosen {
        let mut totals = Totals { content: Content::parse(&dest.content).unwrap_or_default(), tight: dest.tight, ..Totals::default() };
        let result = match &staged {
            Ok(staged) => destination_run(cfg, &s, dest, staged, slot, &mut totals),
            Err(e) => Err(e.clone()),
        };
        if !skipped.is_empty() {
            let some = skipped.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
            let note = format!("Not backed up: {} links or unreadable folders ({some})", skipped.len());
            totals.warning = [totals.warning.as_str(), note.as_str()].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        }
        let worlds = totals.worlds;
        record(cfg, &dest.id, &result, &totals);
        if let Err(e) = &result {
            eprintln!("nd-gateway: automatic backup to \"{}\" failed: {e}", dest.name);
            failed.push(format!("{}: {e}", dest.name));
        }
        report.push(json!({"destination": dest.name, "ok": result.is_ok(), "degraded": totals.degraded, "shared_identity": totals.shared, "added_bytes": totals.added, "processed_bytes": totals.processed, "worlds": worlds, "content": totals.content.key(), "omitted_files": totals.omitted_files}));
    }
    stage::clean(cfg);
    if failed.is_empty() {
        Ok(json!({"destinations": report}))
    } else {
        Err(failed.join("\n"))
    }
}

/// Starts `work` in the job slot on its own thread. False when a job is already running.
pub fn start(cfg: &Arc<Config>, kind: &str, work: impl FnOnce(&Config, &Slot) -> Result<Value, String> + Send + 'static) -> bool {
    let Some(mut slot) = Slot::take(cfg, kind) else { return false };
    let cfg = cfg.clone();
    std::thread::Builder::new()
        .name("nd-backup".into())
        .spawn(move || {
            let result = work(&cfg, &slot);
            slot.finish(result);
        })
        .is_ok()
}

// ── the schedule ────────────────────────────────────────────────────────────────────────────────────────────────────

/// The latest moment at or before `now` when the schedule asked for a run, in the server's local time.
pub fn last_slot(s: &settings::Schedule, now: i64) -> Option<i64> {
    if !matches!(s.mode.as_str(), "daily" | "weekly") {
        return None;
    }
    for back in 0..9 {
        // SAFETY: localtime_r and mktime work on a `tm` this function owns
        let (slot, weekday) = unsafe {
            let t = now as libc::time_t;
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&t, &mut tm).is_null() {
                return None;
            }
            tm.tm_mday -= back;
            tm.tm_hour = s.hour.min(23) as i32;
            tm.tm_min = 0;
            tm.tm_sec = 0;
            tm.tm_isdst = -1;
            let at = libc::mktime(&mut tm);
            (at as i64, (tm.tm_wday + 6) % 7)
        };
        if slot <= now && (s.mode == "daily" || weekday as u32 == s.weekday % 7) {
            return Some(slot);
        }
    }
    None
}

/// A run is due when a slot has passed since the schedule was saved that no run has answered (a server that was off catches up once).
pub fn due(schedule: &settings::Schedule, last_scheduled: i64, now: i64) -> bool {
    last_slot(schedule, now).is_some_and(|slot| slot > last_scheduled.max(schedule.since))
}

/// The destinations a run is due for. Those without a schedule of their own share one: it is answered for all of them together.
pub fn due_destinations(s: &Settings, state: &settings::State, now: i64) -> Vec<String> {
    s.destinations
        .iter()
        .filter(|d| d.enabled)
        .filter(|d| match &d.schedule {
            Some(own) => due(own, state.destinations.get(&d.id).map_or(0, |r| r.last_scheduled), now),
            None => due(&s.schedule, state.last_scheduled, now),
        })
        .map(|d| d.id.clone())
        .collect()
}

/// One look at the schedules; starts a run of the destinations that are due.
pub fn tick(cfg: &Arc<Config>, now: i64) -> bool {
    let Ok(s) = settings::load(cfg) else { return false };
    let ids = due_destinations(&s, &settings::load_state(cfg), now);
    if ids.is_empty() {
        return false;
    }
    let chosen = ids.clone();
    let started = start(cfg, "backup", move |cfg, slot| run(cfg, slot, Some(&chosen)));
    if started {
        settings::update_state(cfg, |st| {
            for d in s.destinations.iter().filter(|d| ids.contains(&d.id)) {
                match d.schedule {
                    Some(_) => st.destinations.entry(d.id.clone()).or_default().last_scheduled = now,
                    None => st.last_scheduled = now,
                }
            }
        });
    }
    started
}

/// Looks once a minute. A job that is already running puts a due run off to the next look.
pub fn scheduler(cfg: &Arc<Config>) {
    let cfg = cfg.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
        tick(&cfg, now_secs() as i64);
    });
}

/// What the GM's banner says, if anything: a destination whose latest run failed. The second value names this failure: a banner dismissed for it stays
/// away until a later run or check fails too.
pub fn warning(cfg: &Config) -> Option<(String, String)> {
    let s = settings::load(cfg).ok()?;
    if s.destinations.is_empty() {
        return None;
    }
    let state = settings::load_state(cfg);
    let (mut names, mut token) = (Vec::new(), String::new());
    for d in s.destinations.iter().filter(|d| d.enabled) {
        let Some(r) = state.destinations.get(&d.id).filter(|r| r.failures > 0 || r.degraded || r.shared_identity || !r.check_error.is_empty()) else { continue };
        names.push(d.name.as_str());
        token.push_str(&format!("{}:{}:{};", d.id, r.at, r.check_at));
    }
    (!names.is_empty() && token != state.dismissed).then(|| (names.join(", "), token))
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::Schedule;

    #[test]
    fn smallest_size_asks_restic_for_more_effort_and_no_leftovers() {
        assert_eq!(compression_args(Content::All, false), [""; 0]);
        assert_eq!(compression_args(Content::NoAv, true), ["--compression", "max"]);
        assert_eq!(compression_args(Content::Data, false), ["--compression", "max"]);
        assert_eq!(prune_args(false), [""; 0]);
        assert_eq!(prune_args(true), ["--compression", "max", "--max-unused", "0"]);
    }

    #[test]
    fn daily_and_weekly_slots() {
        let now = 1_800_000_000; // a Friday
        let daily = Schedule { mode: "daily".into(), hour: 3, weekday: 0, since: 0 };
        let slot = last_slot(&daily, now).unwrap();
        assert!(slot <= now && now - slot < 25 * 3600);
        assert!(due(&daily, 0, now));
        assert!(!due(&daily, slot, now), "already answered");
        assert!(due(&daily, slot - 1, now));
        assert!(!due(&Schedule { since: now, ..daily.clone() }, 0, now), "a slot before the schedule was saved is not missed");
        let next = last_slot(&daily, slot + 86400 + 3600).unwrap();
        assert!((next - slot - 86400).abs() <= 3600);
        let weekly = Schedule { mode: "weekly".into(), weekday: 0, ..daily.clone() };
        let w = last_slot(&weekly, now).unwrap();
        assert!(w <= now && now - w < 8 * 86400);
        assert_eq!(last_slot(&weekly, w + 3 * 86400), Some(w));
        assert_eq!(last_slot(&Schedule::default(), now), None);
    }

    #[test]
    fn a_destination_with_its_own_schedule_is_due_by_it_alone() {
        let now = 1_800_000_000;
        let daily = Schedule { mode: "daily".into(), hour: 3, weekday: 0, since: 0 };
        let dest = |id: &str, enabled: bool, schedule: Option<Schedule>| Destination { id: id.into(), enabled, schedule, ..Destination::default() };
        let off = Schedule { mode: "off".into(), ..daily.clone() };
        let mut s = Settings { schedule: daily.clone(), destinations: vec![dest("shared", true, None), dest("own", true, Some(daily.clone())), dest("never", true, Some(off.clone())), dest("out", false, Some(daily.clone()))], ..Settings::default() };
        let mut state = settings::State::default();
        assert_eq!(due_destinations(&s, &state, now), ["shared", "own"]);
        // the shared schedule was answered, the own one was not
        state.last_scheduled = now;
        assert_eq!(due_destinations(&s, &state, now), ["own"]);
        state.destinations.entry("own".into()).or_default().last_scheduled = now;
        assert!(due_destinations(&s, &state, now).is_empty());
        // its own schedule runs even when the shared one is off
        s.schedule = off;
        state.destinations.clear();
        assert_eq!(due_destinations(&s, &state, now), ["own"]);
    }

    #[test]
    fn retention_is_the_destinations_own_and_the_most_generous_in_a_shared_folder() {
        let keep = |daily, weekly, monthly| settings::Keep { daily, weekly, monthly };
        let dest = |id: &str, path: &str, k: Option<settings::Keep>| Destination { id: id.into(), kind: "local".into(), path: path.into(), keep: k, ..Destination::default() };
        let mut s = Settings { keep: keep(7, 4, 6), destinations: vec![dest("a", "/one", Some(keep(1, 0, 0))), dest("b", "/two", None)], ..Settings::default() };
        assert_eq!(s.keep_for(&s.destinations[0].clone()), keep(1, 0, 0));
        assert_eq!(s.keep_for(&s.destinations[1].clone()), keep(7, 4, 6));
        s.destinations.push(dest("c", "/one/", Some(keep(0, 9, 0))));
        assert_eq!(s.keep_for(&s.destinations[0].clone()), keep(1, 9, 0));
        s.destinations.push(dest("d", "/one", Some(keep(0, 0, 0))));
        assert_eq!(s.keep_for(&s.destinations[0].clone()), keep(0, 0, 0), "one of them keeps everything");
    }
}
