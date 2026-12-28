//! Local usage roll-up store (`usage.sqlite`).
//!
//! The store keeps a durable, grow-only daily roll-up of sessions, prompts,
//! steps, tokens and reported cost, keyed by local calendar day and model. It
//! lives in the RustChamber config folder (honoring `RCHAMBER_CONFIG_DIR`), is
//! written with private permissions, is never sealed by the vault and is never
//! included in export bundles. Nothing is uploaded: the store is local-only.
//!
//! ## Grow-only sync
//!
//! The backend walks sessions and re-reads their messages. For each session
//! and day/model bucket the store keeps the highest totals it has already
//! counted (`usage_session_days`). A sync adds only `max(0, current - baseline)`
//! to `usage_daily`, so re-syncing the same session is idempotent and a
//! session that shrinks (or is deleted) never lowers existing totals. Deleting a
//! session only drops its cursor; the roll-up rows stay untouched. Per-project
//! cursors (`usage_projects`) record the newest session update time synced for
//! each project.
//!
//! Only assistant message metadata is counted (`tokens`, `cost`, `time`,
//! `model`), plus user prompts attributed to the next assistant model in the
//! same session. Compaction and other non-assistant usage is not attributed.
//! Missing or zero token/cost fields are treated as zero; an assistant message
//! without a model is attributed to `unknown/unknown`.
//!
//! ## Rebuild
//!
//! Delete `usage.sqlite` in the config folder (or use "Reset usage history" in
//! Settings → Usage) to clear the roll-up. RustChamber then re-syncs every
//! session still present on the connected server; usage from sessions that
//! were already deleted cannot be recovered.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Duration as ChronoDuration, Local, NaiveDate, TimeZone};
use rchamber_api::models::Message;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::connections::config_dir;

/// Schema version stored in the `meta` table.
pub const USAGE_SCHEMA_VERSION: i64 = 1;
/// File name of the roll-up store inside the config folder.
pub const USAGE_FILE_NAME: &str = "usage.sqlite";
/// Column header of the CSV export. Keep in sync with [`export_csv`].
pub const CSV_COLUMNS: &[&str] = &[
    "day",
    "project_key",
    "server_key",
    "provider",
    "model",
    "variant",
    "sessions",
    "prompts",
    "steps",
    "input_tokens",
    "output_tokens",
    "reasoning_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "cost_usd",
];

const UNKNOWN: &str = "unknown";

/// Default location of the usage store.
pub fn default_usage_path() -> Option<PathBuf> {
    Some(config_dir()?.join(USAGE_FILE_NAME))
}

/// Session metadata needed to attribute a sync pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageSyncMeta {
    pub session_id: String,
    pub server_key: String,
    pub project_key: String,
    /// Session `time.updated` in epoch milliseconds.
    pub updated_ms: i64,
    /// Session `time.created` in epoch milliseconds.
    pub created_ms: i64,
}

/// One aggregated roll-up row (`usage_daily`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageRow {
    pub day: String,
    pub server_key: String,
    pub project_key: String,
    pub provider: String,
    pub model: String,
    pub variant: String,
    pub sessions: i64,
    pub prompts: i64,
    pub steps: i64,
    pub input: i64,
    pub output: i64,
    pub reasoning: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub cost: f64,
}

impl UsageRow {
    pub fn tokens(&self) -> i64 {
        self.input + self.output + self.reasoning + self.cache_read + self.cache_write
    }
}

/// Local calendar day key (`YYYY-MM-DD`) for an epoch-millisecond timestamp.
pub fn day_key(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(datetime) => datetime.date_naive().format("%Y-%m-%d").to_string(),
        None => "1970-01-01".to_string(),
    }
}

fn day_key_from_f64(ms: f64) -> Option<String> {
    if !ms.is_finite() || ms <= 0.0 {
        return None;
    }
    Some(day_key(ms.round() as i64))
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Totals {
    prompts: i64,
    steps: i64,
    input: i64,
    output: i64,
    reasoning: i64,
    cache_read: i64,
    cache_write: i64,
    cost: f64,
}

impl Totals {
    fn add_message_usage(&mut self, tokens: Option<&rchamber_api::models::TokenUsage>, cost: f64) {
        if let Some(tokens) = tokens {
            self.input += count(tokens.input);
            self.output += count(tokens.output);
            self.reasoning += count(tokens.reasoning);
            self.cache_read += count(tokens.cache.read);
            self.cache_write += count(tokens.cache.write);
        }
        if cost.is_finite() && cost > 0.0 {
            self.cost += cost;
        }
    }
}

fn count(value: f64) -> i64 {
    if value.is_finite() && value > 0.0 {
        value.round() as i64
    } else {
        0
    }
}

type BucketKey = (String, String, String, String);
/// Per-bucket baseline kept in `usage_session_days`.
type SessionBaseline = (i64, i64, i64, i64, i64, i64, i64, f64);

/// Computes per-day/model totals for one session's messages.
fn session_buckets(messages: &[Message]) -> (BTreeMap<BucketKey, Totals>, Vec<BucketKey>) {
    let mut buckets: BTreeMap<BucketKey, Totals> = BTreeMap::new();
    let mut assistant_buckets: Vec<BucketKey> = Vec::new();
    let mut order: Vec<BucketKey> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message {
            Message::Assistant(assistant) => {
                let Some(day) = day_key_from_f64(assistant.time.created) else {
                    continue;
                };
                let (provider, model, variant) = assistant
                    .model
                    .as_ref()
                    .map(|reference| {
                        (
                            reference.provider_id.clone(),
                            reference.id.clone(),
                            reference.variant.clone().unwrap_or_default(),
                        )
                    })
                    .unwrap_or_else(|| (UNKNOWN.to_string(), UNKNOWN.to_string(), String::new()));
                let key = (day, provider, model, variant);
                let totals = buckets.entry(key.clone()).or_default();
                totals.steps += 1;
                totals.add_message_usage(assistant.tokens.as_ref(), assistant.cost);
                if !order.contains(&key) {
                    order.push(key.clone());
                }
                assistant_buckets.push(key);
            }
            Message::User(user) => {
                let Some(day) = day_key_from_f64(user.time.created) else {
                    continue;
                };
                // Attribute the prompt to the next assistant reply's model in
                // this session; fall back to the previous reply, then unknown.
                let model = assistant_after(messages, index + 1)
                    .or_else(|| assistant_before(messages, index))
                    .map(|assistant| {
                        assistant
                            .model
                            .as_ref()
                            .map(|reference| {
                                (
                                    reference.provider_id.clone(),
                                    reference.id.clone(),
                                    reference.variant.clone().unwrap_or_default(),
                                )
                            })
                            .unwrap_or_else(|| {
                                (UNKNOWN.to_string(), UNKNOWN.to_string(), String::new())
                            })
                    })
                    .unwrap_or_else(|| (UNKNOWN.to_string(), UNKNOWN.to_string(), String::new()));
                let key = (day, model.0, model.1, model.2);
                let totals = buckets.entry(key.clone()).or_default();
                totals.prompts += 1;
                if !order.contains(&key) {
                    order.push(key.clone());
                }
            }
            _ => {}
        }
    }
    (buckets, order)
}

