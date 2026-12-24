//! (LM-11) One chat request at a time: Studio has one slot, and a background job that takes turns with a chat turn pushes the other's prompt out of the
//! model server's cache. Chat turns go first; a job asks between its steps whether one is running, and waits. Stopping the job ends the wait.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

#[derive(Default)]
struct State {
    /// chat turns at work, per database (one per server; tests run several in a process)
    turns: HashMap<PathBuf, usize>,
    waiting: HashSet<(PathBuf, i64)>,
}

fn state() -> MutexGuard<'static, State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Held while a chat turn runs (dropped with its task, however it ends)
pub(crate) struct ChatTurn(PathBuf);

pub(crate) fn chat_turn(db: &Path) -> ChatTurn {
    *state().turns.entry(db.to_path_buf()).or_default() += 1;
    ChatTurn(db.to_path_buf())
}

impl Drop for ChatTurn {
    fn drop(&mut self) {
        let mut s = state();
        if let Some(n) = s.turns.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                s.turns.remove(&self.0);
            }
        }
    }
}

pub(crate) fn chat_running(db: &Path) -> bool {
    state().turns.contains_key(db)
}

/// Is this job of the Workbench standing aside for a chat turn? (for the page)
pub(crate) fn is_waiting(db: &Path, jid: i64) -> bool {
    state().waiting.contains(&(db.to_path_buf(), jid))
}

struct Waiting((PathBuf, i64));

impl Drop for Waiting {
    fn drop(&mut self) {
        state().waiting.remove(&self.0);
    }
}

/// Wait until no chat turn runs. `job`: the Workbench job to show as waiting. False when `wanted` turned false meanwhile (the job was stopped).
pub(crate) async fn wait_for_chat(db: &Path, job: Option<i64>, wanted: impl Fn() -> bool) -> bool {
    if !chat_running(db) {
        return true;
    }
    let _shown = job.map(|jid| {
        let key = (db.to_path_buf(), jid);
        state().waiting.insert(key.clone());
        Waiting(key)
    });
    while chat_running(db) {
        if !wanted() {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    wanted()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn a_job_waits_while_a_turn_runs_and_stop_releases_it() {
        let db = PathBuf::from("/nowhere/priority-test.db");
        assert!(wait_for_chat(&db, Some(1), || true).await);
        let (one, two) = (chat_turn(&db), chat_turn(&db));
        let (go, db2) = (Arc::new(AtomicBool::new(true)), db.clone());
        let flag = go.clone();
        let job = tokio::spawn(async move { wait_for_chat(&db2, Some(1), || flag.load(Ordering::SeqCst)).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(one);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!job.is_finished() && is_waiting(&db, 1) && !is_waiting(&db, 2));
        go.store(false, Ordering::SeqCst);
        assert!(!job.await.unwrap() && !is_waiting(&db, 1) && chat_running(&db));
        drop(two);
        assert!(!chat_running(&db));
    }
}
