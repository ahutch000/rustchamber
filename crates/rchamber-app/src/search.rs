//! Local message search index and content-search primitives.
//!
//! The index is a rebuildable cache stored in `search.sqlite` under the
//! RustChamber config folder (honoring `RCHAMBER_CONFIG_DIR`). It is written
//! with private permissions, never sealed by the vault, and never included in
//! export bundles. Losing or corrupting the file only costs a rebuild.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rchamber_api::models::{Message, Part};
use rusqlite::{Connection, OptionalExtension, params};

use crate::connections::config_dir;

/// Schema version stored in the `meta` table.
pub const SEARCH_SCHEMA_VERSION: i64 = 1;
const FTS_TRIGRAM_MIN_CHARS: usize = 3;
const SEARCH_CANDIDATE_MULTIPLIER: usize = 12;
const DEFAULT_SEARCH_LIMIT: usize = 50;

/// Which messages a palette search may return.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchScope {
    /// User prompts and agent replies (text and reasoning).
    #[default]
    All,
    /// Only user prompts.
    MyMessages,
    /// Only agent text replies.
    AgentReplies,
    /// Only agent reasoning blocks.
    Reasoning,
}

impl SearchScope {
    pub fn label(self) -> &'static str {
        match self {
            SearchScope::All => "Titles + messages",
            SearchScope::MyMessages => "My messages",
            SearchScope::AgentReplies => "Agent replies",
            SearchScope::Reasoning => "Reasoning",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            SearchScope::All => "Message text and reasoning from every session",
            SearchScope::MyMessages => "Prompts you sent",
            SearchScope::AgentReplies => "Answers written by the agent",
            SearchScope::Reasoning => "Agent reasoning blocks",
        }
    }
}

/// One message prepared for indexing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedMessage {
    pub id: String,
    pub role: String,
    pub created_at: i64,
    pub text: String,
    pub reasoning: String,
}

/// Session metadata stored next to its messages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexedSession {
    pub id: String,
    pub server_key: String,
    pub title: String,
    pub project: String,
    pub archived: bool,
    pub updated_at: i64,
}

/// A search hit returned to the palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub message_id: String,
    pub session_id: String,
    pub session_title: String,
    pub project: String,
    pub role: String,
    pub created_at: i64,
    pub snippet: String,
    pub archived: bool,
    pub matched_reasoning: bool,
}

/// Counts and size of the local index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchIndexStatus {
    /// Sessions currently indexed.
    pub sessions: usize,
    /// Messages currently indexed.
    pub messages: usize,
    /// Size of `search.sqlite` in bytes.
    pub size_bytes: u64,
    /// A background indexing pass is running.
    pub indexing: bool,
    /// Sessions finished in the current pass.
    pub done: usize,
    /// Sessions planned in the current pass.
    pub total: usize,
    /// Last indexing error, if any.
    pub error: Option<String>,
}

/// Path of the search index in the config folder.
pub fn default_search_path() -> Option<PathBuf> {
    Some(config_dir()?.join("search.sqlite"))
}

/// Converts API messages into index rows. Only user prompts and agent text
/// (plus reasoning) are indexed; tool calls and synthetic notices stay out.
pub fn extract_indexed_messages(messages: &[Message]) -> Vec<IndexedMessage> {
    let mut out = Vec::new();
    for message in messages {
        match message {
            Message::User(user) => {
                let text = user.text.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                out.push(IndexedMessage {
                    id: user.id.clone(),
                    role: "user".into(),
                    created_at: user.time.created.round() as i64,
                    text,
                    reasoning: String::new(),
                });
            }
            Message::Assistant(assistant) => {
                let mut text = String::new();
                let mut reasoning = String::new();
                for part in &assistant.content {
                    match part {
                        Part::Text(part) => push_text_block(&mut text, &part.text),
                        Part::Reasoning(part) => push_text_block(&mut reasoning, &part.text),
                        _ => {}
                    }
                }
                if text.is_empty() && reasoning.is_empty() {
                    continue;
                }
                out.push(IndexedMessage {
                    id: assistant.id.clone(),
                    role: "assistant".into(),
                    created_at: assistant.time.created.round() as i64,
                    text,
                    reasoning,
                });
            }
            _ => {}
        }
    }
    out
}

