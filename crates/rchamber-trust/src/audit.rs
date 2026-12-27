//! Append-only, hash-chained agent action audit log.
//!
//! Logs live at `<audit dir>/audit-YYYY-MM.jsonl` where the default audit dir
//! is `<platform config>/rustchamber/audit`. Each record stores the SHA-256
//! hash of `prev_hash + canonical JSON of the record (without hash)`, so edits,
//! deletions, reordering and truncation break verification.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// `prev_hash` of the first record in a fresh chain.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";
/// Replacement text for scrubbed secrets.
pub const REDACTED: &str = "[redacted]";

const LOG_PREFIX: &str = "audit-";
const LOG_SUFFIX: &str = ".jsonl";
const HEAD_FILE: &str = "audit-head.json";
const HEAD_VERSION: u32 = 1;

/// Serializes appends and clears inside this process so `seq` and `prev_hash`
/// cannot race between writers.
static LOG_LOCK: Mutex<()> = Mutex::new(());

/// Typed audit-log failure.
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    #[error("could not {action} {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the audit log is corrupt: {0}")]
    Corrupt(String),
    #[error("could not encode the audit record: {0}")]
    Encode(String),
}

/// `<audit dir>` for the current platform: `<config>/rustchamber/audit`.
pub fn default_audit_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|base| audit_dir_from_config_dir(base.config_dir()))
}

/// `<config dir>/rustchamber/audit`.
pub fn audit_dir_from_config_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("rustchamber").join("audit")
}

/// `audit-YYYY-MM.jsonl` for a calendar month.
pub fn log_file_name(year: i32, month: u32) -> String {
    format!("{LOG_PREFIX}{year:04}-{month:02}{LOG_SUFFIX}")
}

fn log_file_name_for(now: DateTime<Utc>) -> String {
    log_file_name(now.year(), now.month())
}

fn parse_log_month(name: &str) -> Option<(i32, u32)> {
    let middle = name.strip_prefix(LOG_PREFIX)?.strip_suffix(LOG_SUFFIX)?;
    let (year, month) = middle.split_once('-')?;
    if year.len() != 4
        || month.len() != 2
        || !year.bytes().all(|byte| byte.is_ascii_digit())
        || !month.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let year: i32 = year.parse().ok()?;
    let month: u32 = month.parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    Some((year, month))
}