fn assistant_after(
    messages: &[Message],
    start: usize,
) -> Option<&rchamber_api::models::AssistantMessage> {
    messages[start..].iter().find_map(|message| match message {
        Message::Assistant(assistant) => Some(assistant.as_ref()),
        _ => None,
    })
}

fn assistant_before(
    messages: &[Message],
    end: usize,
) -> Option<&rchamber_api::models::AssistantMessage> {
    messages[..end]
        .iter()
        .rev()
        .find_map(|message| match message {
            Message::Assistant(assistant) => Some(assistant.as_ref()),
            _ => None,
        })
}

/// SQLite-backed usage roll-up. Callers run it on blocking worker threads.
pub struct UsageStore {
    conn: Connection,
    path: PathBuf,
}

impl UsageStore {
    /// Opens (creating if needed) the store at `path`. A corrupt or
    /// incompatible file is quarantined and replaced with an empty store.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            create_private_dir(parent).map_err(|error| {
                format!(
                    "could not create the config folder {}: {error}",
                    parent.display()
                )
            })?;
        }
        match Self::try_open(path) {
            Ok(store) => Ok(store),
            Err(first_error) => {
                if !path.exists() {
                    return Err(first_error);
                }
                let stamp = unix_millis();
                let quarantine = path.with_file_name(format!("usage.corrupt-{stamp}.sqlite"));
                std::fs::rename(path, &quarantine).map_err(|error| {
                    format!(
                        "the usage store is unreadable ({first_error}) and could not be moved aside: {error}"
                    )
                })?;
                remove_sidecars(path);
                Self::try_open(path).map_err(|error| {
                    format!("could not rebuild the usage store after quarantine: {error}")
                })
            }
        }
    }

    /// Opens the store in the config folder.
    pub fn open_default() -> Result<Self, String> {
        let path = default_usage_path()
            .ok_or_else(|| "no configuration folder is available on this system".to_string())?;
        Self::open(&path)
    }

    fn try_open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|error| error.to_string())?;
        let _ = conn.busy_timeout(std::time::Duration::from_millis(4_000));
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .map_err(|error| error.to_string())?;
        let check: String = conn
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if !check.eq_ignore_ascii_case("ok") {
            return Err(format!("integrity check failed: {check}"));
        }
        ensure_private_file(path);
        let mut store = Self {
            conn,
            path: path.to_path_buf(),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&mut self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE IF NOT EXISTS usage_daily(
                     day TEXT NOT NULL,
                     server_key TEXT NOT NULL,
                     project_key TEXT NOT NULL,
                     provider TEXT NOT NULL,
                     model TEXT NOT NULL,
                     variant TEXT NOT NULL,
                     sessions INTEGER NOT NULL DEFAULT 0,
                     prompts INTEGER NOT NULL DEFAULT 0,
                     steps INTEGER NOT NULL DEFAULT 0,
                     input INTEGER NOT NULL DEFAULT 0,
                     output INTEGER NOT NULL DEFAULT 0,
                     reasoning INTEGER NOT NULL DEFAULT 0,
                     cache_read INTEGER NOT NULL DEFAULT 0,
                     cache_write INTEGER NOT NULL DEFAULT 0,
                     cost REAL NOT NULL DEFAULT 0,
                     PRIMARY KEY(day, server_key, project_key, provider, model, variant)
                 );
                 CREATE TABLE IF NOT EXISTS usage_sessions(
                     session_id TEXT PRIMARY KEY,
                     server_key TEXT NOT NULL,
                     project_key TEXT NOT NULL,
                     updated_ms INTEGER NOT NULL,
                     sessions_counted INTEGER NOT NULL DEFAULT 0,
                     last_sync_ms INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS usage_session_days(
                     session_id TEXT NOT NULL,
                     day TEXT NOT NULL,
                     provider TEXT NOT NULL,
                     model TEXT NOT NULL,
                     variant TEXT NOT NULL,
                     prompts INTEGER NOT NULL DEFAULT 0,
                     steps INTEGER NOT NULL DEFAULT 0,
                     input INTEGER NOT NULL DEFAULT 0,
                     output INTEGER NOT NULL DEFAULT 0,
                     reasoning INTEGER NOT NULL DEFAULT 0,
                     cache_read INTEGER NOT NULL DEFAULT 0,
                     cache_write INTEGER NOT NULL DEFAULT 0,
                     cost REAL NOT NULL DEFAULT 0,
                     PRIMARY KEY(session_id, day, provider, model, variant)
                 );
                 CREATE TABLE IF NOT EXISTS usage_projects(
                     project_key TEXT PRIMARY KEY,
                     server_key TEXT NOT NULL DEFAULT '',
                     canonical TEXT NOT NULL DEFAULT '',
                     name TEXT NOT NULL DEFAULT '',
                     cursor_ms INTEGER NOT NULL DEFAULT 0,
                     updated_ms INTEGER NOT NULL DEFAULT 0
                 );",
            )
            .map_err(|error| error.to_string())?;
        self.conn
            .execute(
                "INSERT INTO meta(key, value) VALUES('schema_version', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![USAGE_SCHEMA_VERSION.to_string()],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Path of the open store file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Highest session `time.updated` already synced, if any.
    pub fn session_updated(&self, session_id: &str) -> Option<i64> {
        self.conn
            .query_row(
                "SELECT updated_ms FROM usage_sessions WHERE session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Timestamp of the newest session update synced for a project.
    pub fn project_cursor(&self, project_key: &str) -> Option<i64> {
        self.conn
            .query_row(
                "SELECT cursor_ms FROM usage_projects WHERE project_key = ?1",
                params![project_key],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Number of projects with a recorded sync cursor.
    pub fn project_count(&self) -> usize {
        self.conn
            .query_row("SELECT COUNT(*) FROM usage_projects", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap_or(0)
            .max(0) as usize
    }

    /// Applies the current message totals for one session. Grow-only and
    /// idempotent: totals only ever increase, and re-syncing unchanged
    /// messages adds nothing.
    pub fn sync_session(
        &mut self,
        meta: &UsageSyncMeta,
        messages: &[Message],
    ) -> Result<(), String> {
        let now = unix_millis() as i64;
        let existing_updated = self.session_updated(&meta.session_id);
        if existing_updated.is_some_and(|updated| updated > meta.updated_ms) {
            return Ok(());
        }
        let sessions_counted: i64 = match self
            .conn
            .query_row(
                "SELECT sessions_counted FROM usage_sessions WHERE session_id = ?1",
                params![meta.session_id],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten()
        {
            Some(counted) => counted,
            // A deleted session's cursor is gone but its baselines are kept so
            // a re-sync never counts the same session twice.
            None => {
                let baselines: i64 = self
                    .conn
                    .query_row(
                        "SELECT COUNT(*) FROM usage_session_days WHERE session_id = ?1",
                        params![meta.session_id],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);
                i64::from(baselines > 0)
            }
        };
        let (buckets, order) = session_buckets(messages);
        let tx = self.conn.transaction().map_err(|error| error.to_string())?;
        for (key, totals) in &buckets {
            let (day, provider, model, variant) = key;
            let baseline: Option<SessionBaseline> = tx
                .query_row(
                    "SELECT prompts, steps, input, output, reasoning, cache_read, cache_write, cost
                     FROM usage_session_days
                     WHERE session_id = ?1 AND day = ?2 AND provider = ?3 AND model = ?4 AND variant = ?5",
                    params![meta.session_id, day, provider, model, variant],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                        ))
                    },
                )
                .optional()
                .map_err(|error| error.to_string())?;
            let base = baseline.unwrap_or((0, 0, 0, 0, 0, 0, 0, 0.0));
            let delta = [
                (totals.prompts - base.0).max(0),
                (totals.steps - base.1).max(0),
                (totals.input - base.2).max(0),
                (totals.output - base.3).max(0),
                (totals.reasoning - base.4).max(0),
                (totals.cache_read - base.5).max(0),
                (totals.cache_write - base.6).max(0),
            ];
            let cost_base = if base.7.is_finite() { base.7 } else { 0.0 };
            let cost_delta = (totals.cost - cost_base).max(0.0);
            let raises = delta.iter().any(|value| *value > 0) || cost_delta > 0.0;
            if raises {
                tx.execute(
                    "INSERT INTO usage_daily(
                         day, server_key, project_key, provider, model, variant,
                         sessions, prompts, steps, input, output, reasoning, cache_read, cache_write, cost
                     ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                     ON CONFLICT(day, server_key, project_key, provider, model, variant) DO UPDATE SET
                         prompts = prompts + excluded.prompts,
                         steps = steps + excluded.steps,
                         input = input + excluded.input,
                         output = output + excluded.output,
                         reasoning = reasoning + excluded.reasoning,
                         cache_read = cache_read + excluded.cache_read,
                         cache_write = cache_write + excluded.cache_write,
                         cost = cost + excluded.cost",
                    params![
                        day,
                        meta.server_key,
                        meta.project_key,
                        provider,
                        model,
                        variant,
                        delta[0],
                        delta[1],
                        delta[2],
                        delta[3],
                        delta[4],
                        delta[5],
                        delta[6],
                        cost_delta,
                    ],
                )
                .map_err(|error| error.to_string())?;
            }
            tx.execute(
                "INSERT INTO usage_session_days(
                     session_id, day, provider, model, variant,
                     prompts, steps, input, output, reasoning, cache_read, cache_write, cost
                 ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(session_id, day, provider, model, variant) DO UPDATE SET
                     prompts = MAX(prompts, excluded.prompts),
                     steps = MAX(steps, excluded.steps),
                     input = MAX(input, excluded.input),
                     output = MAX(output, excluded.output),
                     reasoning = MAX(reasoning, excluded.reasoning),
                     cache_read = MAX(cache_read, excluded.cache_read),
                     cache_write = MAX(cache_write, excluded.cache_write),
                     cost = MAX(cost, excluded.cost)",
                params![
                    meta.session_id,
                    day,
                    provider,
                    model,
                    variant,
                    totals.prompts,
                    totals.steps,
                    totals.input,
                    totals.output,
                    totals.reasoning,
                    totals.cache_read,
                    totals.cache_write,
                    totals.cost,
                ],
            )
            .map_err(|error| error.to_string())?;
        }
        let mut counted = sessions_counted;
        if counted == 0 && !messages.is_empty() {
            // The session counts once, on the bucket of its first assistant
            // message (or first prompt bucket when there is no reply yet).
            let first_assistant = order
                .iter()
                .find(|key| buckets.get(*key).is_some_and(|totals| totals.steps > 0))
                .or_else(|| order.first());
            if let Some((day, provider, model, variant)) = first_assistant {
                tx.execute(
                    "UPDATE usage_daily SET sessions = sessions + 1
                     WHERE day = ?1 AND server_key = ?2 AND project_key = ?3
                       AND provider = ?4 AND model = ?5 AND variant = ?6",
                    params![
                        day,
                        meta.server_key,
                        meta.project_key,
                        provider,
                        model,
                        variant
                    ],
                )
                .map_err(|error| error.to_string())?;
                counted = 1;
            }
        }
        tx.execute(
            "INSERT INTO usage_sessions(session_id, server_key, project_key, updated_ms, sessions_counted, last_sync_ms)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(session_id) DO UPDATE SET
                 server_key = excluded.server_key,
                 project_key = excluded.project_key,
                 updated_ms = MAX(updated_ms, excluded.updated_ms),
                 sessions_counted = MAX(sessions_counted, excluded.sessions_counted),
                 last_sync_ms = excluded.last_sync_ms",
            params![
                meta.session_id,
                meta.server_key,
                meta.project_key,
                meta.updated_ms,
                counted,
                now,
            ],
        )
        .map_err(|error| error.to_string())?;
        let cursor_ms = meta.updated_ms.max(meta.created_ms);
        tx.execute(
            "INSERT INTO usage_projects(project_key, server_key, cursor_ms, updated_ms)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(project_key) DO UPDATE SET
                 server_key = excluded.server_key,
                 cursor_ms = MAX(cursor_ms, excluded.cursor_ms),
                 updated_ms = excluded.updated_ms",
            params![meta.project_key, meta.server_key, cursor_ms, now],
        )
        .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Records a session deletion. Roll-up totals are never changed; only the
    /// session cursor is dropped so a later re-sync of the same id stays
    /// grow-only against the kept baselines.
    pub fn remove_session(&mut self, session_id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "DELETE FROM usage_sessions WHERE session_id = ?1",
                params![session_id],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Reads every roll-up row ordered by day, then model.
    pub fn rollup(&self) -> Result<Vec<UsageRow>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT day, server_key, project_key, provider, model, variant,
                        sessions, prompts, steps, input, output, reasoning, cache_read, cache_write, cost
                 FROM usage_daily
                 ORDER BY day ASC, project_key ASC, provider ASC, model ASC, variant ASC",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(UsageRow {
                    day: row.get(0)?,
                    server_key: row.get(1)?,
                    project_key: row.get(2)?,
                    provider: row.get(3)?,
                    model: row.get(4)?,
                    variant: row.get(5)?,
                    sessions: row.get(6)?,
                    prompts: row.get(7)?,
                    steps: row.get(8)?,
                    input: row.get(9)?,
                    output: row.get(10)?,
                    reasoning: row.get(11)?,
                    cache_read: row.get(12)?,
                    cache_write: row.get(13)?,
                    cost: row.get(14)?,
                })
            })
            .map_err(|error| error.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|error| error.to_string())?);
        }
        Ok(out)
    }

    /// Forgets every roll-up row, cursor and baseline. Used by the explicit
    /// "Reset usage history" action; the next sync rebuilds from sessions that
    /// still exist on the server.
    pub fn reset(&mut self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "DELETE FROM usage_daily;
                 DELETE FROM usage_sessions;
                 DELETE FROM usage_session_days;
                 DELETE FROM usage_projects;",
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn ensure_private_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn remove_sidecars(path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(name));
    }
}