fn push_text_block(out: &mut String, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(trimmed);
}

/// SQLite-backed message index. Callers run it on blocking worker threads.
pub struct SearchStore {
    conn: Connection,
    path: PathBuf,
    tokenizer: String,
}

impl SearchStore {
    /// Opens (creating if needed) the index at `path`. A corrupt or incompatible
    /// file is quarantined as `search.corrupt-<stamp>.sqlite` and replaced with
    /// an empty store.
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
                let quarantine = path.with_file_name(format!("search.corrupt-{stamp}.sqlite"));
                std::fs::rename(path, &quarantine).map_err(|error| {
                    format!(
                        "the search index is unreadable ({first_error}) and could not be moved aside: {error}"
                    )
                })?;
                remove_sidecars(path);
                Self::try_open(path).map_err(|error| {
                    format!("could not rebuild the search index after quarantine: {error}")
                })
            }
        }
    }

    /// Opens the index in the config folder.
    pub fn open_default() -> Result<Self, String> {
        let path = default_search_path()
            .ok_or_else(|| "no configuration folder is available on this system".to_string())?;
        Self::open(&path)
    }

    fn try_open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|error| error.to_string())?;
        let _ = conn.busy_timeout(Duration::from_millis(4_000));
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA recursive_triggers = ON; PRAGMA foreign_keys = ON;",
        )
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
            tokenizer: String::new(),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&mut self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE IF NOT EXISTS sessions(
                     id TEXT PRIMARY KEY,
                     server_key TEXT NOT NULL DEFAULT '',
                     title TEXT NOT NULL DEFAULT '',
                     project TEXT NOT NULL DEFAULT '',
                     archived INTEGER NOT NULL DEFAULT 0,
                     updated_at INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE IF NOT EXISTS messages(
                     seq INTEGER PRIMARY KEY AUTOINCREMENT,
                     id TEXT NOT NULL UNIQUE,
                     session_id TEXT NOT NULL,
                     role TEXT NOT NULL,
                     created_at INTEGER NOT NULL DEFAULT 0,
                     text TEXT NOT NULL DEFAULT '',
                     reasoning TEXT NOT NULL DEFAULT ''
                 );
                 CREATE INDEX IF NOT EXISTS messages_session_id ON messages(session_id);
                 CREATE INDEX IF NOT EXISTS messages_created_at ON messages(created_at);",
            )
            .map_err(|error| error.to_string())?;

        let stored_version = self.meta("schema_version")?;
        if let Some(version) = stored_version
            .as_deref()
            .and_then(|v| v.parse::<i64>().ok())
            && version > SEARCH_SCHEMA_VERSION
        {
            return Err(format!(
                "index schema version {version} is newer than this app supports"
            ));
        }

        let existing_fts: Option<String> = self
            .conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'messages_fts'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        let tokenizer = self.meta("tokenizer")?;
        if existing_fts.is_none() || tokenizer.is_none() {
            let tokenizer = match existing_fts {
                Some(_) => "unicode61".to_string(),
                None => self.create_fts()?,
            };
            self.set_meta("tokenizer", &tokenizer)?;
            self.tokenizer = tokenizer;
        } else {
            self.tokenizer = tokenizer.unwrap_or_default();
        }
        self.conn
            .execute_batch(
                "CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
                     INSERT INTO messages_fts(rowid, text, reasoning) VALUES (new.seq, new.text, new.reasoning);
                 END;
                 CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
                     INSERT INTO messages_fts(messages_fts, rowid, text, reasoning) VALUES ('delete', old.seq, old.text, old.reasoning);
                 END;
                 CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE ON messages BEGIN
                     INSERT INTO messages_fts(messages_fts, rowid, text, reasoning) VALUES ('delete', old.seq, old.text, old.reasoning);
                     INSERT INTO messages_fts(rowid, text, reasoning) VALUES (new.seq, new.text, new.reasoning);
                 END;",
            )
            .map_err(|error| error.to_string())?;
        self.set_meta("schema_version", &SEARCH_SCHEMA_VERSION.to_string())?;
        if self.meta("fts_counts_ready")?.is_none() {
            // Rebuild the external-content index once so a partially written
            // file or a schema upgrade cannot leave stale rows behind.
            self.conn
                .execute(
                    "INSERT INTO messages_fts(messages_fts) VALUES ('rebuild')",
                    [],
                )
                .map_err(|error| error.to_string())?;
            self.set_meta("fts_counts_ready", "1")?;
        }
        Ok(())
    }

    /// Creates the FTS5 table, preferring the trigram tokenizer (substring
    /// matching) and falling back to `unicode61` when unavailable.
    fn create_fts(&self) -> Result<String, String> {
        let body = "CREATE VIRTUAL TABLE messages_fts USING fts5(text, reasoning, content='messages', content_rowid='seq', tokenize='TRIGRAM_TOKEN');";
        for tokenizer in ["trigram", "unicode61"] {
            let statement = body.replace("TRIGRAM_TOKEN", tokenizer);
            let result = (|| -> Result<(), String> {
                self.conn
                    .execute_batch("SAVEPOINT create_fts")
                    .map_err(|e| e.to_string())?;
                match self.conn.execute_batch(&statement) {
                    Ok(()) => {
                        self.conn
                            .execute_batch("RELEASE create_fts")
                            .map_err(|e| e.to_string())?;
                        Ok(())
                    }
                    Err(error) => {
                        let _ = self
                            .conn
                            .execute_batch("ROLLBACK TO create_fts; RELEASE create_fts;");
                        Err(error.to_string())
                    }
                }
            })();
            if result.is_ok() {
                return Ok(tokenizer.to_string());
            }
        }
        Err("FTS5 is not available in this SQLite build".into())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn tokenizer(&self) -> &str {
        &self.tokenizer
    }

    fn meta(&self, key: &str) -> Result<Option<String>, String> {
        self.conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Inserts or updates session metadata and its indexed messages.
    pub fn replace_session(
        &mut self,
        session: &IndexedSession,
        messages: &[IndexedMessage],
    ) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(|error| error.to_string())?;
        tx.execute(
            "INSERT INTO sessions(id, server_key, title, project, archived, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                 server_key = excluded.server_key,
                 title = excluded.title,
                 project = excluded.project,
                 archived = excluded.archived,
                 updated_at = excluded.updated_at",
            params![
                session.id,
                session.server_key,
                session.title,
                session.project,
                i64::from(session.archived),
                session.updated_at
            ],
        )
        .map_err(|error| error.to_string())?;
        tx.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session.id],
        )
        .map_err(|error| error.to_string())?;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO messages(id, session_id, role, created_at, text, reasoning)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(id) DO UPDATE SET
                         session_id = excluded.session_id,
                         role = excluded.role,
                         created_at = excluded.created_at,
                         text = excluded.text,
                         reasoning = excluded.reasoning",
                )
                .map_err(|error| error.to_string())?;
            for message in messages {
                insert
                    .execute(params![
                        message.id,
                        session.id,
                        message.role,
                        message.created_at,
                        message.text,
                        message.reasoning
                    ])
                    .map_err(|error| error.to_string())?;
            }
        }
        tx.commit().map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Inserts or updates just the session metadata (no message changes).
    pub fn upsert_session(&self, session: &IndexedSession) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO sessions(id, server_key, title, project, archived, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                     server_key = excluded.server_key,
                     title = excluded.title,
                     project = excluded.project,
                     archived = excluded.archived,
                     updated_at = excluded.updated_at",
                params![
                    session.id,
                    session.server_key,
                    session.title,
                    session.project,
                    i64::from(session.archived),
                    session.updated_at
                ],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Removes a session and all of its indexed messages.
    pub fn delete_session(&mut self, session_id: &str) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(|error| error.to_string())?;
        tx.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )
        .map_err(|error| error.to_string())?;
        tx.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])
            .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Removes indexed messages whose id belongs to a session but is no longer
    /// returned by the server (handled by [`Self::replace_session`]).
    pub fn delete_message(&mut self, message_id: &str) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM messages WHERE id = ?1", params![message_id])
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Removes every session and message row.
    pub fn clear(&mut self) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(|error| error.to_string())?;
        tx.execute("DELETE FROM messages", [])
            .map_err(|error| error.to_string())?;
        tx.execute("DELETE FROM sessions", [])
            .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Counts and on-disk size.
    pub fn stats(&self) -> Result<SearchIndexStatus, String> {
        let sessions: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        let messages: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        let mut size_bytes = std::fs::metadata(&self.path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        // Include the write-ahead log so the number reflects what is on disk.
        for suffix in ["-wal", "-shm"] {
            let sidecar = sidecar_path(&self.path, suffix);
            size_bytes += std::fs::metadata(sidecar)
                .map(|metadata| metadata.len())
                .unwrap_or(0);
        }
        Ok(SearchIndexStatus {
            sessions: sessions.max(0) as usize,
            messages: messages.max(0) as usize,
            size_bytes,
            ..SearchIndexStatus::default()
        })
    }

    /// Searches indexed messages. Returns hits newest first, capped at `limit`.
    pub fn search(
        &self,
        query: &str,
        scope: SearchScope,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        let needle = query.trim();
        if needle.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let limit = limit.min(200);
        let use_fts = (self.tokenizer == "trigram"
            && needle.chars().count() >= FTS_TRIGRAM_MIN_CHARS)
            || (self.tokenizer == "unicode61" && !needle.is_empty());
        let role_clause = match scope {
            SearchScope::All => "",
            SearchScope::MyMessages => " AND m.role = 'user'",
            SearchScope::AgentReplies | SearchScope::Reasoning => " AND m.role = 'assistant'",
        };
        let fetch_limit = (limit * SEARCH_CANDIDATE_MULTIPLIER).max(limit) as i64;
        let mut hits = Vec::new();
        if use_fts {
            let expression = if self.tokenizer == "trigram" {
                format!("\"{}\"", needle.replace('"', "\"\""))
            } else {
                needle
                    .split_whitespace()
                    .filter(|token| !token.is_empty())
                    .map(|token| format!("\"{}\"*", token.replace('"', "\"\"")))
                    .collect::<Vec<_>>()
                    .join(" AND ")
            };
            let sql = format!(
                "SELECT m.id, m.session_id, m.role, m.created_at, m.text, m.reasoning,
                        COALESCE(s.title, ''), COALESCE(s.project, ''), COALESCE(s.archived, 0)
                 FROM messages_fts
                 JOIN messages m ON m.seq = messages_fts.rowid
                 LEFT JOIN sessions s ON s.id = m.session_id
                 WHERE messages_fts MATCH ?1{role_clause}
                 ORDER BY m.created_at DESC, m.seq DESC
                 LIMIT ?2"
            );
            let mut statement = self.conn.prepare(&sql).map_err(|error| error.to_string())?;
            let rows = statement
                .query_map(params![expression, fetch_limit], map_hit_row)
                .map_err(|error| error.to_string())?;
            for row in rows {
                let hit = row.map_err(|error| error.to_string())?;
                if let Some(hit) = finalize_hit(hit, needle, scope, limit, &hits) {
                    hits.push(hit);
                }
                if hits.len() >= limit {
                    break;
                }
            }
        } else {
            let pattern = format!("%{}%", escape_like(needle));
            let sql = format!(
                "SELECT m.id, m.session_id, m.role, m.created_at, m.text, m.reasoning,
                        COALESCE(s.title, ''), COALESCE(s.project, ''), COALESCE(s.archived, 0)
                 FROM messages m
                 LEFT JOIN sessions s ON s.id = m.session_id
                 WHERE (m.text LIKE ?1 ESCAPE '\\' OR m.reasoning LIKE ?1 ESCAPE '\\'){role_clause}
                 ORDER BY m.created_at DESC, m.seq DESC
                 LIMIT ?2"
            );
            let mut statement = self.conn.prepare(&sql).map_err(|error| error.to_string())?;
            let rows = statement
                .query_map(params![pattern, fetch_limit], map_hit_row)
                .map_err(|error| error.to_string())?;
            for row in rows {
                let hit = row.map_err(|error| error.to_string())?;
                if let Some(hit) = finalize_hit(hit, needle, scope, limit, &hits) {
                    hits.push(hit);
                }
                if hits.len() >= limit {
                    break;
                }
            }
        }
        Ok(hits)
    }
}