fn log_file_paths(dir: &Path) -> Result<Vec<PathBuf>, AuditError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(AuditError::Io {
                action: "read",
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| AuditError::Io {
            action: "list",
            path: dir.to_path_buf(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if parse_log_month(name).is_some() {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

/// One immutable entry in the hash chain.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditRecord {
    /// 1-based position in the chain, continuous across month files.
    pub seq: u64,
    /// RFC 3339 UTC timestamp with millisecond precision.
    pub ts: String,
    /// Hex SHA-256 of `prev_hash + canonical record without hash`.
    pub hash: String,
    /// Hash of the previous record, or [`GENESIS_HASH`] for `seq == 1`.
    pub prev_hash: String,
    pub kind: String,
    pub actor: String,
    pub project: String,
    pub session: String,
    pub summary: String,
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// Caller-supplied fields for a new audit record. `seq`, `ts`, `hash` and
/// `prev_hash` are assigned by [`AuditLog::append`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditEntry {
    pub kind: String,
    pub actor: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub session: String,
    pub summary: String,
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl AuditEntry {
    pub fn new(
        kind: impl Into<String>,
        actor: impl Into<String>,
        summary: impl Into<String>,
        decision: impl Into<String>,
    ) -> Self {
        Self {
            kind: kind.into(),
            actor: actor.into(),
            project: String::new(),
            session: String::new(),
            summary: summary.into(),
            decision: decision.into(),
            details: None,
        }
    }

    pub fn project(mut self, project: impl Into<String>) -> Self {
        self.project = project.into();
        self
    }

    pub fn session(mut self, session: impl Into<String>) -> Self {
        self.session = session.into();
        self
    }

    pub fn details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }

    /// Scrub secrets from `summary` and `details` before the entry is sealed.
    pub fn sanitized(mut self) -> Self {
        self.summary = redact_text(&self.summary);
        if let Some(details) = &self.details {
            self.details = Some(redact_value(details));
        }
        self
    }
}

#[derive(Serialize)]
struct CanonicalRecord<'a> {
    seq: u64,
    ts: &'a str,
    prev_hash: &'a str,
    kind: &'a str,
    actor: &'a str,
    project: &'a str,
    session: &'a str,
    summary: &'a str,
    decision: &'a str,
    details: Option<&'a serde_json::Value>,
}

/// Chain hash: `sha256(prev_hash + canonical record)`.
///
/// The canonical record is compact JSON of every field except `hash`, in a
/// fixed field order; `details` is always present (as `null` when absent).
pub fn record_hash(prev_hash: &str, record: &AuditRecord) -> String {
    let canonical = CanonicalRecord {
        seq: record.seq,
        ts: &record.ts,
        prev_hash: &record.prev_hash,
        kind: &record.kind,
        actor: &record.actor,
        project: &record.project,
        session: &record.session,
        summary: &record.summary,
        decision: &record.decision,
        details: record.details.as_ref(),
    };
    let text = serde_json::to_string(&canonical).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(prev_hash.as_bytes());
    hasher.update(text.as_bytes());
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Result of verifying the whole chain. `broken_at` is the 1-based record
/// position (or next expected position for a missing tail) where the chain
/// stopped verifying; `entries` counts records verified before that point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditVerify {
    pub ok: bool,
    pub entries: usize,
    pub broken_at: Option<usize>,
    pub reason: Option<String>,
}

impl AuditVerify {
    fn intact(entries: usize) -> Self {
        Self {
            ok: true,
            entries,
            broken_at: None,
            reason: None,
        }
    }

    fn broken(entries: usize, broken_at: usize, reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            entries,
            broken_at: Some(broken_at),
            reason: Some(reason.into()),
        }
    }

    /// One-sentence status suitable for display.
    pub fn summary(&self) -> String {
        if self.ok {
            match self.entries {
                0 => "Audit log is empty.".to_string(),
                1 => "Verified 1 audit entry.".to_string(),
                count => format!("Verified {count} audit entries."),
            }
        } else {
            let at = self.broken_at.unwrap_or(0);
            format!(
                "Audit chain broken at entry {at}: {}",
                self.reason.as_deref().unwrap_or("unknown failure")
            )
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AuditHead {
    version: u32,
    last_seq: u64,
    last_hash: String,
}

enum HeadState {
    Missing,
    Valid(AuditHead),
    Corrupt(String),
}

fn read_head(dir: &Path) -> HeadState {
    match std::fs::read_to_string(dir.join(HEAD_FILE)) {
        Ok(text) => match serde_json::from_str::<AuditHead>(&text) {
            Ok(head) if head.version == HEAD_VERSION => HeadState::Valid(head),
            Ok(head) => HeadState::Corrupt(format!(
                "head checkpoint version {} is unsupported",
                head.version
            )),
            Err(error) => HeadState::Corrupt(format!("head checkpoint is not valid JSON: {error}")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HeadState::Missing,
        Err(error) => HeadState::Corrupt(format!("could not read head checkpoint: {error}")),
    }
}

fn write_head(dir: &Path, seq: u64, hash: &str) -> Result<(), AuditError> {
    let head = AuditHead {
        version: HEAD_VERSION,
        last_seq: seq,
        last_hash: hash.to_string(),
    };
    let path = dir.join(HEAD_FILE);
    let bytes = serde_json::to_vec(&head).map_err(|error| AuditError::Encode(error.to_string()))?;
    crate::atomic::write_atomic_private(&path, &bytes).map_err(|source| AuditError::Io {
        action: "write",
        path,
        source,
    })
}

fn open_append_file(path: &Path) -> Result<std::fs::File, AuditError> {
    if !path.exists() {
        let mut create = OpenOptions::new();
        create.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            create.mode(0o600);
        }
        match create.open(path) {
            Ok(file) => drop(file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(source) => {
                return Err(AuditError::Io {
                    action: "create",
                    path: path.to_path_buf(),
                    source,
                });
            }
        }
    }
    OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|source| AuditError::Io {
            action: "open",
            path: path.to_path_buf(),
            source,
        })
}

fn read_last_record(dir: &Path) -> Result<Option<AuditRecord>, AuditError> {
    let files = log_file_paths(dir)?;
    for path in files.iter().rev() {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(AuditError::Io {
                    action: "read",
                    path: path.clone(),
                    source,
                });
            }
        };
        let Some(line) = text.lines().last() else {
            continue;
        };
        if line.trim().is_empty() {
            return Err(AuditError::Corrupt(format!(
                "{} ends with an empty line",
                path.display()
            )));
        }
        let record: AuditRecord = serde_json::from_str(line).map_err(|error| {
            AuditError::Corrupt(format!(
                "{} has an invalid last record: {error}",
                path.display()
            ))
        })?;
        return Ok(Some(record));
    }
    Ok(None)
}

/// Append-only writer for one audit directory.
#[derive(Clone, Debug)]
pub struct AuditLog {
    dir: PathBuf,
}

impl AuditLog {
    /// Target `dir` (the audit directory itself, not the platform config root).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Log in the default platform audit directory.
    pub fn default_dir() -> Option<Self> {
        default_audit_dir().map(Self::new)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Create the audit directory with private permissions if needed.
    pub fn ensure_dir(&self) -> Result<(), AuditError> {
        crate::atomic::ensure_private_dir(&self.dir).map_err(|source| AuditError::Io {
            action: "create",
            path: self.dir.clone(),
            source,
        })
    }

    /// Append one sanitized record, filling `seq`, `ts`, `prev_hash` and `hash`.
    ///
    /// The line is written and flushed to the current `audit-YYYY-MM.jsonl`,
    /// then the head checkpoint is updated atomically. A corrupt existing log
    /// is never silently extended: the call fails with [`AuditError::Corrupt`].
    pub fn append(&self, entry: AuditEntry) -> Result<AuditRecord, AuditError> {
        self.append_at(entry, Utc::now())
    }

    fn append_at(&self, entry: AuditEntry, now: DateTime<Utc>) -> Result<AuditRecord, AuditError> {
        let _guard = LOG_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        self.ensure_dir()?;
        let last = read_last_record(&self.dir)?;
        let head = read_head(&self.dir);
        let (prev_hash, seq) = match last {
            Some(last) => {
                match &head {
                    HeadState::Valid(head)
                        if head.last_seq == last.seq && head.last_hash == last.hash => {}
                    HeadState::Valid(head) => {
                        return Err(AuditError::Corrupt(format!(
                            "refusing to append: the head checkpoint records sequence {} ({}) but the log ends at sequence {} ({})",
                            head.last_seq, head.last_hash, last.seq, last.hash
                        )));
                    }
                    HeadState::Missing => {
                        return Err(AuditError::Corrupt(
                            "refusing to append: the audit head checkpoint is missing while records exist (the log may have been truncated)".into(),
                        ));
                    }
                    HeadState::Corrupt(reason) => {
                        return Err(AuditError::Corrupt(format!("refusing to append: {reason}")));
                    }
                }
                (last.hash, last.seq + 1)
            }
            None => {
                match &head {
                    HeadState::Missing => {}
                    HeadState::Valid(head) => {
                        return Err(AuditError::Corrupt(format!(
                            "refusing to append: the head checkpoint records sequence {} but the log is empty",
                            head.last_seq
                        )));
                    }
                    HeadState::Corrupt(reason) => {
                        return Err(AuditError::Corrupt(format!("refusing to append: {reason}")));
                    }
                }
                (GENESIS_HASH.to_string(), 1)
            }
        };
        let ts = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        let entry = entry.sanitized();
        let mut record = AuditRecord {
            seq,
            ts,
            hash: String::new(),
            prev_hash,
            kind: entry.kind,
            actor: entry.actor,
            project: entry.project,
            session: entry.session,
            summary: entry.summary,
            decision: entry.decision,
            details: entry.details,
        };
        record.hash = record_hash(&record.prev_hash, &record);
        let line = serde_json::to_string(&record)
            .map_err(|error| AuditError::Encode(error.to_string()))?;
        let path = self.dir.join(log_file_name_for(now));
        let mut file = open_append_file(&path)?;
        writeln!(file, "{line}").map_err(|source| AuditError::Io {
            action: "append",
            path: path.clone(),
            source,
        })?;
        file.flush().map_err(|source| AuditError::Io {
            action: "flush",
            path: path.clone(),
            source,
        })?;
        write_head(&self.dir, record.seq, &record.hash)?;
        Ok(record)
    }

    /// All records in chronological order. Fails on the first corrupt line.
    pub fn read_all(&self) -> Result<Vec<AuditRecord>, AuditError> {
        read_entries(&self.dir)
    }

    /// Up to the last `limit` records in chronological order, read from the
    /// newest month files backwards.
    pub fn recent(&self, limit: usize) -> Result<Vec<AuditRecord>, AuditError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let files = log_file_paths(&self.dir)?;
        let mut records = Vec::new();
        'files: for path in files.iter().rev() {
            let text = match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(source) => {
                    return Err(AuditError::Io {
                        action: "read",
                        path: path.clone(),
                        source,
                    });
                }
            };
            for line in text.lines().rev() {
                if line.trim().is_empty() {
                    return Err(AuditError::Corrupt(format!(
                        "{} contains an empty line",
                        path.display()
                    )));
                }
                let record: AuditRecord = serde_json::from_str(line).map_err(|error| {
                    AuditError::Corrupt(format!(
                        "{} contains an invalid record: {error}",
                        path.display()
                    ))
                })?;
                records.push(record);
                if records.len() >= limit {
                    break 'files;
                }
            }
        }
        records.reverse();
        Ok(records)
    }

    /// Verify the entire hash chain, sequence continuity and head checkpoint.
    pub fn verify(&self) -> AuditVerify {
        verify_chain(&self.dir)
    }

    /// Delete every audit log file and the head checkpoint. The caller must
    /// confirm with the user first; this is not reversible.
    pub fn clear(&self) -> Result<usize, AuditError> {
        let _guard = LOG_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let files = log_file_paths(&self.dir)?;
        let mut removed = 0usize;
        for path in files {
            match std::fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(AuditError::Io {
                        action: "remove",
                        path,
                        source,
                    });
                }
            }
        }
        let head_path = self.dir.join(HEAD_FILE);
        match std::fs::remove_file(&head_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(AuditError::Io {
                    action: "remove",
                    path: head_path,
                    source,
                });
            }
        }
        Ok(removed)
    }
}