/// Reads the full roll-up from the default store.
pub fn load_default_rows() -> Result<Vec<UsageRow>, String> {
    let store = UsageStore::open_default()?;
    store.rollup()
}

/// Today's local date, the reference point for relative ranges.
pub fn today_local() -> NaiveDate {
    Local::now().date_naive()
}

// ---------------------------------------------------------------------------
// Ranges and aggregation
// ---------------------------------------------------------------------------

/// Time range chips on the Usage & Stats page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UsageRange {
    Days7,
    #[default]
    Days30,
    Days90,
    All,
}

impl UsageRange {
    pub const ALL: [UsageRange; 4] = [
        UsageRange::Days7,
        UsageRange::Days30,
        UsageRange::Days90,
        UsageRange::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UsageRange::Days7 => "7d",
            UsageRange::Days30 => "30d",
            UsageRange::Days90 => "90d",
            UsageRange::All => "All",
        }
    }

    /// Inclusive day count, or `None` for the unbounded range.
    pub fn days(self) -> Option<i64> {
        match self {
            UsageRange::Days7 => Some(7),
            UsageRange::Days30 => Some(30),
            UsageRange::Days90 => Some(90),
            UsageRange::All => None,
        }
    }

    /// First local day (`YYYY-MM-DD`) included in the range.
    pub fn start_day(self, today: NaiveDate) -> Option<String> {
        self.days().map(|days| {
            (today - ChronoDuration::days(days - 1))
                .format("%Y-%m-%d")
                .to_string()
        })
    }
}

