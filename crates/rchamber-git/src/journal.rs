//! Durable journal for network Git operations.
//!
//! Every push, pull, fetch or related network step writes an intent row before
//! the command runs and records the outcome afterwards. If RustChamber stops
//! while a row is still `running`, the next start rewrites it to
//! `outcome_unknown` so the user can check the result explicitly. Nothing in
//! this module ever retries a network command.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};

pub const JOURNAL_FILE_NAME: &str = "git-journal.sqlite";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalStatus {
    Running,
    Ok,
    Failed,
    OutcomeUnknown,
    Reconciled,
}

impl JournalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Reconciled => "reconciled",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "ok" => Self::Ok,
            "failed" => Self::Failed,
            "outcome_unknown" => Self::OutcomeUnknown,
            "reconciled" => Self::Reconciled,
            _ => Self::Running,
        }
    }
}

/// Pure transition used when a command returns. Running rows only leave
/// `Running` once; unknown rows only move to `Reconciled` through an explicit
/// check, never back to a network command.
pub fn transition(current: JournalStatus, outcome: JournalStatus) -> Option<JournalStatus> {
    match (current, outcome) {
        (JournalStatus::Running, JournalStatus::Ok)
        | (JournalStatus::Running, JournalStatus::Failed)
        | (JournalStatus::Running, JournalStatus::OutcomeUnknown)
        | (JournalStatus::OutcomeUnknown, JournalStatus::Reconciled)
        | (JournalStatus::Ok, JournalStatus::Failed)
        | (JournalStatus::Failed, JournalStatus::Failed) => Some(outcome),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalEntry {
    pub id: i64,
    pub repo: String,
    pub remote: Option<String>,
    pub refspecs: String,
    pub op: String,
    pub status: JournalStatus,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub detail: Option<String>,
}

impl JournalEntry {
    pub fn status_label(&self) -> &'static str {
        match self.status {
            JournalStatus::Running => "running",
            JournalStatus::Ok => "completed",
            JournalStatus::Failed => "failed",
            JournalStatus::OutcomeUnknown => "outcome unknown",
            JournalStatus::Reconciled => "checked",
        }
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RCHAMBER_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let base = directories::BaseDirs::new()?;
    Some(base.config_dir().join("rustchamber"))
}

pub fn default_path() -> Option<PathBuf> {
    Some(config_dir()?.join(JOURNAL_FILE_NAME))
}

pub struct JournalStore {
    conn: Connection,
}

impl JournalStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let conn = Connection::open(path).map_err(|error| error.to_string())?;
        let store = Self { conn };
        store.initialize()?;
        Ok(store)
    }

    pub fn open_default() -> Result<Self, String> {
        let path = default_path().ok_or_else(|| {
            "No configuration folder is available for the Git operation journal.".to_string()
        })?;
        Self::open(&path)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|error| error.to_string())?;
        let store = Self { conn };
        store.initialize()?;
        Ok(store)
    }

    fn initialize(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS journal (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    repo TEXT NOT NULL,
                    remote TEXT,
                    refspecs TEXT NOT NULL DEFAULT '',
                    op TEXT NOT NULL,
                    status TEXT NOT NULL,
                    started_at INTEGER NOT NULL,
                    finished_at INTEGER,
                    detail TEXT
                );",
            )
            .map_err(|error| error.to_string())
    }

    /// Writes an intent row before a network command starts.
    pub fn begin(
        &self,
        repo: &str,
        remote: Option<&str>,
        refspecs: &str,
        op: &str,
    ) -> Result<i64, String> {
        self.conn
            .execute(
                "INSERT INTO journal (repo, remote, refspecs, op, status, started_at)
                 VALUES (?1, ?2, ?3, ?4, 'running', ?5)",
                params![repo, remote, refspecs, op, now_ms()],
            )
            .map_err(|error| error.to_string())?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish(
        &self,
        id: i64,
        status: JournalStatus,
        detail: Option<&str>,
    ) -> Result<(), String> {
        let current = self.entry(id)?;
        let Some(next) = transition(current.status, status) else {
            return Ok(());
        };
        self.conn
            .execute(
                "UPDATE journal SET status = ?1, finished_at = ?2, detail = COALESCE(?3, detail)
                 WHERE id = ?4",
                params![next.as_str(), now_ms(), detail, id],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Marks every row left in `running` as `outcome_unknown`. Called at
    /// startup; returns how many rows were affected.
    pub fn mark_interrupted_running(&self) -> Result<usize, String> {
        let now = now_ms();
        self.conn
            .execute(
                "UPDATE journal
                 SET status = 'outcome_unknown',
                     finished_at = ?1,
                     detail = CASE
                         WHEN detail IS NULL OR detail = '' THEN 'Interrupted before a result was recorded.'
                         ELSE detail || ' (interrupted before a result was recorded.)'
                     END
                 WHERE status = 'running'",
                params![now],
            )
            .map_err(|error| error.to_string())
    }

    fn entry(&self, id: i64) -> Result<JournalEntry, String> {
        self.conn
            .query_row(
                "SELECT id, repo, remote, refspecs, op, status, started_at, finished_at, detail
                 FROM journal WHERE id = ?1",
                params![id],
                row_to_entry,
            )
            .map_err(|error| error.to_string())
    }

    pub fn unresolved(&self) -> Result<Vec<JournalEntry>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, repo, remote, refspecs, op, status, started_at, finished_at, detail
                 FROM journal WHERE status = 'outcome_unknown' ORDER BY id DESC",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], row_to_entry)
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn unresolved_for(&self, repo: &str) -> Result<Vec<JournalEntry>, String> {
        Ok(self
            .unresolved()?
            .into_iter()
            .filter(|entry| entry.repo == repo)
            .collect())
    }

    /// Records that the user checked the remote state. This never retries the
    /// operation; it only clears the banner by marking the row reconciled.
    pub fn reconcile(&self, id: i64, detail: &str) -> Result<(), String> {
        let current = self.entry(id)?;
        let Some(next) = transition(current.status, JournalStatus::Reconciled) else {
            return Ok(());
        };
        self.conn
            .execute(
                "UPDATE journal SET status = ?1, finished_at = ?2, detail = ?3 WHERE id = ?4",
                params![next.as_str(), now_ms(), detail, id],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn update_detail(&self, id: i64, detail: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE journal SET detail = ?1 WHERE id = ?2",
                params![detail, id],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn recent(&self, limit: usize) -> Result<Vec<JournalEntry>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, repo, remote, refspecs, op, status, started_at, finished_at, detail
                 FROM journal ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![limit as i64], row_to_entry)
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<JournalEntry> {
    let status: String = row.get(5)?;
    Ok(JournalEntry {
        id: row.get(0)?,
        repo: row.get(1)?,
        remote: row.get(2)?,
        refspecs: row.get(3)?,
        op: row.get(4)?,
        status: JournalStatus::parse(&status),
        started_at: row.get(6)?,
        finished_at: row.get(7)?,
        detail: row.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulated_crash_between_intent_and_result_leaves_outcome_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(JOURNAL_FILE_NAME);
        {
            let store = JournalStore::open(&path).unwrap();
            let id = store
                .begin("C:/work/app", Some("origin"), "main", "push")
                .unwrap();
            assert_eq!(store.entry(id).unwrap().status, JournalStatus::Running);
            // Simulate the process stopping before finish() is called: drop the
            // store without recording a result, then reopen it like a restart.
        }
        let store = JournalStore::open(&path).unwrap();
        assert_eq!(store.mark_interrupted_running().unwrap(), 1);
        let open = store.unresolved().unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].status, JournalStatus::OutcomeUnknown);
        assert_eq!(open[0].op, "push");
        assert!(open[0].detail.as_deref().unwrap().contains("Interrupted"));
        // A second start does not change the row again.
        assert_eq!(store.mark_interrupted_running().unwrap(), 0);
    }

    #[test]
    fn finish_and_reconcile_clear_the_banner_without_retrying() {
        let store = JournalStore::open_in_memory().unwrap();
        let id = store
            .begin("C:/work/app", Some("origin"), "main", "pull")
            .unwrap();
        store
            .finish(id, JournalStatus::Ok, Some("fast-forward"))
            .unwrap();
        let entry = store.entry(id).unwrap();
        assert_eq!(entry.status, JournalStatus::Ok);
        assert!(entry.finished_at.is_some());
        // An unknown row is cleared only by reconcile, not by finish.
        let unknown = store
            .begin("C:/work/app", Some("origin"), "main", "push")
            .unwrap();
        store
            .finish(unknown, JournalStatus::OutcomeUnknown, None)
            .unwrap();
        assert_eq!(store.unresolved().unwrap().len(), 1);
        store
            .reconcile(unknown, "Remote reachable; ahead 1, behind 0")
            .unwrap();
        assert!(store.unresolved().unwrap().is_empty());
        assert_eq!(
            store.entry(unknown).unwrap().status,
            JournalStatus::Reconciled
        );
        // Reconciled rows cannot be moved back into unknown by finish.
        store
            .finish(unknown, JournalStatus::OutcomeUnknown, None)
            .unwrap();
        assert_eq!(
            store.entry(unknown).unwrap().status,
            JournalStatus::Reconciled
        );
    }

    #[test]
    fn state_machine_only_allows_forward_transitions() {
        assert_eq!(
            transition(JournalStatus::Running, JournalStatus::Ok),
            Some(JournalStatus::Ok)
        );
        assert_eq!(
            transition(JournalStatus::Running, JournalStatus::Failed),
            Some(JournalStatus::Failed)
        );
        assert_eq!(
            transition(JournalStatus::Running, JournalStatus::OutcomeUnknown),
            Some(JournalStatus::OutcomeUnknown)
        );
        assert_eq!(
            transition(JournalStatus::OutcomeUnknown, JournalStatus::Reconciled),
            Some(JournalStatus::Reconciled)
        );
        assert_eq!(
            transition(JournalStatus::OutcomeUnknown, JournalStatus::Ok),
            None
        );
        assert_eq!(
            transition(JournalStatus::Reconciled, JournalStatus::Running),
            None
        );
    }

    #[test]
    fn entries_are_filtered_by_repo() {
        let store = JournalStore::open_in_memory().unwrap();
        let a = store.begin("C:/a", None, "", "fetch").unwrap();
        let b = store.begin("C:/b", None, "", "fetch").unwrap();
        store
            .finish(a, JournalStatus::OutcomeUnknown, None)
            .unwrap();
        store
            .finish(b, JournalStatus::OutcomeUnknown, None)
            .unwrap();
        let for_a = store.unresolved_for("C:/a").unwrap();
        assert_eq!(for_a.len(), 1);
        assert_eq!(for_a[0].id, a);
    }
}