/// Read every record in `dir` in chronological order.
pub fn read_entries(dir: &Path) -> Result<Vec<AuditRecord>, AuditError> {
    let files = log_file_paths(dir)?;
    let mut records = Vec::new();
    for path in files {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(AuditError::Io {
                    action: "read",
                    path,
                    source,
                });
            }
        };
        for line in text.lines() {
            if line.trim().is_empty() {
                return Err(AuditError::Corrupt(format!(
                    "{} contains an empty line",
                    path.display()
                )));
            }
            let record: AuditRecord = serde_json::from_str(line).map_err(|error| {
                AuditError::Corrupt(format!(
                    "{} contains an invalid record: {error}",
                    path.display()
                ))
            })?;
            records.push(record);
        }
    }
    Ok(records)
}

/// Verify the hash chain, sequence continuity, per-file line integrity and the
/// head checkpoint for the audit directory `dir`.
pub fn verify_chain(dir: &Path) -> AuditVerify {
    let files = match log_file_paths(dir) {
        Ok(files) => files,
        Err(error) => return AuditVerify::broken(0, 1, error.to_string()),
    };
    let mut expected_prev = GENESIS_HASH.to_string();
    let mut expected_seq: u64 = 1;
    let mut entries = 0usize;
    for path in &files {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => {
                return AuditVerify::broken(
                    entries,
                    entries + 1,
                    format!("could not read {}: {error}", path.display()),
                );
            }
        };
        for line in text.lines() {
            let position = entries + 1;
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            if line.trim().is_empty() {
                return AuditVerify::broken(
                    entries,
                    position,
                    format!("{name} entry {position} is an empty line"),
                );
            }
            let record: AuditRecord = match serde_json::from_str(line) {
                Ok(record) => record,
                Err(error) => {
                    return AuditVerify::broken(
                        entries,
                        position,
                        format!("{name} entry {position} is not a valid audit record: {error}"),
                    );
                }
            };
            if record_hash(&record.prev_hash, &record) != record.hash {
                return AuditVerify::broken(
                    entries,
                    position,
                    format!(
                        "entry {position} hash does not match its contents (modified or corrupt)"
                    ),
                );
            }
            if record.seq != expected_seq {
                return AuditVerify::broken(
                    entries,
                    position,
                    format!(
                        "entry {position} has sequence {}, expected {expected_seq} (missing, reordered or duplicated record)",
                        record.seq
                    ),
                );
            }
            if record.prev_hash != expected_prev {
                return AuditVerify::broken(
                    entries,
                    position,
                    format!(
                        "entry {position} does not link to the previous record (missing, removed or reordered record)"
                    ),
                );
            }
            expected_prev = record.hash.clone();
            expected_seq += 1;
            entries += 1;
        }
    }
    match read_head(dir) {
        HeadState::Missing => {
            if entries > 0 {
                return AuditVerify::broken(
                    entries,
                    entries + 1,
                    format!(
                        "the audit log has {entries} entries but the head checkpoint is missing (entries or checkpoint were removed)"
                    ),
                );
            }
        }
        HeadState::Corrupt(reason) => {
            return AuditVerify::broken(entries, entries + 1, reason);
        }
        HeadState::Valid(head) => {
            if head.last_seq != entries as u64 || head.last_hash != expected_prev {
                let reason = if head.last_seq > entries as u64 {
                    format!(
                        "the log ends at sequence {entries} but the head checkpoint records sequence {} (entries were removed or truncated)",
                        head.last_seq
                    )
                } else {
                    format!(
                        "the head checkpoint records sequence {} but the log contains {entries} entries",
                        head.last_seq
                    )
                };
                return AuditVerify::broken(entries, entries + 1, reason);
            }
        }
    }
    AuditVerify::intact(entries)
}

/// Size- or age-based retention limits. Pure planning only; see
/// [`retention_candidates`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Delete files modified more than this many milliseconds ago.
    pub max_age_ms: Option<u64>,
    /// Keep total bytes at or below this budget by removing the oldest files.
    pub max_bytes: Option<u64>,
}

/// Metadata needed to plan retention for one log file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogFileInfo {
    pub name: String,
    pub bytes: u64,
    pub modified_ms: u64,
}