/// Tokens and cost for one day (zero-filled across fixed ranges).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DayUsage {
    pub day: String,
    pub sessions: i64,
    pub prompts: i64,
    pub steps: i64,
    pub input: i64,
    pub output: i64,
    pub reasoning: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub tokens: i64,
    pub cost: f64,
}

impl DayUsage {
    fn add_row(&mut self, row: &UsageRow) {
        self.sessions += row.sessions;
        self.prompts += row.prompts;
        self.steps += row.steps;
        self.input += row.input;
        self.output += row.output;
        self.reasoning += row.reasoning;
        self.cache_read += row.cache_read;
        self.cache_write += row.cache_write;
        self.tokens += row.tokens();
        self.cost += row.cost;
    }
}

/// Aggregated usage for one provider/model/variant inside the selected range.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelUsage {
    pub provider: String,
    pub model: String,
    pub variant: String,
    pub steps: i64,
    pub prompts: i64,
    pub input: i64,
    pub output: i64,
    pub reasoning: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub cost: f64,
}

impl ModelUsage {
    pub fn key(&self) -> String {
        if self.variant.is_empty() {
            format!("{}/{}", self.provider, self.model)
        } else {
            format!("{}/{} ({})", self.provider, self.model, self.variant)
        }
    }

    pub fn tokens(&self) -> i64 {
        self.input + self.output + self.reasoning + self.cache_read + self.cache_write
    }
}

/// Aggregated usage for a range, with daily series and model breakdown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageSummary {
    pub sessions: i64,
    pub prompts: i64,
    pub steps: i64,
    pub input: i64,
    pub output: i64,
    pub reasoning: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub cost: f64,
    pub active_days: usize,
    pub daily: Vec<DayUsage>,
    pub models: Vec<ModelUsage>,
}

impl UsageSummary {
    /// All tokens the store accounts for (input, output, reasoning, cache).
    pub fn tokens(&self) -> i64 {
        self.input + self.output + self.reasoning + self.cache_read + self.cache_write
    }

    pub fn is_empty(&self) -> bool {
        self.sessions == 0
            && self.prompts == 0
            && self.steps == 0
            && self.tokens() == 0
            && self.cost <= 0.0
    }

    /// Share of prompt tokens served from cache, 0-100.
    pub fn cache_hit_percent(&self) -> Option<f64> {
        let denominator = self.input + self.cache_read + self.cache_write;
        if denominator <= 0 {
            None
        } else {
            Some((self.cache_read as f64 / denominator as f64) * 100.0)
        }
    }

    pub fn cost_per_session(&self) -> Option<f64> {
        (self.sessions > 0).then_some(self.cost / self.sessions as f64)
    }

    pub fn tokens_per_session(&self) -> Option<f64> {
        if self.sessions > 0 {
            Some(self.tokens() as f64 / self.sessions as f64)
        } else {
            None
        }
    }

    /// Cost per million accounted tokens.
    pub fn cost_per_million_tokens(&self) -> Option<f64> {
        let tokens = self.tokens();
        (tokens > 0).then_some(self.cost / tokens as f64 * 1_000_000.0)
    }
}

/// Filters roll-up rows to a range and aggregates them. `today` is the local
/// date used to resolve fixed ranges, so callers and tests stay deterministic.
pub fn summarize(rows: &[UsageRow], range: UsageRange, today: NaiveDate) -> UsageSummary {
    let start = range.start_day(today);
    let mut summary = UsageSummary::default();
    let mut days: BTreeMap<String, DayUsage> = BTreeMap::new();
    let mut models: BTreeMap<(String, String, String), ModelUsage> = BTreeMap::new();
    for row in rows {
        if let Some(start) = &start
            && row.day.as_str() < start.as_str()
        {
            continue;
        }
        summary.sessions += row.sessions;
        summary.prompts += row.prompts;
        summary.steps += row.steps;
        summary.input += row.input;
        summary.output += row.output;
        summary.reasoning += row.reasoning;
        summary.cache_read += row.cache_read;
        summary.cache_write += row.cache_write;
        summary.cost += row.cost;
        days.entry(row.day.clone())
            .or_insert_with(|| DayUsage {
                day: row.day.clone(),
                ..DayUsage::default()
            })
            .add_row(row);
        let model = models
            .entry((row.provider.clone(), row.model.clone(), row.variant.clone()))
            .or_insert_with(|| ModelUsage {
                provider: row.provider.clone(),
                model: row.model.clone(),
                variant: row.variant.clone(),
                ..ModelUsage::default()
            });
        model.steps += row.steps;
        model.prompts += row.prompts;
        model.input += row.input;
        model.output += row.output;
        model.reasoning += row.reasoning;
        model.cache_read += row.cache_read;
        model.cache_write += row.cache_write;
        model.cost += row.cost;
    }
    summary.active_days = days
        .values()
        .filter(|day| day.tokens > 0 || day.steps > 0)
        .count();

    // Zero-fill the daily series so bar charts keep a stable axis.
    let first = start
        .as_deref()
        .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
        .or_else(|| {
            days.keys()
                .next()
                .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
        });
    if let Some(mut cursor) = first
        && cursor <= today
        && (today - cursor).num_days() <= 400
    {
        while cursor <= today {
            let key = cursor.format("%Y-%m-%d").to_string();
            summary.daily.push(days.remove(&key).unwrap_or(DayUsage {
                day: key,
                ..DayUsage::default()
            }));
            cursor += ChronoDuration::days(1);
        }
    } else {
        summary.daily = days.into_values().collect();
    }

    summary.models = models.into_values().collect();
    summary.models.sort_by(|left, right| {
        right
            .cost
            .partial_cmp(&left.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| right.tokens().cmp(&left.tokens()))
            .then_with(|| left.key().cmp(&right.key()))
    });
    summary
}