struct RawHit {
    message_id: String,
    session_id: String,
    role: String,
    created_at: i64,
    text: String,
    reasoning: String,
    session_title: String,
    project: String,
    archived: bool,
}

fn map_hit_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawHit> {
    Ok(RawHit {
        message_id: row.get(0)?,
        session_id: row.get(1)?,
        role: row.get(2)?,
        created_at: row.get(3)?,
        text: row.get(4)?,
        reasoning: row.get(5)?,
        session_title: row.get(6)?,
        project: row.get(7)?,
        archived: row.get::<_, i64>(8)? != 0,
    })
}

/// Applies the scope's text/reasoning filter and builds the snippet. Returns
/// `None` when the candidate does not belong to the requested scope.
fn finalize_hit(
    raw: RawHit,
    needle: &str,
    scope: SearchScope,
    limit: usize,
    existing: &[SearchHit],
) -> Option<SearchHit> {
    let in_text = contains_ignore_case(&raw.text, needle);
    let in_reasoning = contains_ignore_case(&raw.reasoning, needle);
    let (include, matched_reasoning, snippet_source) = match scope {
        SearchScope::Reasoning => (in_reasoning, true, &raw.reasoning),
        SearchScope::AgentReplies => (in_text, false, &raw.text),
        SearchScope::MyMessages => (in_text || in_reasoning, !in_text, &raw.text),
        SearchScope::All => {
            if in_text {
                (true, false, &raw.text)
            } else if in_reasoning {
                (true, true, &raw.reasoning)
            } else {
                (false, false, &raw.text)
            }
        }
    };
    if !include || existing.len() >= limit {
        return None;
    }
    let mut snippet = snippet_around(snippet_source, needle, 120);
    if matched_reasoning && scope != SearchScope::Reasoning {
        snippet = format!("Reasoning: {snippet}");
    }
    Some(SearchHit {
        message_id: raw.message_id,
        session_id: raw.session_id,
        session_title: raw.session_title,
        project: raw.project,
        role: raw.role,
        created_at: raw.created_at,
        snippet,
        archived: raw.archived,
        matched_reasoning,
    })
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hay: Vec<char> = haystack.to_lowercase().chars().collect();
    let needle_chars: Vec<char> = needle.to_lowercase().chars().collect();
    if needle_chars.len() > hay.len() {
        return false;
    }
    hay.windows(needle_chars.len())
        .any(|window| window == needle_chars.as_slice())
}