/// Pure retention planner: returns log file names to delete, oldest first.
///
/// Age-expired files are selected first. Size pressure then removes the oldest
/// remaining files until the budget is met, always keeping the newest file so
/// the current month's log remains. Deleting old month files truncates the
/// chain head; a caller that prunes must accept that the full chain can no
/// longer be verified from genesis without external archiving.
pub fn retention_candidates(
    files: &[LogFileInfo],
    policy: RetentionPolicy,
    now_ms: u64,
) -> Vec<String> {
    let mut ordered: Vec<&LogFileInfo> = files.iter().collect();
    ordered.sort_by(|left, right| {
        left.modified_ms
            .cmp(&right.modified_ms)
            .then_with(|| left.name.cmp(&right.name))
    });
    let mut expired = vec![false; ordered.len()];
    if let Some(max_age_ms) = policy.max_age_ms {
        for (index, file) in ordered.iter().enumerate() {
            if now_ms.saturating_sub(file.modified_ms) > max_age_ms {
                expired[index] = true;
            }
        }
    }
    if let Some(max_bytes) = policy.max_bytes {
        let mut live: Vec<usize> = (0..ordered.len())
            .filter(|index| !expired[*index])
            .collect();
        let mut total: u64 = live.iter().map(|index| ordered[*index].bytes).sum();
        while total > max_bytes && live.len() > 1 {
            let oldest = live.remove(0);
            expired[oldest] = true;
            total = live.iter().map(|index| ordered[*index].bytes).sum();
        }
    }
    ordered
        .iter()
        .zip(expired)
        .filter(|(_, expired)| *expired)
        .map(|(file, _)| file.name.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------------

fn normalize_key(key: &str) -> String {
    key.trim()
        .trim_matches(|character: char| {
            matches!(
                character,
                '"' | '\'' | '{' | '}' | ',' | ';' | '(' | ')' | '[' | ']'
            )
        })
        .trim_start_matches('-')
        .to_ascii_lowercase()
        .replace('_', "-")
}

/// True when a key name commonly carries a credential.
pub fn sensitive_key(key: &str) -> bool {
    let key = normalize_key(key);
    if key.is_empty() {
        return false;
    }
    const EXACT: &[&str] = &[
        "auth",
        "authorization",
        "pass",
        "password",
        "passwd",
        "pwd",
        "secret",
        "token",
        "api-key",
        "apikey",
        "access-key",
        "accesskey",
        "private-key",
        "privatekey",
        "client-secret",
        "cookie",
        "cookies",
        "credential",
        "credentials",
        "refresh-token",
        "session-token",
    ];
    if EXACT.contains(&key.as_str()) {
        return true;
    }
    const CONTAINS: &[&str] = &[
        "password",
        "passwd",
        "secret",
        "token",
        "api-key",
        "apikey",
        "access-key",
        "private-key",
        "credential",
        "cookie",
        "authorization",
    ];
    CONTAINS.iter().any(|needle| key.contains(needle))
}

fn redact_url_credentials(token: &str) -> Option<String> {
    let (base, query_suffix) = match token.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (token, None),
    };
    let mut changed = false;
    let mut out = base.to_string();
    if let Some(scheme_start) = base.find("://") {
        let scheme_end = scheme_start + 3;
        let rest = &base[scheme_end..];
        if let Some(at) = rest.find('@') {
            let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            if at < authority_end {
                let mut rebuilt = String::with_capacity(base.len());
                rebuilt.push_str(&base[..scheme_end]);
                rebuilt.push_str(REDACTED);
                rebuilt.push_str(&rest[at..]);
                out = rebuilt;
                changed = true;
            }
        }
    }
    if let Some(query) = query_suffix {
        out.push('?');
        match redact_pairs(query) {
            Some((redacted_query, _)) => {
                out.push_str(&redacted_query);
                changed = true;
            }
            None => out.push_str(query),
        }
    }
    changed.then_some(out)
}

/// Split `a=1&b=2;c=3` on top-level `&` / `;` (respecting quotes and
/// backslash escapes) and redact each key/value segment.
fn redact_pairs(input: &str) -> Option<(String, bool)> {
    let mut out = String::with_capacity(input.len());
    let mut changed = false;
    let mut pending = false;
    let mut segment_start = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, character) in input.char_indices() {
        if let Some(active) = quote {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == active {
                quote = None;
            }
            continue;
        }
        match character {
            '"' | '\'' => quote = Some(character),
            '&' | ';' => {
                let segment = &input[segment_start..index];
                match redact_single_key_value(segment) {
                    Some((redacted, segment_pending)) => {
                        out.push_str(&redacted);
                        changed = true;
                        pending = segment_pending;
                    }
                    None => {
                        out.push_str(segment);
                        pending = false;
                    }
                }
                out.push(character);
                segment_start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    let segment = &input[segment_start..];
    match redact_single_key_value(segment) {
        Some((redacted, segment_pending)) => {
            out.push_str(&redacted);
            changed = true;
            pending = segment_pending;
        }
        None => out.push_str(segment),
    }
    changed.then_some((out, pending))
}

fn redact_single_key_value(token: &str) -> Option<(String, bool)> {
    if token.is_empty() {
        return None;
    }
    let scheme = token.find("://");
    let separator_index = token
        .char_indices()
        .find(|(index, character)| {
            (*character == '=' || *character == ':')
                && !scheme.is_some_and(|start| *index >= start && *index < start + 3)
        })
        .map(|(index, _)| index);
    if let Some(scheme_start) = scheme
        && separator_index.is_none_or(|index| index > scheme_start)
    {
        // Pure URL token (credentials and sensitive query parameters only).
        return redact_url_credentials(token).map(|redacted| (redacted, false));
    }
    let Some(index) = separator_index else {
        if token.starts_with("--") && is_flag_shaped(token) && sensitive_key(token) {
            return Some((token.to_string(), true));
        }
        if token.starts_with('-') && token.len() > 2 {
            let body = &token[1..];
            if body
                .chars()
                .all(|character| character.is_ascii_alphanumeric())
            {
                // Attached short-flag value such as `-psecret` / `-pMyPass`.
                return Some((REDACTED.to_string(), false));
            }
        }
        return None;
    };
    let key = &token[..index];
    let separator = &token[index..index + 1];
    let value = &token[index + 1..];
    if !sensitive_key(key) {
        if let Some(redacted_url) = redact_url_credentials(value) {
            return Some((format!("{key}{separator}{redacted_url}"), false));
        }
        if looks_like_secret(value) {
            return Some((format!("{key}{separator}{REDACTED}"), false));
        }
        return None;
    }
    if value.is_empty() {
        return Some((token.to_string(), true));
    }
    let first = value.chars().next();
    if let Some(quote @ ('"' | '\'')) = first {
        let mut escaped = false;
        let mut close_index = None;
        for (offset, character) in value[1..].char_indices() {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == quote {
                close_index = Some(1 + offset);
                break;
            }
        }
        return Some(match close_index {
            Some(close) => {
                let trailing = &value[close + 1..];
                (
                    format!("{key}{separator}{quote}{REDACTED}{quote}{trailing}"),
                    false,
                )
            }
            None => (format!("{key}{separator}{quote}{REDACTED}"), false),
        });
    }
    let (core, trailing) = split_trailing_punctuation(value);
    if core.is_empty() {
        return Some((format!("{key}{separator}{REDACTED}"), false));
    }
    Some((format!("{key}{separator}{REDACTED}{trailing}"), false))
}

fn looks_like_secret(token: &str) -> bool {
    let core = token.trim_matches(|character: char| {
        matches!(
            character,
            '"' | '\'' | '`' | ',' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'
        )
    });
    if core.len() < 6 {
        return false;
    }
    let lower = core.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
        "pk_",
        "rk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "akia",
        "asia",
        "aiza",
        "eyj",
    ];
    if PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) {
        return true;
    }
    if core.len() >= 24
        && core.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '+' | '=')
        })
        && core.chars().any(|character| character.is_ascii_digit())
        && core
            .chars()
            .any(|character| character.is_ascii_alphabetic())
    {
        return true;
    }
    false
}

fn split_trailing_punctuation(value: &str) -> (&str, &str) {
    let end = value
        .trim_end_matches(|character: char| {
            matches!(character, ',' | ';' | ')' | ']' | '}' | '.' | '"' | '\'')
        })
        .len();
    (&value[..end], &value[end..])
}

/// Redact one whitespace-delimited token (which may hold several `&`/`;`
/// separated pairs). Returns `Some((text, pending))` when the token looked
/// like a key/value, URL with credentials or flag; `pending` means the next
/// token holds the secret value.
fn redact_key_value(token: &str) -> Option<(String, bool)> {
    if (token.contains('&') || token.contains(';'))
        && let Some(result) = redact_pairs(token)
    {
        return Some(result);
    }
    redact_single_key_value(token)
}