// ---------------------------------------------------------------------------
// CSV export
// ---------------------------------------------------------------------------

fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Formats roll-up rows inside `range` as CSV using [`CSV_COLUMNS`]. The
/// result always contains the header line; callers disable export when the
/// summary is empty.
pub fn export_csv(rows: &[UsageRow], range: UsageRange, today: NaiveDate) -> String {
    let start = range.start_day(today);
    let mut selected: Vec<&UsageRow> = rows
        .iter()
        .filter(|row| {
            start
                .as_deref()
                .is_none_or(|start| row.day.as_str() >= start)
        })
        .collect();
    selected.sort_by(|left, right| {
        left.day
            .cmp(&right.day)
            .then_with(|| left.project_key.cmp(&right.project_key))
            .then_with(|| left.server_key.cmp(&right.server_key))
            .then_with(|| left.provider.cmp(&right.provider))
            .then_with(|| left.model.cmp(&right.model))
            .then_with(|| left.variant.cmp(&right.variant))
    });
    let mut out = String::new();
    out.push_str(&CSV_COLUMNS.join(","));
    out.push('\n');
    for row in selected {
        let fields = [
            row.day.clone(),
            row.project_key.clone(),
            row.server_key.clone(),
            row.provider.clone(),
            row.model.clone(),
            row.variant.clone(),
            row.sessions.to_string(),
            row.prompts.to_string(),
            row.steps.to_string(),
            row.input.to_string(),
            row.output.to_string(),
            row.reasoning.to_string(),
            row.cache_read.to_string(),
            row.cache_write.to_string(),
            format!("{:.6}", row.cost),
        ];
        let line: Vec<String> = fields.iter().map(|field| csv_field(field)).collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// Session cost warning thresholds
// ---------------------------------------------------------------------------

/// Severity of a session's reported cost against the configured thresholds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CostLevel {
    #[default]
    Normal,
    Yellow,
    Red,
}

impl CostLevel {
    /// Short label shown next to the icon, so the state is never colour-only.
    pub fn label(self) -> &'static str {
        match self {
            CostLevel::Normal => "",
            CostLevel::Yellow => "Cost warning",
            CostLevel::Red => "Cost high",
        }
    }
}

/// Validates the yellow/red warning thresholds. Both must be set together,
/// finite, non-negative and `yellow < red`.
pub fn validate_cost_thresholds(yellow: Option<f64>, red: Option<f64>) -> Result<(), String> {
    match (yellow, red) {
        (None, None) => Ok(()),
        (Some(_), None) | (None, Some(_)) => {
            Err("Set both the yellow and the red threshold, or leave both off.".into())
        }
        (Some(yellow), Some(red)) => {
            if !yellow.is_finite() || !red.is_finite() {
                return Err("Thresholds must be finite dollar amounts.".into());
            }
            if yellow < 0.0 || red < 0.0 {
                return Err("Thresholds cannot be negative.".into());
            }
            if yellow >= red {
                return Err("Yellow must be lower than red.".into());
            }
            Ok(())
        }
    }
}

/// Classifies a session cost against the thresholds.
pub fn classify_cost(cost: f64, yellow: Option<f64>, red: Option<f64>) -> CostLevel {
    if validate_cost_thresholds(yellow, red).is_err() || !cost.is_finite() || cost <= 0.0 {
        return CostLevel::Normal;
    }
    if red.is_some_and(|red| cost >= red) {
        CostLevel::Red
    } else if yellow.is_some_and(|yellow| cost >= yellow) {
        CostLevel::Yellow
    } else {
        CostLevel::Normal
    }
}

/// Local date helper for tests and fixtures.
pub fn local_date_ms(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
    let date = NaiveDate::from_ymd_opt(year, month, day).expect("valid date");
    let naive = date.and_hms_opt(hour, minute, 0).expect("valid time");
    Local
        .from_local_datetime(&naive)
        .single()
        .map(|datetime| datetime.timestamp_millis())
        .unwrap_or_else(|| naive.and_utc().timestamp_millis())
}