/// One-line excerpt around the first match of `query`, capped at `max_chars`
/// characters. Whitespace is collapsed so snippets stay on one line.
pub fn snippet_around(text: &str, query: &str, max_chars: usize) -> String {
    let clean: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    if clean.is_empty() || max_chars == 0 {
        return String::new();
    }
    let lower: Vec<char> = clean
        .iter()
        .collect::<String>()
        .to_lowercase()
        .chars()
        .collect();
    let needle: Vec<char> = query.trim().to_lowercase().chars().collect();
    let matched = if needle.is_empty() || needle.len() > lower.len() {
        None
    } else {
        lower
            .windows(needle.len())
            .position(|window| window == needle.as_slice())
    };
    let (start, end, has_prefix, has_suffix) = match matched {
        Some(position) => {
            let lead = max_chars / 3;
            let start = position.saturating_sub(lead);
            let end = (start + max_chars).min(clean.len());
            (start, end, start > 0, end < clean.len())
        }
        None => (
            0,
            clean.len().min(max_chars),
            false,
            clean.len() > max_chars,
        ),
    };
    let mut out = String::new();
    if has_prefix {
        out.push('…');
    }
    out.extend(clean[start..end].iter());
    if has_suffix {
        out.push('…');
    }
    out
}

fn escape_like(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(character, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    name.push_str(suffix);
    path.with_file_name(name)
}

fn remove_sidecars(path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(sidecar_path(path, suffix));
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

/// Opens the default index, counts rows, and returns its status.
pub fn status_at(path: &Path) -> Result<SearchIndexStatus, String> {
    let store = SearchStore::open(path)?;
    store.stats()
}

/// Clears the default index and returns its new status.
pub fn clear_at(path: &Path) -> Result<SearchIndexStatus, String> {
    let mut store = SearchStore::open(path)?;
    store.clear()?;
    store.stats()
}

/// Queries the default index for `query` under `scope`.
pub fn search_at(
    path: &Path,
    query: &str,
    scope: SearchScope,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let store = SearchStore::open(path)?;
    store.search(query, scope, limit)
}

/// Default palette search result cap.
pub const fn default_search_limit() -> usize {
    DEFAULT_SEARCH_LIMIT
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::{
        AssistantMessage, MessageTime, ReasoningPart, TextPart, UserMessage,
    };

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rchamber-search-{}-{}-{}",
            std::process::id(),
            name,
            unix_millis()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("search.sqlite")
    }

    fn session(id: &str, title: &str) -> IndexedSession {
        IndexedSession {
            id: id.into(),
            server_key: "local".into(),
            title: title.into(),
            project: "/work/app".into(),
            archived: false,
            updated_at: 1_000,
        }
    }

    fn message(id: &str, role: &str, created: i64, text: &str) -> IndexedMessage {
        IndexedMessage {
            id: id.into(),
            role: role.into(),
            created_at: created,
            text: text.into(),
            reasoning: String::new(),
        }
    }

    fn user_message(id: &str, text: &str) -> Message {
        Message::User(Box::new(UserMessage {
            id: id.into(),
            time: MessageTime {
                created: 10.0,
                streamed: None,
                completed: None,
            },
            text: text.into(),
            files: Vec::new(),
            agents: Vec::new(),
            skills: Vec::new(),
            metadata: None,
        }))
    }

    fn assistant_message(id: &str, text: &str, reasoning: &str) -> Message {
        let mut content = Vec::new();
        if !reasoning.is_empty() {
            content.push(Part::Reasoning(ReasoningPart {
                text: reasoning.into(),
                time: None,
                native: None,
            }));
        }
        if !text.is_empty() {
            content.push(Part::Text(TextPart {
                text: text.into(),
                native: None,
            }));
        }
        Message::Assistant(Box::new(AssistantMessage {
            id: id.into(),
            time: MessageTime {
                created: 20.0,
                streamed: None,
                completed: None,
            },
            agent: None,
            model: None,
            content,
            snapshot: None,
            finish: None,
            raw_finish: None,
            cost: 0.0,
            tokens: None,
            error: None,
            retry: None,
        }))
    }

    #[test]
    fn insert_update_delete_and_stats_round_trip() {
        let path = temp_path("crud");
        let mut store = SearchStore::open(&path).unwrap();
        assert_eq!(store.stats().unwrap().messages, 0);
        store
            .replace_session(
                &session("ses_a", "Deploy pipeline"),
                &[
                    message("msg_1", "user", 100, "How do I deploy the service?"),
                    message("msg_2", "assistant", 200, "Run the deploy script."),
                ],
            )
            .unwrap();
        assert_eq!(store.stats().unwrap().sessions, 1);
        assert_eq!(store.stats().unwrap().messages, 2);

        let hits = store.search("deploy", SearchScope::All, 10).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(
            hits.iter()
                .any(|hit| hit.session_title == "Deploy pipeline")
        );

        // Updating a session replaces its messages and keeps the index in sync.
        store
            .replace_session(
                &session("ses_a", "Deploy pipeline"),
                &[message("msg_1", "user", 100, "Ship the release instead")],
            )
            .unwrap();
        assert_eq!(store.stats().unwrap().messages, 1);
        assert!(
            store
                .search("deploy script", SearchScope::All, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.search("release", SearchScope::All, 10).unwrap().len(),
            1
        );

        // Deleting the session removes the rows.
        store.delete_session("ses_a").unwrap();
        assert_eq!(store.stats().unwrap().messages, 0);
        assert_eq!(store.stats().unwrap().sessions, 0);
        assert!(
            store
                .search("release", SearchScope::All, 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn trigram_or_fallback_matches_substrings_and_respects_scopes() {
        let path = temp_path("scopes");
        let mut store = SearchStore::open(&path).unwrap();
        assert!(matches!(store.tokenizer(), "trigram" | "unicode61"));
        let mut assistant = message(
            "msg_2",
            "assistant",
            200,
            "Refactor the palette search flow",
        );
        assistant.reasoning = "Need to inspect the fuzzy matcher internals".into();
        store
            .replace_session(
                &session("ses_a", "Work"),
                &[
                    message("msg_1", "user", 100, "Please refactor the palette search"),
                    assistant,
                ],
            )
            .unwrap();

        let all = store.search("refactor", SearchScope::All, 10).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].message_id, "msg_2");
        assert_eq!(all[1].message_id, "msg_1");

        let mine = store
            .search("refactor", SearchScope::MyMessages, 10)
            .unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].role, "user");

        let replies = store
            .search("refactor", SearchScope::AgentReplies, 10)
            .unwrap();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].role, "assistant");

        // Reasoning-only phrases are found only by the reasoning scope and All.
        let reasoning = store
            .search("fuzzy matcher", SearchScope::Reasoning, 10)
            .unwrap();
        assert_eq!(reasoning.len(), 1);
        assert!(reasoning[0].matched_reasoning);
        assert!(reasoning[0].snippet.contains("fuzzy matcher"));
        assert!(
            store
                .search("fuzzy matcher", SearchScope::AgentReplies, 10)
                .unwrap()
                .is_empty()
        );
        let all_reasoning = store.search("fuzzy matcher", SearchScope::All, 10).unwrap();
        assert_eq!(all_reasoning.len(), 1);
        assert!(all_reasoning[0].snippet.starts_with("Reasoning: "));

        // Substring in the middle of a word (trigram) and short queries (LIKE).
        assert!(
            !store
                .search("pal", SearchScope::All, 10)
                .unwrap()
                .is_empty()
        );
        assert!(!store.search("fl", SearchScope::All, 10).unwrap().is_empty());
        assert!(
            store
                .search("zzz-not-present", SearchScope::All, 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn repeated_indexing_is_idempotent() {
        let path = temp_path("idempotent");
        let mut store = SearchStore::open(&path).unwrap();
        let session = session("ses_a", "Work");
        let messages = vec![
            message("msg_1", "user", 100, "repeat this prompt"),
            message("msg_2", "assistant", 200, "repeat this answer"),
        ];
        for _ in 0..3 {
            store.replace_session(&session, &messages).unwrap();
        }
        assert_eq!(store.stats().unwrap().sessions, 1);
        assert_eq!(store.stats().unwrap().messages, 2);
        assert_eq!(
            store.search("repeat", SearchScope::All, 10).unwrap().len(),
            2
        );
    }

    #[test]
    fn archived_sessions_are_tagged_in_hits() {
        let path = temp_path("archived");
        let mut store = SearchStore::open(&path).unwrap();
        let mut archived = session("ses_old", "Old work");
        archived.archived = true;
        store
            .replace_session(
                &archived,
                &[message("msg_old", "user", 1, "remember the milk")],
            )
            .unwrap();
        let hits = store.search("milk", SearchScope::All, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].archived);
        assert_eq!(hits[0].session_title, "Old work");
    }

    #[test]
    fn corrupt_index_is_quarantined_and_rebuilt() {
        let path = temp_path("corrupt");
        std::fs::write(&path, b"this is not a sqlite database at all").unwrap();
        let store = SearchStore::open(&path).unwrap();
        assert_eq!(store.stats().unwrap().messages, 0);
        assert!(path.exists());
        let dir = path.parent().unwrap();
        let quarantined: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("search.corrupt-")
            })
            .collect();
        assert_eq!(quarantined.len(), 1, "the bad file should be preserved");
    }

    #[test]
    fn extracts_only_user_and_assistant_content() {
        let messages = vec![
            user_message("u1", "  hello world  "),
            assistant_message("a1", "answer text", "reasoning text"),
            assistant_message("a2", "", ""),
        ];
        let indexed = extract_indexed_messages(&messages);
        assert_eq!(indexed.len(), 2);
        assert_eq!(indexed[0].role, "user");
        assert_eq!(indexed[0].text, "hello world");
        assert_eq!(indexed[1].role, "assistant");
        assert_eq!(indexed[1].text, "answer text");
        assert_eq!(indexed[1].reasoning, "reasoning text");
        assert_eq!(indexed[1].created_at, 20);
    }

    #[test]
    fn snippets_center_on_the_match_and_collapse_whitespace() {
        let text = "first line\n\nsecond line with the needle inside it and more words after";
        let snippet = snippet_around(text, "needle", 30);
        assert!(snippet.contains("needle"));
        assert!(!snippet.contains('\n'));
        assert!(snippet.starts_with('…'));
        assert!(snippet.ends_with('…'));
        assert!(snippet.chars().count() <= 32);
        assert_eq!(snippet_around("short text", "missing", 100), "short text");
        assert_eq!(snippet_around("", "anything", 10), "");
    }
}