fn redact_token(token: &str, pending: &mut bool) -> String {
    let trimmed = token.trim_matches(|character: char| matches!(character, '"' | '\''));
    if *pending {
        if matches!(trimmed, "Bearer" | "Basic" | "Digest") || token == "=" || token == ":" {
            return token.to_string();
        }
        *pending = false;
        if let Some((redacted, leaves_pending)) = redact_key_value(token) {
            *pending = leaves_pending;
            return redacted;
        }
        return REDACTED.to_string();
    }
    if matches!(trimmed, "Bearer" | "Basic" | "Digest") {
        *pending = true;
        return token.to_string();
    }
    if let Some(redacted_url) = redact_url_credentials(token) {
        return redacted_url;
    }
    if let Some((redacted, leaves_pending)) = redact_key_value(token) {
        *pending = leaves_pending;
        return redacted;
    }
    if looks_like_secret(token) {
        return REDACTED.to_string();
    }
    token.to_string()
}

/// Scrub secret shapes from free text before logging: `key=value` /
/// `key: value` credentials, `--password value` flags, `Authorization: Bearer`
/// values, URLs with embedded credentials, known token prefixes and long
/// opaque random-looking tokens. Text that does not match is preserved.
pub fn redact_text(input: &str) -> String {
    let mut pending = false;
    redact_text_stateful(input, &mut pending)
}

fn redact_text_stateful(input: &str, pending: &mut bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut token = String::new();
    for character in input.chars() {
        if character.is_whitespace() {
            if !token.is_empty() {
                out.push_str(&redact_token(&token, pending));
                token.clear();
            }
            out.push(character);
        } else {
            token.push(character);
        }
    }
    if !token.is_empty() {
        out.push_str(&redact_token(&token, pending));
    }
    out
}