/// Today in local time as `(year, month, day)` for fixture builders.
pub fn today_ymd() -> (i32, u32, u32) {
    let today = today_local();
    (today.year(), today.month(), today.day())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::{
        AssistantMessage, MessageTime, ModelRef, TokenCache, TokenUsage, UserMessage,
    };
    use serde_json::json;

    fn user(id: &str, created: f64) -> Message {
        Message::User(Box::new(UserMessage {
            id: id.into(),
            time: MessageTime {
                created,
                ..MessageTime::default()
            },
            text: "hello".into(),
            files: Vec::new(),
            agents: Vec::new(),
            skills: Vec::new(),
            metadata: None,
        }))
    }

    fn assistant(
        id: &str,
        created: f64,
        provider: &str,
        model: &str,
        variant: Option<&str>,
        tokens: Option<TokenUsage>,
        cost: f64,
    ) -> Message {
        Message::Assistant(Box::new(AssistantMessage {
            id: id.into(),
            time: MessageTime {
                created,
                ..MessageTime::default()
            },
            agent: None,
            model: Some(ModelRef {
                id: model.into(),
                provider_id: provider.into(),
                variant: variant.map(str::to_string),
            }),
            content: Vec::new(),
            snapshot: None,
            finish: None,
            raw_finish: None,
            cost,
            tokens,
            error: None,
            retry: None,
        }))
    }

    fn usage(input: f64, output: f64, reasoning: f64, read: f64, write: f64) -> TokenUsage {
        TokenUsage {
            input,
            output,
            reasoning,
            cache: TokenCache { read, write },
        }
    }

    fn meta(id: &str, project: &str, updated_ms: i64) -> UsageSyncMeta {
        UsageSyncMeta {
            session_id: id.into(),
            server_key: "local".into(),
            project_key: project.into(),
            updated_ms,
            created_ms: updated_ms - 60_000,
        }
    }

    fn fixture_messages() -> Vec<Message> {
        // Two local days, two models, one message without tokens and one
        // prompt without a following reply.
        let day1 = local_date_ms(2026, 3, 10, 10, 0);
        let day1_late = local_date_ms(2026, 3, 10, 23, 30);
        let day2 = local_date_ms(2026, 3, 11, 0, 15);
        vec![
            user("u1", day1 as f64),
            assistant(
                "a1",
                (day1 + 1_000) as f64,
                "anthropic",
                "claude-sonnet",
                Some("high"),
                Some(usage(1_000.0, 200.0, 50.0, 3_000.0, 400.0)),
                0.045,
            ),
            assistant(
                "a2",
                (day1 + 2_000) as f64,
                "anthropic",
                "claude-sonnet",
                Some("high"),
                Some(usage(500.0, 100.0, 0.0, 1_000.0, 0.0)),
                0.012,
            ),
            assistant("a3", day1_late as f64, "openai", "gpt-5", None, None, 0.0),
            user("u2", (day2 + 1_000) as f64),
            assistant(
                "a4",
                (day2 + 2_000) as f64,
                "openai",
                "gpt-5",
                None,
                Some(usage(2_000.0, 300.0, 100.0, 500.0, 100.0)),
                0.021,
            ),
        ]
    }

    #[test]
    fn fixture_messages_produce_exact_totals() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.sqlite");
        let mut store = UsageStore::open(&path).unwrap();
        let messages = fixture_messages();
        let sync_meta = meta("s1", "proj-a", 1_780_000_000_000);
        store.sync_session(&sync_meta, &messages).unwrap();
        let rows = store.rollup().unwrap();

        let day1 = day_key(local_date_ms(2026, 3, 10, 12, 0));
        let day2 = day_key(local_date_ms(2026, 3, 11, 12, 0));
        assert_eq!(rows.len(), 3);

        let sonnet = rows
            .iter()
            .find(|row| row.day == day1 && row.model == "claude-sonnet")
            .expect("sonnet row");
        assert_eq!(sonnet.provider, "anthropic");
        assert_eq!(sonnet.variant, "high");
        assert_eq!(sonnet.project_key, "proj-a");
        assert_eq!(sonnet.server_key, "local");
        assert_eq!(sonnet.sessions, 1);
        assert_eq!(sonnet.prompts, 1);
        assert_eq!(sonnet.steps, 2);
        assert_eq!(sonnet.input, 1_500);
        assert_eq!(sonnet.output, 300);
        assert_eq!(sonnet.reasoning, 50);
        assert_eq!(sonnet.cache_read, 4_000);
        assert_eq!(sonnet.cache_write, 400);
        assert!((sonnet.cost - 0.057).abs() < 1e-9);

        let late_gpt = rows
            .iter()
            .find(|row| row.day == day1 && row.model == "gpt-5")
            .expect("late gpt row");
        assert_eq!(late_gpt.steps, 1);
        assert_eq!(late_gpt.tokens(), 0);
        assert_eq!(late_gpt.cost, 0.0);
        assert_eq!(late_gpt.sessions, 0);

        let day2_gpt = rows
            .iter()
            .find(|row| row.day == day2 && row.model == "gpt-5")
            .expect("day2 gpt row");
        assert_eq!(day2_gpt.prompts, 1);
        assert_eq!(day2_gpt.input, 2_000);
        assert_eq!(day2_gpt.output, 300);
        assert_eq!(day2_gpt.reasoning, 100);
        assert_eq!(day2_gpt.cache_read, 500);
        assert_eq!(day2_gpt.cache_write, 100);
        assert_eq!(day2_gpt.sessions, 0);
        assert!((day2_gpt.cost - 0.021).abs() < 1e-9);

        // Project cursor tracks the newest synced session update.
        assert_eq!(store.project_cursor("proj-a"), Some(1_780_000_000_000));
        assert_eq!(store.session_updated("s1"), Some(1_780_000_000_000));
    }

    #[test]
    fn day_keys_follow_local_midnight() {
        let before = local_date_ms(2026, 3, 10, 23, 59);
        let after = local_date_ms(2026, 3, 11, 0, 1);
        assert_eq!(day_key(before), "2026-03-10");
        assert_eq!(day_key(after), "2026-03-11");
    }

    #[test]
    fn resync_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = UsageStore::open(&dir.path().join("usage.sqlite")).unwrap();
        let messages = fixture_messages();
        let sync_meta = meta("s1", "proj-a", 1_780_000_000_000);
        store.sync_session(&sync_meta, &messages).unwrap();
        let first = store.rollup().unwrap();
        for _ in 0..3 {
            store.sync_session(&sync_meta, &messages).unwrap();
        }
        // Even with a newer session timestamp, unchanged messages add nothing.
        let mut newer = sync_meta.clone();
        newer.updated_ms += 60_000;
        store.sync_session(&newer, &messages).unwrap();
        let second = store.rollup().unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn incremental_growth_only_adds_the_delta() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = UsageStore::open(&dir.path().join("usage.sqlite")).unwrap();
        let day = local_date_ms(2026, 4, 1, 9, 0) as f64;
        let first = vec![
            user("u1", day),
            assistant(
                "a1",
                day + 1_000.0,
                "anthropic",
                "claude",
                None,
                Some(usage(100.0, 10.0, 0.0, 0.0, 0.0)),
                0.01,
            ),
        ];
        store
            .sync_session(&meta("s1", "proj-a", 100), &first)
            .unwrap();
        let mut extended = first.clone();
        extended.push(user("u2", day + 5_000.0));
        extended.push(assistant(
            "a2",
            day + 6_000.0,
            "anthropic",
            "claude",
            None,
            Some(usage(50.0, 5.0, 0.0, 20.0, 0.0)),
            0.005,
        ));
        store
            .sync_session(&meta("s1", "proj-a", 200), &extended)
            .unwrap();
        let rows = store.rollup().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].sessions, 1);
        assert_eq!(rows[0].prompts, 2);
        assert_eq!(rows[0].steps, 2);
        assert_eq!(rows[0].input, 150);
        assert_eq!(rows[0].output, 15);
        assert_eq!(rows[0].cache_read, 20);
        assert!((rows[0].cost - 0.015).abs() < 1e-9);
    }

    #[test]
    fn deleting_a_session_does_not_change_rollup_totals() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = UsageStore::open(&dir.path().join("usage.sqlite")).unwrap();
        let messages = fixture_messages();
        store
            .sync_session(&meta("keep", "proj-a", 1_780_000_000_000), &messages)
            .unwrap();
        store
            .sync_session(&meta("gone", "proj-b", 1_780_000_100_000), &messages)
            .unwrap();
        let before = store.rollup().unwrap();
        assert_eq!(before.iter().map(|row| row.sessions).sum::<i64>(), 2);

        store.remove_session("gone").unwrap();
        let after_delete = store.rollup().unwrap();
        assert_eq!(before, after_delete);
        assert_eq!(store.session_updated("gone"), None);

        // Re-syncing the same session id afterwards stays grow-only against
        // the kept baselines and never subtracts from existing totals.
        store
            .sync_session(&meta("gone", "proj-b", 1_780_000_200_000), &messages)
            .unwrap();
        let after_resync = store.rollup().unwrap();
        assert_eq!(before, after_resync);
    }

    #[test]
    fn stale_sync_with_older_updated_timestamp_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = UsageStore::open(&dir.path().join("usage.sqlite")).unwrap();
        let day = local_date_ms(2026, 4, 2, 9, 0) as f64;
        let messages = vec![
            user("u1", day),
            assistant(
                "a1",
                day + 1_000.0,
                "p",
                "m",
                None,
                Some(usage(10.0, 1.0, 0.0, 0.0, 0.0)),
                0.0,
            ),
        ];
        store
            .sync_session(&meta("s1", "proj-a", 500), &messages)
            .unwrap();
        store.sync_session(&meta("s1", "proj-a", 400), &[]).unwrap();
        assert_eq!(store.session_updated("s1"), Some(500));
        assert_eq!(store.rollup().unwrap()[0].steps, 1);
    }

    #[test]
    fn missing_tokens_and_model_are_handled_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = UsageStore::open(&dir.path().join("usage.sqlite")).unwrap();
        let day = local_date_ms(2026, 4, 3, 9, 0) as f64;
        let messages = vec![
            Message::Assistant(Box::new(AssistantMessage {
                id: "a1".into(),
                time: MessageTime {
                    created: day,
                    ..MessageTime::default()
                },
                agent: None,
                model: None,
                content: Vec::new(),
                snapshot: None,
                finish: None,
                raw_finish: None,
                cost: f64::NAN,
                tokens: None,
                error: None,
                retry: None,
            })),
            Message::Assistant(Box::new(AssistantMessage {
                id: "a2".into(),
                time: MessageTime {
                    created: 0.0,
                    ..MessageTime::default()
                },
                agent: None,
                model: None,
                content: Vec::new(),
                snapshot: None,
                finish: None,
                raw_finish: None,
                cost: 0.0,
                tokens: None,
                error: None,
                retry: None,
            })),
        ];
        store
            .sync_session(&meta("s1", "proj-a", 1), &messages)
            .unwrap();
        let rows = store.rollup().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].provider, "unknown");
        assert_eq!(rows[0].model, "unknown");
        assert_eq!(rows[0].steps, 1);
        assert_eq!(rows[0].sessions, 1);
        assert_eq!(rows[0].cost, 0.0);
        assert_eq!(rows[0].tokens(), 0);
    }

    #[test]
    fn reset_clears_everything() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = UsageStore::open(&dir.path().join("usage.sqlite")).unwrap();
        store
            .sync_session(
                &meta("s1", "proj-a", 1_780_000_000_000),
                &fixture_messages(),
            )
            .unwrap();
        assert!(!store.rollup().unwrap().is_empty());
        store.reset().unwrap();
        assert!(store.rollup().unwrap().is_empty());
        assert_eq!(store.session_updated("s1"), None);
        assert_eq!(store.project_cursor("proj-a"), None);
    }

    #[test]
    fn corrupt_store_is_quarantined_and_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.sqlite");
        std::fs::write(&path, b"definitely not sqlite").unwrap();
        let store = UsageStore::open(&path).unwrap();
        assert!(store.rollup().unwrap().is_empty());
        let quarantined = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("usage.corrupt-")
            });
        assert!(quarantined);
    }

    fn row(
        day: &str,
        provider: &str,
        model: &str,
        input: i64,
        output: i64,
        read: i64,
        cost: f64,
    ) -> UsageRow {
        UsageRow {
            day: day.into(),
            server_key: "local".into(),
            project_key: "proj".into(),
            provider: provider.into(),
            model: model.into(),
            variant: String::new(),
            sessions: 1,
            prompts: 2,
            steps: 3,
            input,
            output,
            reasoning: 0,
            cache_read: read,
            cache_write: 0,
            cost,
        }
    }

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn summarize_filters_by_range_and_aggregates_models() {
        let rows = vec![
            row("2026-03-01", "openai", "gpt-5", 1_000, 100, 0, 1.0),
            row("2026-03-20", "anthropic", "claude", 2_000, 200, 2_000, 2.0),
            row("2026-03-29", "anthropic", "claude", 1_000, 100, 1_000, 1.0),
        ];
        let today = date(2026, 3, 31);
        let all = summarize(&rows, UsageRange::All, today);
        assert_eq!(all.sessions, 3);
        assert_eq!(all.prompts, 6);
        assert_eq!(all.steps, 9);
        assert_eq!(all.input, 4_000);
        assert_eq!(all.output, 400);
        assert_eq!(all.cache_read, 3_000);
        assert!((all.cost - 4.0).abs() < 1e-9);
        assert_eq!(all.active_days, 3);
        assert_eq!(all.daily.len(), 31);
        assert_eq!(all.daily[0].day, "2026-03-01");
        assert_eq!(all.daily[30].day, "2026-03-31");
        assert_eq!(all.daily.iter().filter(|day| day.tokens == 0).count(), 28);
        assert_eq!(all.models.len(), 2);
        assert_eq!(all.models[0].key(), "anthropic/claude");
        assert_eq!(all.models[0].input, 3_000);
        assert_eq!(all.models[1].key(), "openai/gpt-5");

        let week = summarize(&rows, UsageRange::Days7, today);
        assert_eq!(week.sessions, 1);
        assert_eq!(week.input, 1_000);
        assert_eq!(week.daily.len(), 7);
        assert!(
            week.daily
                .iter()
                .any(|day| day.day == "2026-03-25" && day.tokens == 0)
        );

        let month = summarize(&rows, UsageRange::Days30, today);
        assert_eq!(month.sessions, 2);
        assert_eq!(month.input, 3_000);

        let ninety = summarize(&rows, UsageRange::Days90, today);
        assert_eq!(ninety.sessions, 3);
        assert_eq!(ninety.daily.len(), 90);
    }

    #[test]
    fn efficiency_metrics_are_computed_from_totals() {
        let rows = vec![
            row("2026-03-20", "anthropic", "claude", 2_000, 500, 6_000, 3.0),
            row("2026-03-21", "anthropic", "claude", 1_000, 500, 0, 1.0),
        ];
        let summary = summarize(&rows, UsageRange::All, date(2026, 3, 31));
        assert_eq!(summary.tokens(), 10_000);
        assert_eq!(summary.sessions, 2);
        // cache hit = cache_read / (input + cache_read + cache_write)
        let hit = summary.cache_hit_percent().unwrap();
        assert!((hit - (6_000.0 / 9_000.0 * 100.0)).abs() < 1e-9);
        assert!((summary.cost_per_session().unwrap() - 2.0).abs() < 1e-9);
        assert!((summary.tokens_per_session().unwrap() - 5_000.0).abs() < 1e-9);
        assert!((summary.cost_per_million_tokens().unwrap() - 400.0).abs() < 1e-9);

        let empty = UsageSummary::default();
        assert!(empty.is_empty());
        assert_eq!(empty.cache_hit_percent(), None);
        assert_eq!(empty.cost_per_session(), None);
        assert_eq!(empty.tokens_per_session(), None);
        assert_eq!(empty.cost_per_million_tokens(), None);
    }

    #[test]
    fn csv_export_matches_documented_columns_and_range() {
        let rows = vec![
            UsageRow {
                project_key: "team, \"alpha\"".into(),
                ..row("2026-02-01", "openai", "gpt-5", 10, 2, 0, 0.5)
            },
            row("2026-03-30", "anthropic", "claude", 1_000, 100, 500, 0.25),
        ];
        let today = date(2026, 3, 31);
        let csv = export_csv(&rows, UsageRange::Days7, today);
        let mut lines = csv.lines();
        assert_eq!(lines.next().unwrap(), CSV_COLUMNS.join(","));
        assert_eq!(
            lines.next().unwrap(),
            "2026-03-30,proj,local,anthropic,claude,,1,2,3,1000,100,0,500,0,0.250000"
        );
        assert!(lines.next().is_none());

        let all = export_csv(&rows, UsageRange::All, today);
        let lines: Vec<&str> = all.lines().collect();
        assert_eq!(lines.len(), 3);
        // Sorted by day, then project/provider/model.
        assert!(lines[1].starts_with("2026-02-01,\"team, \"\"alpha\"\"\",local,openai"));
        assert!(lines[2].starts_with("2026-03-30,proj,local,anthropic"));
        assert!(export_csv(&[], UsageRange::Days30, today).lines().count() == 1);
    }

    #[test]
    fn csv_export_escapes_commas_and_quotes() {
        let rows = vec![UsageRow {
            project_key: "team, \"alpha\"".into(),
            ..row("2026-03-30", "openai", "gpt-5", 10, 2, 0, 0.5)
        }];
        let csv = export_csv(&rows, UsageRange::All, date(2026, 3, 31));
        assert!(csv.contains("\"team, \"\"alpha\"\"\""));
        // Header plus exactly one data line even though the field has commas.
        assert_eq!(csv.lines().count(), 2);
    }

    #[test]
    fn range_start_days_and_labels() {
        let today = date(2026, 3, 31);
        assert_eq!(UsageRange::Days7.start_day(today).unwrap(), "2026-03-25");
        assert_eq!(UsageRange::Days30.start_day(today).unwrap(), "2026-03-02");
        assert_eq!(UsageRange::Days90.start_day(today).unwrap(), "2026-01-01");
        assert_eq!(UsageRange::All.start_day(today), None);
        let labels: Vec<&str> = UsageRange::ALL.iter().map(|range| range.label()).collect();
        assert_eq!(labels, ["7d", "30d", "90d", "All"]);
    }

    #[test]
    fn cost_threshold_validation_and_classification() {
        assert!(validate_cost_thresholds(None, None).is_ok());
        assert!(validate_cost_thresholds(Some(2.0), Some(10.0)).is_ok());
        assert!(validate_cost_thresholds(Some(5.0), Some(5.0)).is_err());
        assert!(validate_cost_thresholds(Some(6.0), Some(5.0)).is_err());
        assert!(validate_cost_thresholds(Some(1.0), None).is_err());
        assert!(validate_cost_thresholds(None, Some(10.0)).is_err());
        assert!(validate_cost_thresholds(Some(-1.0), Some(10.0)).is_err());
        assert!(validate_cost_thresholds(Some(1.0), Some(f64::INFINITY)).is_err());

        assert_eq!(classify_cost(0.0, Some(2.0), Some(10.0)), CostLevel::Normal);
        assert_eq!(
            classify_cost(1.99, Some(2.0), Some(10.0)),
            CostLevel::Normal
        );
        assert_eq!(classify_cost(2.0, Some(2.0), Some(10.0)), CostLevel::Yellow);
        assert_eq!(
            classify_cost(9.99, Some(2.0), Some(10.0)),
            CostLevel::Yellow
        );
        assert_eq!(classify_cost(10.0, Some(2.0), Some(10.0)), CostLevel::Red);
        assert_eq!(classify_cost(50.0, Some(2.0), Some(10.0)), CostLevel::Red);
        // Unset or invalid thresholds never warn.
        assert_eq!(classify_cost(50.0, None, None), CostLevel::Normal);
        assert_eq!(
            classify_cost(50.0, Some(20.0), Some(10.0)),
            CostLevel::Normal
        );
        assert_eq!(
            classify_cost(f64::NAN, Some(2.0), Some(10.0)),
            CostLevel::Normal
        );
        assert_eq!(CostLevel::Yellow.label(), "Cost warning");
        assert_eq!(CostLevel::Red.label(), "Cost high");
        assert_eq!(CostLevel::Normal.label(), "");
    }

    #[test]
    fn json_fixture_roundtrip_deserializes_and_syncs() {
        // Mirrors the wire shape of assistant message metadata.
        let day = local_date_ms(2026, 5, 1, 12, 0) as f64;
        let payload = json!([
            {
                "type": "user",
                "id": "u1",
                "time": { "created": day },
                "text": "hi"
            },
            {
                "type": "assistant",
                "id": "a1",
                "time": { "created": day + 500.0 },
                "model": { "id": "claude-sonnet", "providerID": "anthropic", "variant": "low" },
                "cost": 0.003,
                "tokens": {
                    "input": 120.0,
                    "output": 30.0,
                    "reasoning": 0.0,
                    "cache": { "read": 800.0, "write": 10.0 }
                },
                "content": []
            }
        ]);
        let messages: Vec<Message> = serde_json::from_value(payload).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut store = UsageStore::open(&dir.path().join("usage.sqlite")).unwrap();
        store
            .sync_session(&meta("s-json", "proj-json", 1_780_000_000_000), &messages)
            .unwrap();
        let rows = store.rollup().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].sessions, 1);
        assert_eq!(rows[0].prompts, 1);
        assert_eq!(rows[0].steps, 1);
        assert_eq!(rows[0].input, 120);
        assert_eq!(rows[0].output, 30);
        assert_eq!(rows[0].cache_read, 800);
        assert_eq!(rows[0].cache_write, 10);
        assert_eq!(rows[0].variant, "low");
        assert!((rows[0].cost - 0.003).abs() < 1e-9);
    }
}