fn is_flag_shaped(token: &str) -> bool {
    let Some(rest) = token.strip_prefix('-') else {
        return false;
    };
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    let mut chars = rest.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

/// Boolean-style flags that are safe to show verbatim in a command summary.
/// Unknown flags and attached short-flag values (`-pMyPass`) are redacted.
fn allowed_command_flag(token: &str) -> bool {
    const LONG: &[&str] = &[
        "--verbose",
        "--quiet",
        "--debug",
        "--force",
        "--recursive",
        "--all",
        "--dry-run",
        "--json",
        "--help",
        "--version",
        "--no-color",
        "--color",
        "--pretty",
        "--stat",
        "--short",
        "--long",
        "--no-pager",
        "--no-edit",
        "--signoff",
        "--amend",
        "--cached",
        "--staged",
        "--worktree",
        "--bare",
        "--global",
        "--local",
        "--system",
        "--untracked",
        "--ignored",
        "--follow",
        "--parents",
        "--first-parent",
        "--no-stat",
        "--no-renames",
        "--compact-summary",
        "--summary",
        "--name-only",
        "--name-status",
        "--check",
        "--porcelain",
        "--branch",
        "--tags",
        "--prune",
        "--depth",
        "--single-branch",
        "--mirror",
        "--ff-only",
        "--rebase",
        "--squash",
        "--no-verify",
        "--keep",
        "--stash",
        "--index",
        "--soft",
        "--mixed",
        "--hard",
        "--keep-index",
        "--include-untracked",
        "--untracked-files",
        "--word-diff",
        "--binary",
        "--text",
        "--exit-code",
        "--ignore-space-change",
        "--ignore-all-space",
        "--no-ext-diff",
    ];
    const SHORT: &[&str] = &[
        "-v", "-q", "-f", "-r", "-a", "-n", "-h", "-V", "-s", "-l", "-i", "-d", "-m", "-e", "-c",
        "-w", "-b", "-t", "-k", "-j", "-z",
    ];
    LONG.contains(&token) || SHORT.contains(&token)
}

/// Whether a flag may be shown in a command summary. Returns `Some(pending)`
/// where `pending` means the following argument is its (sensitive) value.
fn command_flag_visible(token: &str) -> Option<bool> {
    if !is_flag_shaped(token) {
        return None;
    }
    let sensitive = sensitive_key(token);
    if token.starts_with("--") && sensitive {
        return Some(true);
    }
    if allowed_command_flag(token) {
        return Some(sensitive);
    }
    None
}

/// Conservative command summary for audit details: keeps the executable name
/// and allowlisted/sensitive flag names, replaces every flag value and every
/// positional argument with `[redacted]`. Never emits raw argument values.
pub fn redact_command(args: &[String]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut pending_value = false;
    for (index, arg) in args.iter().enumerate() {
        if index == 0 {
            let name = Path::new(arg)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(arg.as_str());
            out.push(redact_text(name));
            continue;
        }
        if pending_value {
            out.push(REDACTED.to_string());
            pending_value = false;
            continue;
        }
        if !arg.contains('=') {
            if let Some(sensitive) = command_flag_visible(arg) {
                pending_value = sensitive;
                out.push(arg.clone());
            } else {
                out.push(REDACTED.to_string());
            }
            continue;
        }
        if let Some((flag, _)) = arg.split_once('=')
            && command_flag_visible(flag).is_some()
        {
            out.push(format!("{flag}={REDACTED}"));
            continue;
        }
        out.push(REDACTED.to_string());
    }
    out.join(" ")
}

/// Recursively scrub secrets from a JSON details value. Values under
/// credential-looking object keys are replaced wholesale.
pub fn redact_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::Value::String(redact_text(text)),
        serde_json::Value::Array(items) => {
            // Carry "next element is the value of a sensitive flag" across
            // array items such as ["--password", "hunter2"].
            let mut pending = false;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    serde_json::Value::String(text) => {
                        out.push(serde_json::Value::String(redact_text_stateful(
                            text,
                            &mut pending,
                        )));
                    }
                    serde_json::Value::Null if pending => {
                        out.push(serde_json::Value::String(REDACTED.to_string()));
                        pending = false;
                    }
                    other if pending => {
                        out.push(serde_json::Value::String(REDACTED.to_string()));
                        out.push(redact_value(other));
                        pending = false;
                    }
                    other => out.push(redact_value(other)),
                }
            }
            serde_json::Value::Array(out)
        }
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(key, item)| {
                    let value = if sensitive_key(key) {
                        match item {
                            serde_json::Value::Null => serde_json::Value::Null,
                            _ => serde_json::Value::String(REDACTED.to_string()),
                        }
                    } else {
                        redact_value(item)
                    };
                    (key.clone(), value)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(index: usize) -> AuditEntry {
        AuditEntry::new(
            "agent_action",
            "agent",
            format!("Performed action {index}"),
            "allowed",
        )
        .project("dir:/work/demo")
        .session(format!("session-{index}"))
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn read_lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn write_lines(path: &Path, lines: &[String]) {
        let mut text = lines.join("\n");
        text.push('\n');
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn append_and_read_roundtrip_form_a_valid_chain() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        assert_eq!(log.dir(), dir.path());
        assert!(log.read_all().unwrap().is_empty());
        assert_eq!(log.verify(), AuditVerify::intact(0));

        let first = log.append(entry(1)).unwrap();
        let second = log.append(entry(2)).unwrap();
        let third = log.append(entry(3)).unwrap();

        assert_eq!(first.seq, 1);
        assert_eq!(first.prev_hash, GENESIS_HASH);
        assert_eq!(first.hash.len(), 64);
        assert!(first.ts.ends_with('Z'));
        assert_eq!(second.seq, 2);
        assert_eq!(second.prev_hash, first.hash);
        assert_eq!(third.seq, 3);
        assert_eq!(third.prev_hash, second.hash);
        assert_eq!(first.actor, "agent");
        assert_eq!(first.decision, "allowed");
        assert_eq!(first.project, "dir:/work/demo");

        let records = log.read_all().unwrap();
        assert_eq!(records, vec![first, second, third]);
        assert_eq!(
            log.recent(2).unwrap(),
            vec![records[1].clone(), records[2].clone()]
        );
        assert_eq!(log.recent(0).unwrap(), Vec::new());
        assert!(log.recent(10).unwrap().len() == 3);

        let verify = log.verify();
        assert!(verify.ok);
        assert_eq!(verify.entries, 3);
        assert_eq!(verify.broken_at, None);
        assert_eq!(verify.reason, None);
        assert_eq!(verify.summary(), "Verified 3 audit entries.");
        assert_eq!(AuditVerify::intact(1).summary(), "Verified 1 audit entry.");
        assert_eq!(AuditVerify::intact(0).summary(), "Audit log is empty.");
    }

    #[test]
    fn record_hash_is_deterministic_and_covers_every_field() {
        let mut record = AuditRecord {
            seq: 1,
            ts: "2026-12-26T10:00:00.000Z".into(),
            hash: String::new(),
            prev_hash: GENESIS_HASH.into(),
            kind: "agent_action".into(),
            actor: "agent".into(),
            project: "dir:/work/demo".into(),
            session: "session-1".into(),
            summary: "Allowed exec".into(),
            decision: "allowed".into(),
            details: Some(serde_json::json!({"b": 1, "a": 2})),
        };
        let first = record_hash(&record.prev_hash, &record);
        record.details = Some(serde_json::json!({"a": 2, "b": 1}));
        assert_eq!(record_hash(&record.prev_hash, &record), first);
        record.summary.push('!');
        assert_ne!(record_hash(&record.prev_hash, &record), first);
        record.summary.pop();
        record.decision = "denied".into();
        assert_ne!(record_hash(&record.prev_hash, &record), first);
        record.decision = "allowed".into();
        assert_eq!(record_hash(&record.prev_hash, &record), first);
        assert_ne!(record_hash("another-prev", &record), first);
    }

    #[test]
    fn append_redacts_secrets_from_summary_and_details() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        let summary = "Ran tool with password=hunter2 Authorization: Bearer topsecret123 https://alice:pw123@example.com/path token=abc999";
        let details = serde_json::json!({
            "command": "curl https://alice:pw123@example.com/api",
            "api_key": "super-secret-key",
            "nested": {"access_token": 12345, "note": "used --token abcdef123456"},
            "count": 3,
        });
        let record = log
            .append(AuditEntry::new("tool", "agent", summary, "allowed").details(details))
            .unwrap();
        let stored = serde_json::to_string(&record).unwrap();
        for secret in [
            "hunter2",
            "topsecret123",
            "pw123",
            "abc999",
            "super-secret-key",
            "abcdef123456",
        ] {
            assert!(!stored.contains(secret), "leaked {secret} in {stored}");
        }
        assert!(record.summary.contains("[redacted]"));
        let details = record.details.unwrap();
        assert_eq!(details["api_key"], "[redacted]");
        assert_eq!(details["nested"]["access_token"], "[redacted]");
        assert_eq!(details["count"], 3);
        assert!(!details["command"].as_str().unwrap().contains("pw123"));
        assert!(log.verify().ok);
    }

    #[test]
    fn modified_record_is_detected_by_hash_check() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=3 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"decision\":\"allowed\""));
        let tampered = text.replacen("\"decision\":\"allowed\"", "\"decision\":\"denied\"", 1);
        assert_ne!(tampered, text);
        std::fs::write(&path, tampered).unwrap();

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 0);
        assert_eq!(verify.broken_at, Some(1));
        assert!(
            verify
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("hash"))
        );
        assert!(
            verify
                .summary()
                .starts_with("Audit chain broken at entry 1:")
        );
    }

    #[test]
    fn modified_later_record_reports_verified_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=3 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        lines[1] = lines[1].replacen("Performed action 2", "Performed action X", 1);
        write_lines(&path, &lines);

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 1);
        assert_eq!(verify.broken_at, Some(2));
    }

    #[test]
    fn deleting_a_line_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=4 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        lines.remove(1);
        write_lines(&path, &lines);

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 1);
        assert_eq!(verify.broken_at, Some(2));
        let reason = verify.reason.unwrap();
        assert!(
            reason.contains("sequence 3") && reason.contains("expected 2"),
            "{reason}"
        );
    }

    #[test]
    fn deleting_the_first_record_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=3 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        lines.remove(0);
        write_lines(&path, &lines);

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 0);
        assert_eq!(verify.broken_at, Some(1));
    }

    #[test]
    fn reordering_records_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=4 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        lines.swap(1, 2);
        write_lines(&path, &lines);

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 1);
        assert_eq!(verify.broken_at, Some(2));
    }

    #[test]
    fn duplicating_a_record_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=3 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        let duplicate = lines[1].clone();
        lines.insert(2, duplicate);
        write_lines(&path, &lines);

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 2);
        assert_eq!(verify.broken_at, Some(3));
    }

    #[test]
    fn truncating_a_line_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=3 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        let last = lines[2].clone();
        lines[2] = last[..last.len() / 2].to_string();
        write_lines(&path, &lines);

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 2);
        assert_eq!(verify.broken_at, Some(3));
        assert!(verify.reason.is_some());
    }

    #[test]
    fn tail_truncation_is_detected_by_the_head_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=3 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        lines.pop();
        write_lines(&path, &lines);

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 2);
        assert_eq!(verify.broken_at, Some(3));
        let reason = verify.reason.unwrap();
        assert!(reason.contains("head checkpoint"), "{reason}");
    }

    #[test]
    fn deleting_all_log_files_while_anchor_remains_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=2 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        std::fs::remove_file(path).unwrap();
        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 0);
        assert_eq!(verify.broken_at, Some(1));
        assert!(verify.reason.unwrap().contains("head checkpoint"));
    }

    #[test]
    fn sequence_continues_across_month_files() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        let first = log
            .append_at(entry(1), at("2026-01-31T23:59:59.000Z"))
            .unwrap();
        let second = log
            .append_at(entry(2), at("2026-02-01T00:00:01.000Z"))
            .unwrap();
        let third = log
            .append_at(entry(3), at("2026-02-28T12:00:00.000Z"))
            .unwrap();
        let fourth = log
            .append_at(entry(4), at("2026-03-01T09:00:00.000Z"))
            .unwrap();

        assert!(dir.path().join("audit-2026-01.jsonl").is_file());
        assert!(dir.path().join("audit-2026-02.jsonl").is_file());
        assert!(dir.path().join("audit-2026-03.jsonl").is_file());
        assert_eq!(read_lines(&dir.path().join("audit-2026-02.jsonl")).len(), 2);
        assert_eq!(second.prev_hash, first.hash);
        assert_eq!(third.prev_hash, second.hash);
        assert_eq!(fourth.prev_hash, third.hash);
        assert_eq!(fourth.seq, 4);
        assert_eq!(fourth.ts, "2026-03-01T09:00:00.000Z");

        let records = log.read_all().unwrap();
        assert_eq!(
            records.iter().map(|record| record.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
        let verify = log.verify();
        assert!(verify.ok, "{verify:?}");
        assert_eq!(verify.entries, 4);

        let recent = log.recent(3).unwrap();
        assert_eq!(
            recent.iter().map(|record| record.seq).collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
    }

    #[test]
    fn log_file_names_are_strict_monthly_jsonl() {
        assert_eq!(log_file_name(2026, 12), "audit-2026-12.jsonl");
        assert_eq!(parse_log_month("audit-2026-12.jsonl"), Some((2026, 12)));
        assert_eq!(parse_log_month("audit-2026-13.jsonl"), None);
        assert_eq!(parse_log_month("audit-head.json"), None);
        assert_eq!(parse_log_month("audit-2026-12.jsonl.bak"), None);
        let dir = tempfile::tempdir().unwrap();
        let expected = std::path::PathBuf::from(dir.path())
            .join("rustchamber")
            .join("audit");
        assert_eq!(audit_dir_from_config_dir(dir.path()), expected);
    }

    #[test]
    fn clear_removes_logs_and_checkpoint_and_restarts_the_chain() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        log.append(entry(1)).unwrap();
        log.append(entry(2)).unwrap();
        assert_eq!(log.verify().entries, 2);
        assert!(dir.path().join(HEAD_FILE).is_file());

        let removed = log.clear().unwrap();
        assert_eq!(removed, 1);
        assert!(log.read_all().unwrap().is_empty());
        assert!(!dir.path().join(HEAD_FILE).exists());
        assert_eq!(log.verify(), AuditVerify::intact(0));

        let restarted = log.append(entry(3)).unwrap();
        assert_eq!(restarted.seq, 1);
        assert_eq!(restarted.prev_hash, GENESIS_HASH);
        assert!(log.verify().ok);
    }

    #[test]
    fn append_refuses_to_extend_a_corrupt_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        let first = log.append(entry(1)).unwrap();
        let path = dir.path().join(log_file_name_for(Utc::now()));
        std::fs::write(&path, "{broken\n").unwrap();
        let error = log.append(entry(2)).unwrap_err();
        assert!(matches!(error, AuditError::Corrupt(_)));
        assert_eq!(first.seq, 1);
        // The corrupt line was not overwritten by the refused append.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken\n");
        assert!(!log.verify().ok);
    }

    #[test]
    fn read_all_reports_corrupt_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        log.append(entry(1)).unwrap();
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("\n\n");
        std::fs::write(&path, text).unwrap();
        assert!(matches!(log.read_all(), Err(AuditError::Corrupt(_))));
        assert!(matches!(log.recent(5), Err(AuditError::Corrupt(_))));
    }

    #[test]
    fn verify_on_missing_directory_is_intact_and_empty() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        assert_eq!(verify_chain(&missing), AuditVerify::intact(0));
        assert!(read_entries(&missing).unwrap().is_empty());
    }

    #[test]
    fn retention_planner_removes_old_and_excess_files_oldest_first() {
        let files = vec![
            LogFileInfo {
                name: "audit-2026-09.jsonl".into(),
                bytes: 100,
                modified_ms: 1_000,
            },
            LogFileInfo {
                name: "audit-2026-10.jsonl".into(),
                bytes: 100,
                modified_ms: 2_000,
            },
            LogFileInfo {
                name: "audit-2026-11.jsonl".into(),
                bytes: 100,
                modified_ms: 3_000,
            },
            LogFileInfo {
                name: "audit-2026-12.jsonl".into(),
                bytes: 50,
                modified_ms: 4_000,
            },
        ];
        let now = 10_000;

        // Age: files older than 8_500 ms => modified before 1_500 => September only.
        let by_age = retention_candidates(
            &files,
            RetentionPolicy {
                max_age_ms: Some(8_500),
                max_bytes: None,
            },
            now,
        );
        assert_eq!(by_age, vec!["audit-2026-09.jsonl"]);

        // Size: keep total <= 200 bytes by dropping the two oldest (100 + 100 + 50 remains 150).
        let by_size = retention_candidates(
            &files,
            RetentionPolicy {
                max_age_ms: None,
                max_bytes: Some(200),
            },
            now,
        );
        assert_eq!(by_size, vec!["audit-2026-09.jsonl", "audit-2026-10.jsonl"]);

        // Never removes the newest file even when it alone exceeds the budget.
        let tiny = retention_candidates(
            &files,
            RetentionPolicy {
                max_age_ms: None,
                max_bytes: Some(10),
            },
            now,
        );
        assert_eq!(tiny.len(), 3);
        assert!(!tiny.contains(&"audit-2026-12.jsonl".to_string()));

        // Empty list and empty policy are inert.
        assert!(retention_candidates(&[], RetentionPolicy::default(), now).is_empty());
        assert!(retention_candidates(&files, RetentionPolicy::default(), now).is_empty());
    }

    #[test]
    fn redaction_scrubs_passwords_tokens_auth_headers_and_url_credentials() {
        let cases = [
            ("password=hunter2", "password=[redacted]", "hunter2"),
            ("--token abc123", "--token [redacted]", "abc123"),
            (
                "--api-key=sk-live-123456",
                "--api-key=[redacted]",
                "sk-live-123456",
            ),
            (
                "Authorization: Bearer super.secret.token",
                "Authorization: Bearer [redacted]",
                "super.secret.token",
            ),
            (
                "fetch https://alice:hunter2@example.com/repo.git",
                "fetch https://[redacted]@example.com/repo.git",
                "alice",
            ),
            ("api_key=abcd1234", "api_key=[redacted]", "abcd1234"),
            (
                "export GITHUB_TOKEN=ghp_abcdefghijklmnop",
                "export GITHUB_TOKEN=[redacted]",
                "ghp_abcdefghijklmnop",
            ),
            (
                "{\"password\":\"hunter2\"}",
                "{\"password\":\"[redacted]\"}",
                "hunter2",
            ),
            (
                "used ghp_abcdefghijklmnopqrstuvwxyz1234 for the clone",
                "used [redacted] for the clone",
                "ghp_abcdefghijklmnopqrstuvwxyz1234",
            ),
            (
                "session a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6 attached",
                "session [redacted] attached",
                "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6",
            ),
        ];
        for (input, expected, secret) in cases {
            let redacted = redact_text(input);
            assert_eq!(redacted, expected, "input: {input}");
            assert!(!redacted.contains(secret));
        }
        assert_eq!(
            redact_text("Approved exec for project dir:/work/demo"),
            "Approved exec for project dir:/work/demo"
        );
        assert_eq!(
            redact_text("Saved state/workspace.json for v2"),
            "Saved state/workspace.json for v2"
        );
    }

    #[test]
    fn command_redaction_keeps_only_program_and_flag_names() {
        let args: Vec<String> = [
            "/usr/bin/git",
            "clone",
            "https://alice:ghp_secret@github.com/org/repo.git",
            "--depth",
            "1",
            "--password=hunter2",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let redacted = redact_command(&args);
        assert_eq!(
            redacted,
            "git [redacted] [redacted] --depth [redacted] --password=[redacted]"
        );
        for secret in ["alice", "ghp_secret", "github.com", "hunter2", "clone"] {
            assert!(!redacted.contains(secret), "leaked {secret} in {redacted}");
        }

        let flagged: Vec<String> = ["tool", "--token", "abc123", "--verbose"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(
            redact_command(&flagged),
            "tool --token [redacted] --verbose"
        );
        assert_eq!(redact_command(&[]), "");
        assert_eq!(redact_command(&["echo".to_string()]), "echo");
    }

    #[test]
    fn value_redaction_walks_objects_and_arrays() {
        let value = serde_json::json!({
            "token": 123,
            "password": null,
            "note": "used password=hunter2",
            "args": ["--password", "hunter2"],
            "safe": "state/workspace.json",
            "count": 7,
        });
        let redacted = redact_value(&value);
        assert_eq!(redacted["token"], "[redacted]");
        assert_eq!(redacted["password"], serde_json::Value::Null);
        assert_eq!(redacted["note"], "used password=[redacted]");
        assert!(!redacted.to_string().contains("hunter2"));
        assert_eq!(redacted["safe"], "state/workspace.json");
        assert_eq!(redacted["count"], 7);
    }

    #[test]
    fn sensitive_keys_are_normalized() {
        for key in [
            "password",
            "PASSWD",
            "db_password",
            "--api-key",
            "Authorization",
            "x-auth-token",
            "client_secret",
            "\"token\"",
        ] {
            assert!(sensitive_key(key), "{key} should be sensitive");
        }
        for key in ["author", "username", "path", "kind", "decision", "notes"] {
            assert!(!sensitive_key(key), "{key} should stay readable");
        }
    }

    #[test]
    fn deleting_tail_and_head_is_detected_and_append_refuses_to_hide_it() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=3 {
            log.append(entry(index)).unwrap();
        }
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        lines.pop();
        write_lines(&path, &lines);
        std::fs::remove_file(dir.path().join(HEAD_FILE)).unwrap();

        let verify = log.verify();
        assert!(!verify.ok);
        assert_eq!(verify.entries, 2);
        assert!(
            verify
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("head checkpoint is missing")),
            "{verify:?}"
        );
        let before = std::fs::read_to_string(&path).unwrap();
        let error = log.append(entry(4)).unwrap_err();
        assert!(matches!(error, AuditError::Corrupt(_)));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "refused append must not modify the truncated log"
        );
        assert!(!dir.path().join(HEAD_FILE).exists());

        // Deleting only the checkpoint (log intact) is also detected/refused.
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=2 {
            log.append(entry(index)).unwrap();
        }
        std::fs::remove_file(dir.path().join(HEAD_FILE)).unwrap();
        assert!(!log.verify().ok);
        assert!(matches!(log.append(entry(3)), Err(AuditError::Corrupt(_))));
    }

    #[test]
    fn append_refuses_when_the_head_checkpoint_disagrees_or_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=3 {
            log.append(entry(index)).unwrap();
        }
        let head_path = dir.path().join(HEAD_FILE);
        let original_head = std::fs::read_to_string(&head_path).unwrap();

        // Head ahead of the log (tail lost).
        let path = dir.path().join(log_file_name_for(Utc::now()));
        let mut lines = read_lines(&path);
        lines.pop();
        write_lines(&path, &lines);
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(matches!(log.append(entry(4)), Err(AuditError::Corrupt(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&head_path).unwrap(), original_head);

        // Corrupt checkpoint.
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        for index in 1..=2 {
            log.append(entry(index)).unwrap();
        }
        let head_path = dir.path().join(HEAD_FILE);
        std::fs::write(&head_path, "not json").unwrap();
        assert!(matches!(log.append(entry(3)), Err(AuditError::Corrupt(_))));
        assert_eq!(std::fs::read_to_string(&head_path).unwrap(), "not json");
    }

    #[test]
    fn command_redaction_hides_attached_short_flag_values_and_unknown_flags() {
        let args: Vec<String> = [
            "/usr/bin/mysql",
            "-pMyPass",
            "-psecret",
            "-v",
            "--force",
            "--config=/home/me/secret.cnf",
            "--password=hunter2",
            "--token",
            "abc123",
            "--",
            "-pOther",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let redacted = redact_command(&args);
        assert_eq!(
            redacted,
            "mysql [redacted] [redacted] -v --force [redacted] --password=[redacted] --token [redacted] [redacted] [redacted]"
        );
        for secret in [
            "MyPass",
            "psecret",
            "secret.cnf",
            "hunter2",
            "abc123",
            "Other",
        ] {
            assert!(!redacted.contains(secret), "leaked {secret} in {redacted}");
        }
        assert!(!redact_text("run mysql -pMyPass now").contains("MyPass"));
        assert!(!redact_text("run mysql -psecret now").contains("psecret"));
    }

    #[test]
    fn redaction_handles_multiple_pairs_and_escaped_or_run_quotes() {
        let pairs = redact_text("foo=bar&password=secret&x=1;token=abc");
        assert_eq!(pairs, "foo=bar&password=[redacted]&x=1;token=[redacted]");
        assert!(!pairs.contains("secret"));
        assert!(!pairs.contains("abc"));

        let escaped = redact_text(r#"password="ab\"cd" next=1"#);
        assert_eq!(escaped, r#"password="[redacted]" next=1"#);
        assert!(!escaped.contains("cd"));

        let pairs_in_quotes = redact_text(r#"password="a&b;c"&next=1"#);
        assert!(!pairs_in_quotes.contains("a&b;c"));
        assert!(pairs_in_quotes.contains("password=\"[redacted]\"&next=1"));

        let json = redact_text(r#"{"password":"hunter2","x":1}"#);
        assert!(!json.contains("hunter2"), "{json}");
        assert!(json.contains("[redacted]"));

        let url = redact_text("curl https://alice:pw@example.com/path?token=abc&x=1");
        assert_eq!(
            url,
            "curl https://[redacted]@example.com/path?token=[redacted]&x=1"
        );
        assert!(!url.contains("alice") && !url.contains("pw") && !url.contains("abc"));

        let unterminated = redact_text(r#"password="hunter2"#);
        assert!(!unterminated.contains("hunter2"), "{unterminated}");
    }
}
