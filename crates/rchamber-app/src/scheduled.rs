//! Scheduled-task schema, pure schedule math, durable store, loop-file
//! discovery and pre-run check gate.
//!
//! Tasks are stored in `<config dir>/scheduled.json` (respecting
//! `RCHAMBER_CONFIG_DIR`). The file tolerates unknown fields and missing
//! fields so older and newer builds can read the same store; unknown fields
//! are dropped on the next save.
//!
//! Loop files live in `<project>/.agents/loops/*.md` and
//! `<home>/.agents/loops/*.md`. Each file is Markdown with an optional
//! frontmatter block between leading `---` lines:
//!
//! ```text
//! ---
//! name: Nightly test sweep
//! description: Runs the unit tests and fixes failures
//! schedule: daily 02:30
//! timezone: local
//! check: cargo test --quiet
//! ---
//! Fix any failing test and summarize what changed.
//! ```
//!
//! Recognised frontmatter keys: `name`, `description`, `schedule`, `timezone`
//! and `check`. `schedule` accepts `daily HH:MM[,HH:MM]`,
//! `weekly mon,wed HH:MM[,HH:MM]`, `once YYYY-MM-DD HH:MM` or a 5-field cron
//! expression (`minute hour day-of-month month day-of-week`). The file body is
//! the prompt. Files are read-only inputs: RustChamber never edits them. A
//! file is identified by the SHA-256 of its bytes; an edit changes the hash
//! and requires approval again before the task may run. Only the explicit
//! `check` field is ever executed as a command.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, FixedOffset, Local, LocalResult, NaiveDate,
    NaiveDateTime, TimeZone, Timelike, Utc,
};
use rchamber_api::models::ModelRef;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const SCHEDULE_VERSION: u32 = 1;
pub const DEFAULT_TIMEZONE: &str = "local";
/// A due slot older than this at scheduler start is recorded as skipped
/// instead of running immediately.
pub const DEFAULT_GRACE_MS: i64 = 60_000;
/// Recent run history kept in the store.
pub const MAX_RUN_HISTORY: usize = 100;
/// Upper bound of check output appended to a prompt.
pub const MAX_CHECK_OUTPUT_BYTES: usize = 16 * 1024;
/// Longest prompt kept when auditing.
const MAX_AUDIT_PROMPT_CHARS: usize = 500;

fn default_version() -> u32 {
    SCHEDULE_VERSION
}

fn default_timezone() -> String {
    DEFAULT_TIMEZONE.to_string()
}

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

/// When a task fires. Times are wall-clock times in the task timezone.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    Daily {
        #[serde(default)]
        times: Vec<String>,
    },
    Weekly {
        /// Monday = 0 … Sunday = 6.
        #[serde(default)]
        weekdays: Vec<u8>,
        #[serde(default)]
        times: Vec<String>,
    },
    Once {
        /// `YYYY-MM-DD`.
        #[serde(default)]
        date: String,
        /// `HH:MM`.
        #[serde(default)]
        time: String,
    },
    Cron {
        #[serde(default)]
        expression: String,
    },
}

impl Default for Schedule {
    fn default() -> Self {
        Self::Daily {
            times: vec!["09:00".into()],
        }
    }
}

/// Where a run delivers its prompt.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskMode {
    #[default]
    New,
    Existing {
        #[serde(default)]
        target: String,
    },
}

/// Lifecycle of one task run.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskRunStatus {
    Idle,
    Running,
    Queued,
    Success,
    Error,
    Skipped,
    Cancelled,
}

impl TaskRunStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Running => "Running",
            Self::Queued => "Queued",
            Self::Success => "Success",
            Self::Error => "Error",
            Self::Skipped => "Skipped",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Queued)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunTrigger {
    Scheduled,
    Manual,
}

/// One persisted scheduled task.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ScheduledTask {
    pub id: String,
    pub name: String,
    /// Project/working directory for new-session runs and checks.
    pub project: Option<String>,
    pub schedule: Schedule,
    pub timezone: String,
    pub prompt: String,
    pub mode: TaskMode,
    pub model: Option<ModelRef>,
    pub agent: Option<String>,
    pub enabled: bool,
    pub run_as_goal: bool,
    pub token_budget: Option<u64>,
    /// Create a fresh Git worktree for every run and start the session there.
    pub worktree: bool,
    /// Optional base revision for per-run worktrees.
    pub worktree_base: Option<String>,
    /// Explicit pre-run check command ("Run only if"); the only command the
    /// scheduler ever executes.
    pub check_command: Option<String>,
    /// Skip the run when the check output hash matches the last sent prompt.
    pub skip_unchanged: bool,
    /// Loop file this task was created from, when any.
    pub source: Option<String>,
    /// SHA-256 of the loop file content the user approved.
    pub loop_sha256: Option<String>,
    // --- runtime state -----------------------------------------------------
    pub created_at: i64,
    pub last_run_at: Option<i64>,
    pub last_status: Option<TaskRunStatus>,
    pub last_error: Option<String>,
    pub last_message: Option<String>,
    pub last_session: Option<String>,
    /// Scheduled slot (epoch ms) already consumed; guarantees a slot never
    /// runs twice across restarts or instances.
    pub last_slot: Option<i64>,
    /// Inbox item id while an existing-session run waits in the queue.
    pub queued_inbox_id: Option<String>,
    /// Session id the queued item belongs to.
    pub queued_session: Option<String>,
    /// SHA-256 of the last check output appended to a prompt.
    pub last_output_hash: Option<String>,
    /// Id of the most recent run record.
    pub last_run_id: Option<String>,
    /// Directory of the most recent per-run worktree, when created.
    pub last_worktree: Option<String>,
}

impl Default for ScheduledTask {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            project: None,
            schedule: Schedule::default(),
            timezone: default_timezone(),
            prompt: String::new(),
            mode: TaskMode::New,
            model: None,
            agent: None,
            enabled: true,
            run_as_goal: false,
            token_budget: None,
            worktree: false,
            worktree_base: None,
            check_command: None,
            skip_unchanged: false,
            source: None,
            loop_sha256: None,
            created_at: 0,
            last_run_at: None,
            last_status: None,
            last_error: None,
            last_message: None,
            last_session: None,
            last_slot: None,
            queued_inbox_id: None,
            queued_session: None,
            last_output_hash: None,
            last_run_id: None,
            last_worktree: None,
        }
    }
}

impl ScheduledTask {
    pub fn title(&self) -> &str {
        let name = self.name.trim();
        if name.is_empty() {
            "Untitled task"
        } else {
            name
        }
    }

    pub fn target_session(&self) -> Option<&str> {
        match &self.mode {
            TaskMode::Existing { target } if !target.trim().is_empty() => Some(target.as_str()),
            _ => None,
        }
    }

    pub fn is_queued(&self) -> bool {
        self.last_status == Some(TaskRunStatus::Queued) && self.queued_inbox_id.is_some()
    }

    pub fn check_command_trimmed(&self) -> Option<&str> {
        self.check_command
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }
}

/// Persisted record of one run attempt.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduledRun {
    pub id: String,
    pub task_id: String,
    pub task_name: String,
    pub slot_ms: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub trigger: RunTrigger,
    pub status: TaskRunStatus,
    pub session_id: Option<String>,
    pub inbox_id: Option<String>,
    pub message: Option<String>,
}

/// Approval fingerprint for one loop file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoopApproval {
    pub path: String,
    pub sha256: String,
    pub approved_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskStore {
    #[serde(default = "default_version")]
    pub version: u32,
    pub tasks: Vec<ScheduledTask>,
    pub runs: Vec<ScheduledRun>,
    pub loops: Vec<LoopApproval>,
}

impl Default for TaskStore {
    fn default() -> Self {
        Self {
            version: SCHEDULE_VERSION,
            tasks: Vec::new(),
            runs: Vec::new(),
            loops: Vec::new(),
        }
    }
}

/// A run selected by the scheduler or by "Run now".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueRun {
    pub run_id: String,
    pub task: ScheduledTask,
    pub slot_ms: i64,
    pub trigger: RunTrigger,
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Parses `HH:MM` (24-hour) into minutes after midnight.
pub fn parse_hhmm(text: &str) -> Option<u32> {
    let (hour, minute) = text.trim().split_once(':')?;
    if hour.len() > 2 || minute.len() != 2 {
        return None;
    }
    let hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

/// Validates a task for saving and running. Returns user-facing messages.
pub fn validate_task(task: &ScheduledTask) -> Vec<String> {
    let mut errors = Vec::new();
    if task.name.trim().is_empty() {
        errors.push("Give the task a name.".to_string());
    }
    if task.prompt.trim().is_empty() {
        errors.push("Write the prompt to send.".to_string());
    }
    if let Err(error) = TimeZoneSpec::parse(&task.timezone) {
        errors.push(error);
    }
    if let TaskMode::Existing { target } = &task.mode
        && target.trim().is_empty()
    {
        errors.push("Pick the existing session to send to.".to_string());
    }
    if task.run_as_goal
        && let Some(budget) = task.token_budget
        && budget == 0
    {
        errors.push("Token budget must be greater than zero.".to_string());
    }
    errors.extend(validate_schedule(&task.schedule));
    if let Some(command) = task.check_command.as_deref()
        && command.trim().len() > 2_000
    {
        errors.push("The check command is too long (2000 characters max).".to_string());
    }
    errors
}

/// Validates only the schedule part of a task.
pub fn validate_schedule(schedule: &Schedule) -> Vec<String> {
    let mut errors = Vec::new();
    match schedule {
        Schedule::Daily { times } => {
            if times.is_empty() {
                errors.push("Add at least one time.".to_string());
            }
            for time in times {
                if parse_hhmm(time).is_none() {
                    errors.push(format!("\"{time}\" is not a valid time (use HH:MM)."));
                }
            }
        }
        Schedule::Weekly { weekdays, times } => {
            if weekdays.is_empty() {
                errors.push("Pick at least one weekday.".to_string());
            }
            if weekdays.iter().any(|day| *day > 6) {
                errors.push("Weekdays must be Monday (0) through Sunday (6).".to_string());
            }
            if times.is_empty() {
                errors.push("Add at least one time.".to_string());
            }
            for time in times {
                if parse_hhmm(time).is_none() {
                    errors.push(format!("\"{time}\" is not a valid time (use HH:MM)."));
                }
            }
        }
        Schedule::Once { date, time } => {
            if NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").is_err() {
                errors.push("Pick a valid date (YYYY-MM-DD).".to_string());
            }
            if parse_hhmm(time).is_none() {
                errors.push("Pick a valid time (HH:MM).".to_string());
            }
        }
        Schedule::Cron { expression } => {
            if let Err(error) = CronSpec::parse(expression) {
                errors.push(error);
            }
        }
    }
    errors
}

// ---------------------------------------------------------------------------
// Timezones
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeZoneSpec {
    Local,
    Utc,
    Fixed(i32),
}

impl TimeZoneSpec {
    /// Accepts `local`, `UTC`, `UTC+HH:MM` / `UTC-HH:MM` (or bare `+HH:MM`).
    pub fn parse(text: &str) -> Result<Self, String> {
        let value = text.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("local") {
            return Ok(Self::Local);
        }
        if value.eq_ignore_ascii_case("utc") || value.eq_ignore_ascii_case("z") {
            return Ok(Self::Utc);
        }
        let rest = value
            .strip_prefix("UTC")
            .or_else(|| value.strip_prefix("utc"))
            .unwrap_or(value);
        let sign = match rest.chars().next() {
            Some('+') => 1,
            Some('-') => -1,
            _ => {
                return Err(format!(
                    "\"{text}\" is not a timezone. Use local, UTC or UTC+HH:MM."
                ));
            }
        };
        let body = &rest[1..];
        let (hours, minutes) = body
            .split_once(':')
            .ok_or_else(|| format!("\"{text}\" is not a timezone. Use local, UTC or UTC+HH:MM."))?;
        let hours: i32 = hours
            .parse()
            .map_err(|_| format!("\"{text}\" is not a timezone. Use local, UTC or UTC+HH:MM."))?;
        let minutes: i32 = minutes
            .parse()
            .map_err(|_| format!("\"{text}\" is not a timezone. Use local, UTC or UTC+HH:MM."))?;
        if hours > 14 || minutes > 59 {
            return Err(format!("\"{text}\" is out of range for a timezone."));
        }
        Ok(Self::Fixed(sign * (hours * 3600 + minutes * 60)))
    }

    /// Converts to whole seconds east of UTC.
    pub fn offset_seconds(self, at_ms: i64) -> i32 {
        match self {
            Self::Utc => 0,
            Self::Fixed(seconds) => seconds,
            Self::Local => DateTime::<Utc>::from_timestamp_millis(at_ms)
                .map(|utc| utc.with_timezone(&Local).offset().local_minus_utc())
                .unwrap_or(0),
        }
    }

    /// Short display label such as `Local (UTC+02:00)` or `UTC`.
    pub fn label(self) -> String {
        let now = Utc::now().timestamp_millis();
        let offset = self.offset_seconds(now);
        let hours = offset / 3600;
        let minutes = (offset.abs() % 3600) / 60;
        let sign = if offset < 0 { '-' } else { '+' };
        let utc = format!("UTC{sign}{hours:02}:{minutes:02}");
        match self {
            Self::Utc => "UTC".to_string(),
            Self::Fixed(_) => utc,
            Self::Local => format!("Local ({utc})"),
        }
    }

    fn zone(self) -> Option<FixedOffset> {
        match self {
            Self::Local => None,
            Self::Utc => FixedOffset::east_opt(0),
            Self::Fixed(seconds) => FixedOffset::east_opt(seconds),
        }
    }

    fn naive_of(self, ms: i64) -> NaiveDateTime {
        match self.zone() {
            Some(offset) => DateTime::<Utc>::from_timestamp_millis(ms)
                .map(|utc| utc.with_timezone(&offset).naive_local())
                .unwrap_or_default(),
            None => DateTime::<Utc>::from_timestamp_millis(ms)
                .map(|utc| utc.with_timezone(&Local).naive_local())
                .unwrap_or_default(),
        }
    }

    fn to_ms(self, naive: NaiveDateTime) -> Option<i64> {
        match self.zone() {
            Some(offset) => offset
                .from_local_datetime(&naive)
                .single()
                .map(|dt| dt.timestamp_millis()),
            None => resolve_local(naive),
        }
    }
}

/// Resolves a local wall-clock time to epoch milliseconds.
///
/// * ambiguous times (clocks falling back) use the earlier instant;
/// * nonexistent times (clocks springing forward) move forward by one hour,
///   so a "daily 02:30" task still runs at 03:30 on that day.
fn resolve_local(naive: NaiveDateTime) -> Option<i64> {
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt.timestamp_millis()),
        LocalResult::Ambiguous(first, second) => Some(first.min(second).timestamp_millis()),
        LocalResult::None => {
            for minutes in [60, 120, 180, 240] {
                let shifted = naive + ChronoDuration::minutes(minutes);
                match Local.from_local_datetime(&shifted) {
                    LocalResult::Single(dt) => return Some(dt.timestamp_millis()),
                    LocalResult::Ambiguous(first, second) => {
                        return Some(first.min(second).timestamp_millis());
                    }
                    LocalResult::None => {}
                }
            }
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Cron
// ---------------------------------------------------------------------------

const MONTH_NAMES: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const DOW_NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

/// Parsed five-field cron expression:
/// `minute hour day-of-month month day-of-week`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CronSpec {
    pub minutes: Vec<u32>,
    pub hours: Vec<u32>,
    pub days_of_month: Vec<u32>,
    pub months: Vec<u32>,
    /// Sunday = 0 … Saturday = 6.
    pub days_of_week: Vec<u32>,
    dom_any: bool,
    dow_any: bool,
}

fn parse_cron_field(
    field: &str,
    min: u32,
    max: u32,
    names: Option<&[&str]>,
) -> Result<Vec<u32>, String> {
    let field = field.trim();
    if field.is_empty() {
        return Err("Cron fields cannot be empty.".to_string());
    }
    let mut values: Vec<u32> = Vec::new();
    for part in field.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("\"{field}\" has an empty list item."));
        }
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step
                    .parse()
                    .map_err(|_| format!("\"{part}\" has an invalid step."))?;
                if step == 0 {
                    return Err(format!("\"{part}\" has a zero step."));
                }
                (range, step)
            }
            None => (part, 1),
        };
        let parse_value = |token: &str| -> Result<u32, String> {
            let token = token.trim().to_ascii_uppercase();
            if let Some(names) = names
                && let Some(index) = names.iter().position(|name| *name == token)
            {
                return Ok(min + index as u32);
            }
            let value: u32 = token
                .parse()
                .map_err(|_| format!("\"{part}\" is not valid in this cron field."))?;
            if value < min || value > max {
                return Err(format!(
                    "\"{part}\" is out of range ({min}-{max}) for this cron field."
                ));
            }
            Ok(value)
        };
        let (start, end) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            let start = parse_value(a)?;
            let end = parse_value(b)?;
            if start > end {
                return Err(format!("\"{part}\" has a reversed range."));
            }
            (start, end)
        } else {
            let value = parse_value(range)?;
            if step != 1 {
                (value, max)
            } else {
                (value, value)
            }
        };
        let mut value = start;
        while value <= end {
            values.push(value);
            value += step;
        }
    }
    values.sort_unstable();
    values.dedup();
    if values.is_empty() {
        return Err(format!("\"{field}\" matches nothing."));
    }
    Ok(values)
}

impl CronSpec {
    pub fn parse(expression: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expression.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(
                "A cron expression needs 5 fields: minute hour day month weekday.".to_string(),
            );
        }
        let minutes =
            parse_cron_field(fields[0], 0, 59, None).map_err(|error| format!("Minute: {error}"))?;
        let hours =
            parse_cron_field(fields[1], 0, 23, None).map_err(|error| format!("Hour: {error}"))?;
        let days_of_month = parse_cron_field(fields[2], 1, 31, None)
            .map_err(|error| format!("Day of month: {error}"))?;
        let months = parse_cron_field(fields[3], 1, 12, Some(&MONTH_NAMES))
            .map_err(|error| format!("Month: {error}"))?;
        let mut days_of_week = parse_cron_field(fields[4], 0, 7, Some(&DOW_NAMES))
            .map_err(|error| format!("Weekday: {error}"))?;
        for day in &mut days_of_week {
            if *day == 7 {
                *day = 0;
            }
        }
        days_of_week.sort_unstable();
        days_of_week.dedup();
        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            dom_any: fields[2].trim().starts_with('*'),
            dow_any: fields[4].trim().starts_with('*'),
        })
    }

    fn day_matches(&self, date: NaiveDate) -> bool {
        let dom_match = self.days_of_month.contains(&date.day());
        let dow_match = self
            .days_of_week
            .contains(&date.weekday().num_days_from_sunday());
        if self.dom_any && self.dow_any {
            true
        } else if self.dom_any {
            dow_match
        } else if self.dow_any {
            dom_match
        } else {
            // Standard cron: when both day fields are restricted either match.
            dom_match || dow_match
        }
    }

    /// Next matching wall-clock minute strictly after `after`.
    pub fn next_after(&self, after: NaiveDateTime) -> Option<NaiveDateTime> {
        let start = (after + ChronoDuration::minutes(1))
            .with_second(0)?
            .with_nanosecond(0)?;
        let first_date = start.date();
        for day_offset in 0..=1461 {
            let date = first_date + ChronoDuration::days(day_offset);
            if !self.months.contains(&date.month()) || !self.day_matches(date) {
                continue;
            }
            for hour in &self.hours {
                for minute in &self.minutes {
                    let candidate = date.and_hms_opt(*hour, *minute, 0)?;
                    if candidate >= start {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Next-run calculation
// ---------------------------------------------------------------------------

fn next_after_with<F>(
    task: &ScheduledTask,
    after_ms: i64,
    tz: TimeZoneSpec,
    local: &F,
) -> Option<i64>
where
    F: Fn(NaiveDateTime) -> Option<i64>,
{
    let to_ms = |naive: NaiveDateTime| -> Option<i64> {
        match tz {
            TimeZoneSpec::Local => local(naive),
            other => other.to_ms(naive),
        }
    };
    match &task.schedule {
        Schedule::Daily { times } => {
            let mut minutes: Vec<u32> = times.iter().filter_map(|time| parse_hhmm(time)).collect();
            minutes.sort_unstable();
            minutes.dedup();
            if minutes.is_empty() {
                return None;
            }
            let base = tz.naive_of(after_ms).date();
            for day_offset in 0..=2 {
                let date = base + ChronoDuration::days(day_offset);
                for minute_of_day in &minutes {
                    let naive = date.and_hms_opt(minute_of_day / 60, minute_of_day % 60, 0)?;
                    if let Some(ms) = to_ms(naive)
                        && ms > after_ms
                    {
                        return Some(ms);
                    }
                }
            }
            None
        }
        Schedule::Weekly { weekdays, times } => {
            let mut minutes: Vec<u32> = times.iter().filter_map(|time| parse_hhmm(time)).collect();
            minutes.sort_unstable();
            minutes.dedup();
            if minutes.is_empty() || weekdays.is_empty() {
                return None;
            }
            let base = tz.naive_of(after_ms).date();
            for day_offset in 0..=8 {
                let date = base + ChronoDuration::days(day_offset);
                if !weekdays.contains(&(date.weekday().num_days_from_monday() as u8)) {
                    continue;
                }
                for minute_of_day in &minutes {
                    let naive = date.and_hms_opt(minute_of_day / 60, minute_of_day % 60, 0)?;
                    if let Some(ms) = to_ms(naive)
                        && ms > after_ms
                    {
                        return Some(ms);
                    }
                }
            }
            None
        }
        Schedule::Once { date, time } => {
            let date = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?;
            let minute_of_day = parse_hhmm(time)?;
            let naive = date.and_hms_opt(minute_of_day / 60, minute_of_day % 60, 0)?;
            let ms = to_ms(naive)?;
            (ms > after_ms).then_some(ms)
        }
        Schedule::Cron { expression } => {
            let spec = CronSpec::parse(expression).ok()?;
            // Iterate candidate wall-clock minutes; DST gaps shift the wall
            // time but never produce a time before `after_ms`.
            let mut cursor = tz.naive_of(after_ms);
            for _ in 0..8 {
                let naive = spec.next_after(cursor)?;
                if let Some(ms) = to_ms(naive)
                    && ms > after_ms
                {
                    return Some(ms);
                }
                cursor = naive;
            }
            None
        }
    }
}

/// Next run strictly after `after_ms`, or `None` when the schedule is invalid
/// or a one-time run is already in the past.
pub fn next_run_after(task: &ScheduledTask, after_ms: i64) -> Option<i64> {
    let tz = TimeZoneSpec::parse(&task.timezone).unwrap_or(TimeZoneSpec::Local);
    next_after_with(task, after_ms, tz, &resolve_local)
}

/// Next `count` run times strictly after `after_ms`.
pub fn next_runs(task: &ScheduledTask, after_ms: i64, count: usize) -> Vec<i64> {
    let mut runs = Vec::new();
    let mut cursor = after_ms;
    for _ in 0..count {
        let Some(next) = next_run_after(task, cursor) else {
            break;
        };
        runs.push(next);
        cursor = next;
    }
    runs
}

/// Human description of a schedule for list rows.
pub fn schedule_summary(task: &ScheduledTask) -> String {
    match &task.schedule {
        Schedule::Daily { times } => format!("Daily at {}", times.join(", ")),
        Schedule::Weekly { weekdays, times } => {
            const NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            let days: Vec<&str> = weekdays
                .iter()
                .filter_map(|day| NAMES.get(*day as usize).copied())
                .collect();
            format!("Weekly on {} at {}", days.join(", "), times.join(", "))
        }
        Schedule::Once { date, time } => format!("Once on {date} at {time}"),
        Schedule::Cron { expression } => format!("Cron {}", expression.trim()),
    }
}

/// Formats an epoch-ms timestamp as a local date/time label.
pub fn format_run_time(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|utc| {
            utc.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_string())
}

// ---------------------------------------------------------------------------
// Schedule text (loop frontmatter)
// ---------------------------------------------------------------------------

/// Parses a compact schedule line used in loop files.
pub fn parse_schedule_text(text: &str) -> Result<Schedule, String> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("daily") {
        let rest = text[5..].trim();
        let times = split_times(rest)?;
        return Ok(Schedule::Daily { times });
    }
    if lower.starts_with("weekly") {
        let rest = text[6..].trim();
        let mut parts = rest.split_whitespace();
        let days = parts.next().unwrap_or("");
        let times = split_times(parts.collect::<Vec<_>>().join(" ").as_str())?;
        let mut weekdays = Vec::new();
        for token in days.split(',') {
            let token = token.trim().to_ascii_lowercase();
            let day = match token.as_str() {
                "mon" | "monday" | "1" => 0,
                "tue" | "tuesday" | "2" => 1,
                "wed" | "wednesday" | "3" => 2,
                "thu" | "thursday" | "4" => 3,
                "fri" | "friday" | "5" => 4,
                "sat" | "saturday" | "6" => 5,
                "sun" | "sunday" | "0" | "7" => 6,
                _ => return Err(format!("\"{token}\" is not a weekday name.")),
            };
            if !weekdays.contains(&day) {
                weekdays.push(day);
            }
        }
        if weekdays.is_empty() {
            return Err(
                "weekly needs at least one weekday (for example: weekly mon,thu 09:00).".into(),
            );
        }
        return Ok(Schedule::Weekly { weekdays, times });
    }
    if lower.starts_with("once") {
        let rest = text[4..].trim();
        let mut parts = rest.split_whitespace();
        let date = parts.next().unwrap_or("").to_string();
        let time = parts.next().unwrap_or("").to_string();
        if parts.next().is_some() {
            return Err("once needs a date and one time (once YYYY-MM-DD HH:MM).".into());
        }
        if date.is_empty() || time.is_empty() {
            return Err("once needs a date and one time (once YYYY-MM-DD HH:MM).".into());
        }
        return Ok(Schedule::Once { date, time });
    }
    if text.is_empty() {
        return Err("schedule is empty.".into());
    }
    Ok(Schedule::Cron {
        expression: text.to_string(),
    })
}

fn split_times(rest: &str) -> Result<Vec<String>, String> {
    let times: Vec<String> = rest
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect();
    if times.is_empty() {
        return Err("at least one time (HH:MM) is required.".into());
    }
    Ok(times)
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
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

fn write_atomic(path: &Path, body: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent).map_err(|error| format!("could not create folder: {error}"))?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, body)
        .map_err(|error| format!("could not write the task store: {error}"))?;
    ensure_private_file(&temp);
    if std::fs::rename(&temp, path).is_err() {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&temp, path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("could not store the task store: {error}")
        })?;
    }
    ensure_private_file(path);
    Ok(())
}

fn generate_id(prefix: &str, now_ms: i64) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{prefix}-{:x}-{:x}-{seq:x}",
        now_ms.max(0),
        std::process::id()
    )
}

impl TaskStore {
    /// Default store folder: `<config dir>`.
    pub fn dir() -> Option<PathBuf> {
        crate::connections::config_dir()
    }

    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join("scheduled.json")
    }

    pub fn load() -> Self {
        Self::dir()
            .map(|dir| Self::load_from(&dir))
            .unwrap_or_default()
    }

    /// Loads from `dir/scheduled.json`. A missing or corrupt file yields an
    /// empty store; a corrupt file is kept beside the new one as `.bak`.
    pub fn load_from(dir: &Path) -> Self {
        let path = Self::path_in(dir);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => return Self::default(),
        };
        match serde_json::from_str::<TaskStore>(&text) {
            Ok(mut store) => {
                if store.version > SCHEDULE_VERSION {
                    tracing::warn!(
                        version = store.version,
                        "scheduled task store was written by a newer version; keeping what is readable"
                    );
                }
                store.version = SCHEDULE_VERSION;
                store
            }
            Err(error) => {
                tracing::warn!(%error, "scheduled task store was unreadable; starting empty");
                let backup = path.with_extension("json.bak");
                let _ = std::fs::copy(&path, backup);
                Self::default()
            }
        }
    }

    pub fn save(&self) -> bool {
        match Self::dir() {
            Some(dir) => self.save_to(&dir),
            None => false,
        }
    }

    pub fn save_to(&self, dir: &Path) -> bool {
        let path = Self::path_in(dir);
        match serde_json::to_vec_pretty(self) {
            Ok(body) => match write_atomic(&path, &body) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, "could not save scheduled tasks");
                    false
                }
            },
            Err(error) => {
                tracing::warn!(%error, "could not encode scheduled tasks");
                false
            }
        }
    }

    pub fn task(&self, id: &str) -> Option<&ScheduledTask> {
        self.tasks.iter().find(|task| task.id == id)
    }

    pub fn task_mut(&mut self, id: &str) -> Option<&mut ScheduledTask> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    /// Inserts or replaces a task. An empty id or `created_at == 0` receives
    /// generated values.
    pub fn upsert(&mut self, mut task: ScheduledTask, now_ms: i64) -> String {
        if task.id.trim().is_empty() {
            task.id = generate_id("task", now_ms);
        }
        if task.created_at <= 0 {
            task.created_at = now_ms;
        }
        let id = task.id.clone();
        if let Some(existing) = self.tasks.iter_mut().find(|existing| existing.id == id) {
            *existing = task;
        } else {
            self.tasks.push(task);
        }
        id
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.tasks.len();
        self.tasks.retain(|task| task.id != id);
        self.runs.retain(|run| run.task_id != id);
        self.tasks.len() != before
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        let Some(task) = self.task_mut(id) else {
            return false;
        };
        task.enabled = enabled;
        true
    }

    /// Loop approval check for the exact file content hash.
    pub fn loop_approved(&self, path: &str, sha256: &str) -> bool {
        self.loops
            .iter()
            .any(|approval| approval.path == path && approval.sha256 == sha256)
    }

    pub fn approve_loop(&mut self, path: &str, sha256: &str, now_ms: i64) {
        if let Some(existing) = self.loops.iter_mut().find(|item| item.path == path) {
            existing.sha256 = sha256.to_string();
            existing.approved_at = now_ms;
        } else {
            self.loops.push(LoopApproval {
                path: path.to_string(),
                sha256: sha256.to_string(),
                approved_at: now_ms,
            });
        }
    }

    /// Selects due runs and records missed slots as skipped.
    ///
    /// For each enabled task the latest scheduled slot at or before `now_ms`
    /// that is newer than the task's consumed slot is considered. Slots older
    /// than `grace_ms` are not run: they are recorded as skipped because
    /// RustChamber was not open at the scheduled time. The slot is consumed
    /// before returning, so the same slot can never run twice.
    pub fn take_due(&mut self, now_ms: i64, grace_ms: i64) -> Vec<DueRun> {
        let mut due = Vec::new();
        let now = now_ms;
        for task in &mut self.tasks {
            if !task.enabled || task.last_status == Some(TaskRunStatus::Running) {
                continue;
            }
            let mut cursor = task.last_slot.unwrap_or(task.created_at);
            if cursor <= 0 {
                cursor = now - 1;
            }
            let mut latest: Option<i64> = None;
            for _ in 0..2000 {
                let Some(slot) = next_run_after(task, cursor) else {
                    break;
                };
                if slot > now {
                    break;
                }
                latest = Some(slot);
                cursor = slot;
            }
            let Some(slot) = latest else {
                continue;
            };
            if task.last_slot.is_some_and(|last| slot <= last) {
                continue;
            }
            let run_id = generate_id("run", now);
            if now - slot > grace_ms.max(0) {
                task.last_slot = Some(slot);
                task.last_run_at = Some(slot);
                task.last_status = Some(TaskRunStatus::Skipped);
                task.last_error = None;
                task.last_message =
                    Some("Skipped: RustChamber was not open at the scheduled time.".into());
                task.last_run_id = Some(run_id.clone());
                self.runs.push(ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    task_name: task.title().to_string(),
                    slot_ms: slot,
                    started_at: now,
                    finished_at: Some(now),
                    trigger: RunTrigger::Scheduled,
                    status: TaskRunStatus::Skipped,
                    session_id: None,
                    inbox_id: None,
                    message: task.last_message.clone(),
                });
            } else {
                task.last_slot = Some(slot);
                task.last_run_at = Some(slot);
                task.last_status = Some(TaskRunStatus::Running);
                task.last_error = None;
                task.last_message = None;
                task.queued_inbox_id = None;
                task.queued_session = None;
                task.last_run_id = Some(run_id.clone());
                self.runs.push(ScheduledRun {
                    id: run_id.clone(),
                    task_id: task.id.clone(),
                    task_name: task.title().to_string(),
                    slot_ms: slot,
                    started_at: now,
                    finished_at: None,
                    trigger: RunTrigger::Scheduled,
                    status: TaskRunStatus::Running,
                    session_id: None,
                    inbox_id: None,
                    message: None,
                });
                due.push(DueRun {
                    run_id,
                    task: task.clone(),
                    slot_ms: slot,
                    trigger: RunTrigger::Scheduled,
                });
            }
        }
        self.trim_runs();
        due
    }

    /// Recovers runs that were still marked running when the app last closed.
    /// They are recorded as skipped with an explanation instead of being
    /// retried, because a new process cannot know how far the old run got.
    pub fn recover_running(&mut self, now_ms: i64) -> usize {
        let mut recovered = 0;
        for task in &mut self.tasks {
            if task.last_status != Some(TaskRunStatus::Running) {
                continue;
            }
            task.last_status = Some(TaskRunStatus::Skipped);
            task.last_message = Some(
                "Interrupted: RustChamber closed before this run finished. It was not retried."
                    .into(),
            );
            if let Some(run_id) = task.last_run_id.clone()
                && let Some(run) = self.runs.iter_mut().find(|run| run.id == run_id)
            {
                run.status = TaskRunStatus::Skipped;
                run.finished_at = Some(now_ms);
                run.message = task.last_message.clone();
            }
            recovered += 1;
        }
        recovered
    }

    /// Starts an explicit "Run now" run. Returns `None` when the task does not
    /// exist or is already running.
    pub fn begin_manual_run(&mut self, task_id: &str, now_ms: i64) -> Option<DueRun> {
        let task = self.task_mut(task_id)?;
        if task.last_status == Some(TaskRunStatus::Running) {
            return None;
        }
        let run_id = generate_id("run", now_ms);
        task.last_status = Some(TaskRunStatus::Running);
        task.last_run_at = Some(now_ms);
        task.last_error = None;
        task.last_message = None;
        task.queued_inbox_id = None;
        task.queued_session = None;
        task.last_run_id = Some(run_id.clone());
        let snapshot = task.clone();
        self.runs.push(ScheduledRun {
            id: run_id.clone(),
            task_id: snapshot.id.clone(),
            task_name: snapshot.title().to_string(),
            slot_ms: now_ms,
            started_at: now_ms,
            finished_at: None,
            trigger: RunTrigger::Manual,
            status: TaskRunStatus::Running,
            session_id: None,
            inbox_id: None,
            message: None,
        });
        self.trim_runs();
        Some(DueRun {
            run_id,
            task: snapshot,
            slot_ms: now_ms,
            trigger: RunTrigger::Manual,
        })
    }

    /// Outcome reported by a run task.
    pub fn finish_run(&mut self, outcome: RunOutcome) {
        let now = outcome.finished_at;
        if let Some(run) = self.runs.iter_mut().find(|run| run.id == outcome.run_id) {
            run.status = outcome.status;
            run.finished_at = Some(now);
            run.session_id = outcome.session_id.clone();
            run.inbox_id = outcome.inbox_id.clone();
            run.message = outcome.message.clone();
        }
        let Some(task) = self.task_mut(&outcome.task_id) else {
            return;
        };
        if task.last_run_id.as_deref() != Some(outcome.run_id.as_str()) {
            // A newer run started meanwhile; keep its state.
            return;
        }
        task.last_status = Some(outcome.status);
        task.last_message = outcome.message.clone();
        task.last_error = if outcome.status == TaskRunStatus::Error {
            outcome.message.clone()
        } else {
            None
        };
        if let Some(session) = outcome.session_id.clone() {
            task.last_session = Some(session);
        }
        if let Some(worktree) = outcome.worktree.clone() {
            task.last_worktree = Some(worktree);
        }
        if let Some(hash) = outcome.output_hash.clone() {
            task.last_output_hash = Some(hash);
        }
        if outcome.status == TaskRunStatus::Queued {
            task.queued_inbox_id = outcome.inbox_id.clone();
            task.queued_session = outcome.session_id.clone();
        } else {
            task.queued_inbox_id = None;
            task.queued_session = None;
        }
    }

    /// Clears queued state for a task whose inbox item was cancelled.
    pub fn cancel_queued(&mut self, task_id: &str, now_ms: i64) -> bool {
        let Some(task) = self.task_mut(task_id) else {
            return false;
        };
        if !task.is_queued() {
            return false;
        }
        task.queued_inbox_id = None;
        task.queued_session = None;
        task.last_status = Some(TaskRunStatus::Cancelled);
        task.last_message = Some("Removed from the session queue.".into());
        if let Some(run_id) = task.last_run_id.clone()
            && let Some(run) = self.runs.iter_mut().find(|run| run.id == run_id)
        {
            run.status = TaskRunStatus::Cancelled;
            run.finished_at = Some(now_ms);
            run.message = Some("Removed from the session queue.".into());
        }
        true
    }

    /// Marks queued items for `session_id` as delivered when the server
    /// reports the inbox delivered.
    pub fn mark_delivered(&mut self, session_id: &str, now_ms: i64) -> bool {
        let mut changed = false;
        for task in &mut self.tasks {
            if task.last_status == Some(TaskRunStatus::Queued)
                && task.queued_session.as_deref() == Some(session_id)
            {
                task.queued_inbox_id = None;
                task.queued_session = None;
                task.last_status = Some(TaskRunStatus::Success);
                task.last_message = Some("Delivered from the queue.".into());
                if let Some(run_id) = task.last_run_id.clone()
                    && let Some(run) = self.runs.iter_mut().find(|run| run.id == run_id)
                {
                    run.status = TaskRunStatus::Success;
                    run.finished_at = Some(now_ms);
                    run.inbox_id = None;
                    run.message = Some("Delivered from the queue.".into());
                }
                changed = true;
            }
        }
        changed
    }

    /// Expires queued items that are no longer present in a freshly loaded
    /// inbox for `session_id`.
    pub fn prune_queued(&mut self, session_id: &str, inbox_ids: &[String]) -> bool {
        let mut changed = false;
        for task in &mut self.tasks {
            if task.last_status == Some(TaskRunStatus::Queued)
                && task.queued_session.as_deref() == Some(session_id)
                && task
                    .queued_inbox_id
                    .as_ref()
                    .is_some_and(|id| !inbox_ids.contains(id))
            {
                task.queued_inbox_id = None;
                task.queued_session = None;
                task.last_status = Some(TaskRunStatus::Success);
                task.last_message = Some("Left the session queue.".into());
                changed = true;
            }
        }
        changed
    }

    /// Tasks whose latest run ended within the recent window, newest first.
    pub fn task_runs(&self, task_id: &str) -> Vec<&ScheduledRun> {
        self.runs
            .iter()
            .rev()
            .filter(|run| run.task_id == task_id)
            .collect()
    }

    fn trim_runs(&mut self) {
        if self.runs.len() > MAX_RUN_HISTORY {
            let excess = self.runs.len() - MAX_RUN_HISTORY;
            self.runs.drain(0..excess);
        }
    }

    /// Earliest next run across enabled tasks, used to size the wake timer.
    pub fn next_wake_ms(&self, now_ms: i64) -> Option<i64> {
        self.tasks
            .iter()
            .filter(|task| task.enabled && task.last_status != Some(TaskRunStatus::Running))
            .filter_map(|task| next_run_after(task, now_ms))
            .min()
    }
}

/// Result of one run dispatched to a background task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOutcome {
    pub run_id: String,
    pub task_id: String,
    pub finished_at: i64,
    pub status: TaskRunStatus,
    pub session_id: Option<String>,
    pub inbox_id: Option<String>,
    pub message: Option<String>,
    pub output_hash: Option<String>,
    pub worktree: Option<String>,
}

// ---------------------------------------------------------------------------
// Loop files
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopScope {
    Project,
    Global,
}

impl LoopScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Project => "Project",
            Self::Global => "Global",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopFile {
    pub path: String,
    pub scope: LoopScope,
    pub name: String,
    pub description: String,
    pub schedule: Option<String>,
    pub timezone: Option<String>,
    pub check: Option<String>,
    pub prompt: String,
    pub raw: String,
    pub sha256: String,
}

/// Hex SHA-256 of arbitrary bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(home));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(profile));
    }
    directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf())
}

/// Parses one loop Markdown document.
pub fn parse_loop_file(path: &Path, scope: LoopScope, raw: &str) -> LoopFile {
    let sha256 = sha256_hex(raw.as_bytes());
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let normalized = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let lines: Vec<&str> = normalized.lines().collect();
    let mut body_start = 0;
    if lines.first().is_some_and(|line| line.trim() == "---")
        && let Some(close) = lines
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(index, line)| (line.trim() == "---").then_some(index))
    {
        for line in &lines[1..close] {
            if let Some((key, value)) = line.split_once(':') {
                let key = key.trim().to_ascii_lowercase();
                let mut value = value.trim().to_string();
                if value.len() >= 2
                    && ((value.starts_with('"') && value.ends_with('"'))
                        || (value.starts_with('\'') && value.ends_with('\'')))
                {
                    value = value[1..value.len() - 1].to_string();
                }
                fields.insert(key, value);
            }
        }
        body_start = close + 1;
    }
    let body = lines[body_start..].join("\n");
    finish_loop(path, scope, raw, sha256, fields, body)
}

fn finish_loop(
    path: &Path,
    scope: LoopScope,
    raw: &str,
    sha256: String,
    fields: BTreeMap<String, String>,
    body: String,
) -> LoopFile {
    let fallback_name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "Loop".into());
    let name = fields
        .get("name")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback_name);
    LoopFile {
        path: path.to_string_lossy().to_string(),
        scope,
        name,
        description: fields.get("description").cloned().unwrap_or_default(),
        schedule: fields
            .get("schedule")
            .cloned()
            .filter(|value| !value.trim().is_empty()),
        timezone: fields
            .get("timezone")
            .cloned()
            .filter(|value| !value.trim().is_empty()),
        check: fields
            .get("check")
            .cloned()
            .filter(|value| !value.trim().is_empty()),
        prompt: body.trim().to_string(),
        raw: raw.to_string(),
        sha256,
    }
}

/// Discovers loop files for a project and the current user.
pub fn discover_loops(project_dir: Option<&str>) -> Vec<LoopFile> {
    let mut files = Vec::new();
    if let Some(dir) = project_dir.filter(|dir| !dir.trim().is_empty()) {
        files.extend(discover_loops_in(
            &Path::new(dir).join(".agents").join("loops"),
            LoopScope::Project,
        ));
    }
    if let Some(home) = home_dir() {
        files.extend(discover_loops_in(
            &home.join(".agents").join("loops"),
            LoopScope::Global,
        ));
    }
    files
}

pub fn discover_loops_in(dir: &Path, scope: LoopScope) -> Vec<LoopFile> {
    let mut paths: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            })
            .collect(),
        Err(_) => return Vec::new(),
    };
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let raw = std::fs::read_to_string(&path).ok()?;
            Some(parse_loop_file(&path, scope, &raw))
        })
        .collect()
}

/// Applies loop-file content to a task. Keeps the task id, delivery mode,
/// model, agent, goal and worktree settings. Returns true when something
/// changed.
pub fn sync_task_from_loop(task: &mut ScheduledTask, file: &LoopFile) -> bool {
    let before = task.clone();
    task.source = Some(file.path.clone());
    task.loop_sha256 = Some(file.sha256.clone());
    task.name = file.name.clone();
    if !file.prompt.trim().is_empty() {
        task.prompt = file.prompt.clone();
    }
    if let Some(text) = file.schedule.as_deref()
        && let Ok(schedule) = parse_schedule_text(text)
        && validate_schedule(&schedule).is_empty()
    {
        task.schedule = schedule;
    }
    if let Some(timezone) = file.timezone.as_deref()
        && TimeZoneSpec::parse(timezone).is_ok()
    {
        task.timezone = timezone.to_string();
    }
    task.check_command = file.check.clone();
    task.skip_unchanged = file.check.is_some();
    *task != before
}

/// Reads a loop file from disk and returns its current bytes hash.
pub fn loop_sha256(path: &str) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| sha256_hex(&bytes))
}

/// Reads and parses one loop file from disk.
pub fn read_loop_file(path: &str) -> Option<LoopFile> {
    let raw = std::fs::read_to_string(path).ok()?;
    Some(parse_loop_file(Path::new(path), LoopScope::Project, &raw))
}

/// Whether a loop-backed task may run right now. The file must still exist
/// and its current hash must equal the approved fingerprint saved on the
/// task; any edit therefore requires approval again.
pub fn loop_run_check(task: &ScheduledTask) -> Result<(), String> {
    let Some(source) = task.source.as_deref() else {
        return Ok(());
    };
    let Some(sha) = loop_sha256(source) else {
        return Err("The loop file could not be read. Approve it again or remove the task.".into());
    };
    let approved = task.loop_sha256.as_deref().unwrap_or_default();
    if approved.is_empty() || approved != sha {
        return Err("The loop file changed. Approve it again before it can run.".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Check gate
// ---------------------------------------------------------------------------

/// Result of running the explicit check command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckOutcome {
    pub exit_code: Option<i32>,
    pub output: String,
    pub timed_out: bool,
    pub error: Option<String>,
}

/// What the gate decides for one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateDecision {
    Run {
        prompt: String,
        output_hash: Option<String>,
    },
    Skip {
        reason: String,
    },
    Error(String),
}

fn truncate_chars(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… [output truncated]", &text[..end])
}

/// Appends check output to the prompt in a fenced block.
pub fn with_check_output(prompt: &str, output: &str) -> String {
    let output = truncate_chars(output.trim(), MAX_CHECK_OUTPUT_BYTES);
    format!(
        "{}\n\nOutput of the pre-run check command:\n~~~text\n{}\n~~~",
        prompt.trim_end(),
        output
    )
}

/// Applies the task's check gate.
///
/// * no check command → run with the prompt unchanged;
/// * check failed to start or timed out → error;
/// * empty output → skip (nothing to do);
/// * exit code 1 → skip (the check reports nothing to do);
/// * `skip_unchanged` and the output hash equals the last sent hash → skip;
/// * otherwise run with the output appended to the prompt.
pub fn gate_task(task: &ScheduledTask, check: Option<&CheckOutcome>) -> GateDecision {
    let Some(command) = task.check_command_trimmed() else {
        return GateDecision::Run {
            prompt: task.prompt.clone(),
            output_hash: None,
        };
    };
    let Some(outcome) = check else {
        return GateDecision::Error(format!("The check command \"{command}\" did not run."));
    };
    if let Some(error) = &outcome.error {
        return GateDecision::Error(format!("The check command failed to start: {error}"));
    }
    if outcome.timed_out {
        return GateDecision::Error("The check command timed out.".into());
    }
    let output = outcome.output.trim();
    if output.is_empty() {
        return GateDecision::Skip {
            reason: "Skipped: the check command returned no output.".into(),
        };
    }
    if outcome.exit_code == Some(1) {
        return GateDecision::Skip {
            reason: "Skipped: the check command exited with 1 (nothing to do).".into(),
        };
    }
    let hash = sha256_hex(output.as_bytes());
    if task.skip_unchanged && task.last_output_hash.as_deref() == Some(hash.as_str()) {
        return GateDecision::Skip {
            reason: "Skipped: the check output has not changed since the last run.".into(),
        };
    }
    GateDecision::Run {
        prompt: with_check_output(&task.prompt, output),
        output_hash: Some(hash),
    }
}

/// Redacted excerpt of a prompt for audit details.
pub fn audit_prompt(prompt: &str) -> String {
    let mut excerpt: String = prompt.trim().chars().take(MAX_AUDIT_PROMPT_CHARS).collect();
    if prompt.trim().chars().count() > MAX_AUDIT_PROMPT_CHARS {
        excerpt.push('…');
    }
    rchamber_trust::redact_text(&excerpt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utc_ms(text: &str) -> i64 {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M")
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }

    fn daily(times: &[&str]) -> ScheduledTask {
        ScheduledTask {
            id: "t1".into(),
            name: "Daily".into(),
            prompt: "Do the thing".into(),
            schedule: Schedule::Daily {
                times: times.iter().map(|value| value.to_string()).collect(),
            },
            timezone: "UTC".into(),
            created_at: utc_ms("2026-01-01 00:00"),
            ..ScheduledTask::default()
        }
    }

    #[test]
    fn schema_round_trips_every_schedule_and_mode() {
        let task = ScheduledTask {
            id: "task-1".into(),
            name: "Nightly".into(),
            project: Some("/repo".into()),
            schedule: Schedule::Weekly {
                weekdays: vec![0, 2, 4],
                times: vec!["09:00".into(), "17:30".into()],
            },
            timezone: "UTC+02:00".into(),
            prompt: "Run tests".into(),
            mode: TaskMode::Existing {
                target: "ses_abc".into(),
            },
            model: Some(ModelRef {
                id: "gpt".into(),
                provider_id: "openai".into(),
                variant: Some("high".into()),
            }),
            agent: Some("build".into()),
            enabled: true,
            run_as_goal: true,
            token_budget: Some(50_000),
            worktree: true,
            worktree_base: Some("main".into()),
            check_command: Some("cargo test -q".into()),
            skip_unchanged: true,
            source: Some("/repo/.agents/loops/nightly.md".into()),
            created_at: 10,
            ..ScheduledTask::default()
        };
        let text = serde_json::to_string(&task).unwrap();
        let back: ScheduledTask = serde_json::from_str(&text).unwrap();
        assert_eq!(back, task);
        for schedule in [
            Schedule::Daily {
                times: vec!["08:00".into()],
            },
            Schedule::Once {
                date: "2026-05-01".into(),
                time: "12:00".into(),
            },
            Schedule::Cron {
                expression: "*/5 * * * *".into(),
            },
        ] {
            let mut variant = task.clone();
            variant.mode = TaskMode::New;
            variant.schedule = schedule;
            variant.worktree = false;
            let round: ScheduledTask =
                serde_json::from_str(&serde_json::to_string(&variant).unwrap()).unwrap();
            assert_eq!(round, variant);
        }
    }

    #[test]
    fn unknown_fields_are_tolerated_and_missing_fields_default() {
        let value = json!({
            "id": "t1",
            "name": "Legacy",
            "prompt": "Hi",
            "futureField": { "x": 1 },
            "schedule": { "kind": "daily", "times": ["07:00"], "extra": true }
        });
        let task: ScheduledTask = serde_json::from_value(value).unwrap();
        assert_eq!(task.name, "Legacy");
        assert_eq!(task.timezone, "local");
        assert!(task.enabled);
        assert_eq!(task.mode, TaskMode::New);
        assert!(!task.run_as_goal);
        let store: TaskStore = serde_json::from_value(json!({ "tasks": [task] })).unwrap();
        assert_eq!(store.tasks.len(), 1);
        assert_eq!(store.version, SCHEDULE_VERSION);
    }

    #[test]
    fn validation_reports_bad_cron_times_prompt_and_target() {
        let mut task = daily(&[]);
        task.prompt = "  ".into();
        task.schedule = Schedule::Cron {
            expression: "not a cron".into(),
        };
        let errors = validate_task(&task).join(" | ");
        assert!(errors.contains("name") || errors.contains("prompt"));
        assert!(errors.contains("cron"));
        assert!(errors.contains("Write the prompt"));

        let bad = daily(&["25:00", "09:00"]);
        assert!(validate_task(&bad).iter().any(|e| e.contains("25:00")));
        let good = daily(&["09:00", "17:30"]);
        assert!(validate_task(&good).is_empty());

        let mut existing = daily(&["09:00"]);
        existing.mode = TaskMode::Existing { target: " ".into() };
        existing.token_budget = Some(0);
        existing.run_as_goal = true;
        existing.timezone = "Mars/Olympus".into();
        let errors = validate_task(&existing).join(" | ");
        assert!(errors.contains("existing session"));
        assert!(errors.contains("budget"));
        assert!(errors.contains("timezone"));

        let once = ScheduledTask {
            schedule: Schedule::Once {
                date: "2026-02-30".into(),
                time: "10:00".into(),
            },
            ..daily(&["09:00"])
        };
        assert!(validate_task(&once).iter().any(|e| e.contains("date")));

        let weekly = ScheduledTask {
            schedule: Schedule::Weekly {
                weekdays: vec![],
                times: vec!["09:00".into()],
            },
            ..daily(&["09:00"])
        };
        assert!(validate_task(&weekly).iter().any(|e| e.contains("weekday")));
    }

    #[test]
    fn timezone_parsing_and_labels() {
        assert_eq!(TimeZoneSpec::parse("local").unwrap(), TimeZoneSpec::Local);
        assert_eq!(TimeZoneSpec::parse("").unwrap(), TimeZoneSpec::Local);
        assert_eq!(TimeZoneSpec::parse("UTC").unwrap(), TimeZoneSpec::Utc);
        assert_eq!(
            TimeZoneSpec::parse("UTC+05:30").unwrap(),
            TimeZoneSpec::Fixed(19_800)
        );
        assert_eq!(
            TimeZoneSpec::parse("-04:00").unwrap(),
            TimeZoneSpec::Fixed(-14_400)
        );
        assert!(TimeZoneSpec::parse("Europe/Paris").is_err());
        assert_eq!(TimeZoneSpec::Utc.label(), "UTC");
        assert!(
            TimeZoneSpec::parse("UTC+02:00")
                .unwrap()
                .label()
                .contains("+02:00")
        );
    }

    #[test]
    fn cron_parses_fields_and_rejects_bad_expressions() {
        let spec = CronSpec::parse("*/15 9-10 * JAN-MAR mon-fri").unwrap();
        assert_eq!(spec.minutes, vec![0, 15, 30, 45]);
        assert_eq!(spec.hours, vec![9, 10]);
        assert_eq!(spec.months, vec![1, 2, 3]);
        assert_eq!(spec.days_of_week, vec![1, 2, 3, 4, 5]);
        let sunday = CronSpec::parse("0 0 * * 7").unwrap();
        assert_eq!(sunday.days_of_week, vec![0]);
        for bad in [
            "* * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "5-1 * * * *",
            "a * * * *",
        ] {
            assert!(CronSpec::parse(bad).is_err(), "{bad} should fail");
        }
        let spec = CronSpec::parse("0 12 1 * 1").unwrap();
        // 2026-06-01 is a Monday: both day-of-month and weekday match.
        let next = spec
            .next_after(
                NaiveDate::from_ymd_opt(2026, 6, 1)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(next.to_string(), "2026-06-01 12:00:00");
        // 2026-09-01 is a Tuesday: day-of-month alone matches (OR rule).
        let next = spec
            .next_after(
                NaiveDate::from_ymd_opt(2026, 8, 31)
                    .unwrap()
                    .and_hms_opt(23, 0, 0)
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(next.to_string(), "2026-09-01 12:00:00");
        assert!(
            CronSpec::parse("0 0 31 2 *")
                .unwrap()
                .next_after(
                    NaiveDate::from_ymd_opt(2026, 1, 1)
                        .unwrap()
                        .and_hms_opt(0, 0, 0)
                        .unwrap()
                )
                .is_none()
        );
    }

    #[test]
    fn next_runs_for_daily_weekly_once_and_cron() {
        let daily_task = daily(&["17:30", "09:00"]);
        assert_eq!(
            next_run_after(&daily_task, utc_ms("2026-03-01 10:00")),
            Some(utc_ms("2026-03-01 17:30"))
        );
        assert_eq!(
            next_run_after(&daily_task, utc_ms("2026-03-01 17:30")),
            Some(utc_ms("2026-03-02 09:00"))
        );
        let preview = next_runs(&daily_task, utc_ms("2026-03-01 10:00"), 5);
        assert_eq!(
            preview,
            vec![
                utc_ms("2026-03-01 17:30"),
                utc_ms("2026-03-02 09:00"),
                utc_ms("2026-03-02 17:30"),
                utc_ms("2026-03-03 09:00"),
                utc_ms("2026-03-03 17:30"),
            ]
        );

        let mut weekly = daily(&["09:00"]);
        weekly.schedule = Schedule::Weekly {
            weekdays: vec![0, 4], // Monday, Friday
            times: vec!["09:00".into()],
        };
        // 2026-03-04 is a Wednesday; next is Friday 2026-03-06.
        assert_eq!(
            next_run_after(&weekly, utc_ms("2026-03-04 10:00")),
            Some(utc_ms("2026-03-06 09:00"))
        );

        let mut once = daily(&["09:00"]);
        once.schedule = Schedule::Once {
            date: "2026-03-05".into(),
            time: "08:15".into(),
        };
        assert_eq!(
            next_run_after(&once, utc_ms("2026-03-04 10:00")),
            Some(utc_ms("2026-03-05 08:15"))
        );
        assert_eq!(next_run_after(&once, utc_ms("2026-03-05 08:15")), None);
        assert!(next_runs(&once, utc_ms("2026-03-04 10:00"), 5).len() == 1);

        let mut cron = daily(&["09:00"]);
        cron.schedule = Schedule::Cron {
            expression: "*/15 9-10 * * 1-5".into(),
        };
        // 2026-03-06 is a Friday.
        let runs = next_runs(&cron, utc_ms("2026-03-06 09:50"), 5);
        assert_eq!(
            runs,
            vec![
                utc_ms("2026-03-06 10:00"),
                utc_ms("2026-03-06 10:15"),
                utc_ms("2026-03-06 10:30"),
                utc_ms("2026-03-06 10:45"),
                utc_ms("2026-03-09 09:00"),
            ]
        );
        assert!(next_run_after(&daily(&[]), utc_ms("2026-03-06 09:50")).is_none());
        assert!(next_runs(&daily(&["bad"]), utc_ms("2026-03-06 09:50"), 5).is_empty());
    }

    #[test]
    fn dst_gap_shifts_forward_and_fold_settles_once() {
        // Synthetic local clock: 2026-03-08 02:00–02:59 does not exist (spring
        // forward), and 2026-11-01 01:00–01:59 happens twice (fall back).
        let local = |naive: NaiveDateTime| -> Option<i64> {
            let gap_start = NaiveDate::from_ymd_opt(2026, 3, 8)
                .unwrap()
                .and_hms_opt(2, 0, 0)
                .unwrap();
            let gap_end = gap_start + ChronoDuration::hours(1);
            let fold_start = NaiveDate::from_ymd_opt(2026, 11, 1)
                .unwrap()
                .and_hms_opt(1, 0, 0)
                .unwrap();
            let fold_end = fold_start + ChronoDuration::hours(1);
            if naive >= gap_start && naive < gap_end {
                // Nonexistent wall time: shift forward by the gap size.
                return Some(
                    (naive + ChronoDuration::hours(1))
                        .and_utc()
                        .timestamp_millis(),
                );
            }
            if naive >= fold_start && naive < fold_end {
                // Ambiguous: earlier instant wins.
                return Some(
                    (naive - ChronoDuration::hours(1))
                        .and_utc()
                        .timestamp_millis(),
                );
            }
            Some(naive.and_utc().timestamp_millis())
        };
        let task = ScheduledTask {
            timezone: "local".into(),
            ..daily(&["02:30"])
        };
        let after = NaiveDate::from_ymd_opt(2026, 3, 7)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        let next = next_after_with(&task, after, TimeZoneSpec::Local, &local).unwrap();
        // 02:30 does not exist on 2026-03-08; the run lands on 03:30.
        let expect = NaiveDate::from_ymd_opt(2026, 3, 8)
            .unwrap()
            .and_hms_opt(3, 30, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        assert_eq!(next, expect);
        let following = next_after_with(&task, next, TimeZoneSpec::Local, &local).unwrap();
        assert_eq!(
            following,
            NaiveDate::from_ymd_opt(2026, 3, 9)
                .unwrap()
                .and_hms_opt(2, 30, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis()
        );

        let fold_task = ScheduledTask {
            timezone: "local".into(),
            ..daily(&["01:30"])
        };
        let before_fold = NaiveDate::from_ymd_opt(2026, 10, 31)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        let first = next_after_with(&fold_task, before_fold, TimeZoneSpec::Local, &local).unwrap();
        // Earlier instant of 01:30 (which is 00:30 UTC under the synthetic fold).
        assert_eq!(
            first,
            NaiveDateTime::parse_from_str("2026-11-01 00:30", "%Y-%m-%d %H:%M")
                .unwrap()
                .and_utc()
                .timestamp_millis()
        );
        // After that instant the slot is consumed: next is the following day.
        let second = next_after_with(&fold_task, first, TimeZoneSpec::Local, &local).unwrap();
        assert_eq!(
            second,
            NaiveDate::from_ymd_opt(2026, 11, 2)
                .unwrap()
                .and_hms_opt(1, 30, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis()
        );
    }

    #[test]
    fn fixed_offset_and_daily_cross_midnight_in_utc() {
        let task = ScheduledTask {
            timezone: "UTC+02:00".into(),
            ..daily(&["09:00"])
        };
        // 09:00 at UTC+02:00 is 07:00 UTC.
        assert_eq!(
            next_run_after(&task, utc_ms("2026-03-01 06:00")),
            Some(utc_ms("2026-03-01 07:00"))
        );
        assert_eq!(
            next_run_after(&task, utc_ms("2026-03-01 07:00")),
            Some(utc_ms("2026-03-02 07:00"))
        );
        assert!(format_run_time(utc_ms("2026-03-01 07:00")).len() >= 16);
    }

    #[test]
    fn schedule_text_parses_all_loop_forms() {
        assert_eq!(
            parse_schedule_text("daily 09:00, 17:30").unwrap(),
            Schedule::Daily {
                times: vec!["09:00".into(), "17:30".into()]
            }
        );
        assert_eq!(
            parse_schedule_text("weekly mon,thu 08:00").unwrap(),
            Schedule::Weekly {
                weekdays: vec![0, 3],
                times: vec!["08:00".into()]
            }
        );
        assert_eq!(
            parse_schedule_text("once 2026-04-01 10:00").unwrap(),
            Schedule::Once {
                date: "2026-04-01".into(),
                time: "10:00".into()
            }
        );
        assert_eq!(
            parse_schedule_text("*/10 * * * *").unwrap(),
            Schedule::Cron {
                expression: "*/10 * * * *".into()
            }
        );
        assert!(parse_schedule_text("daily").is_err());
        assert!(parse_schedule_text("weekly funday 09:00").is_err());
        assert!(parse_schedule_text("once").is_err());
        assert!(parse_schedule_text("").is_err());
    }

    #[test]
    fn store_round_trips_and_handles_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = TaskStore::default();
        let id = store.upsert(daily(&["09:00"]), 100);
        assert_eq!(id, "t1");
        store.approve_loop("/loops/a.md", "abc", 5);
        assert!(store.loop_approved("/loops/a.md", "abc"));
        assert!(!store.loop_approved("/loops/a.md", "def"));
        assert!(store.save_to(dir.path()));
        let loaded = TaskStore::load_from(dir.path());
        assert_eq!(loaded.tasks.len(), 1);
        assert_eq!(loaded.tasks[0].name, "Daily");
        assert!(loaded.loop_approved("/loops/a.md", "abc"));

        assert!(
            !TaskStore::load_from(&dir.path().join("missing"))
                .tasks
                .len()
                > 0
        );

        std::fs::write(TaskStore::path_in(dir.path()), b"{ not json").unwrap();
        let recovered = TaskStore::load_from(dir.path());
        assert!(recovered.tasks.is_empty());
        assert!(dir.path().join("scheduled.json.bak").exists());
    }

    #[test]
    fn due_runs_dedupe_slots_and_skip_missed() {
        let mut store = TaskStore::default();
        let task = ScheduledTask {
            timezone: "UTC".into(),
            created_at: utc_ms("2026-03-01 08:00"),
            ..daily(&["09:00"])
        };
        store.upsert(task, 0);

        // 10:00: the 09:00 slot is 60 min old, older than a 60 s grace.
        let due = store.take_due(utc_ms("2026-03-01 10:00"), 60_000);
        assert!(due.is_empty());
        let task = store.task("t1").unwrap();
        assert_eq!(task.last_status, Some(TaskRunStatus::Skipped));
        assert_eq!(task.last_slot, Some(utc_ms("2026-03-01 09:00")));
        assert!(
            store
                .runs
                .iter()
                .any(|run| run.status == TaskRunStatus::Skipped)
        );

        // Same slot never runs twice.
        assert!(
            store
                .take_due(utc_ms("2026-03-01 10:05"), 60_000)
                .is_empty()
        );

        // Next day, 09:00:30 within the grace window: runs once.
        let due = store.take_due(utc_ms("2026-03-02 09:00") + 30_000, 60_000);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].slot_ms, utc_ms("2026-03-02 09:00"));
        assert_eq!(
            store.task("t1").unwrap().last_status,
            Some(TaskRunStatus::Running)
        );
        // Duplicate guard while running.
        assert!(
            store
                .take_due(utc_ms("2026-03-02 09:00") + 40_000, 60_000)
                .is_empty()
        );

        let run_id = due[0].run_id.clone();
        store.finish_run(RunOutcome {
            run_id: run_id.clone(),
            task_id: "t1".into(),
            finished_at: utc_ms("2026-03-02 09:01"),
            status: TaskRunStatus::Success,
            session_id: Some("ses_1".into()),
            inbox_id: None,
            message: None,
            output_hash: None,
            worktree: None,
        });
        assert_eq!(
            store.task("t1").unwrap().last_status,
            Some(TaskRunStatus::Success)
        );
        assert_eq!(
            store.task("t1").unwrap().last_session.as_deref(),
            Some("ses_1")
        );
        assert!(
            store
                .task_runs("t1")
                .iter()
                .any(|run| run.status == TaskRunStatus::Success)
        );
        // After completion the slot is still consumed.
        assert!(
            store
                .take_due(utc_ms("2026-03-02 09:02"), 600_000)
                .is_empty()
        );

        // Disabled tasks never fire.
        store.set_enabled("t1", false);
        assert!(store.take_due(utc_ms("2026-03-05 09:00"), 0).is_empty());
    }

    #[test]
    fn manual_run_and_restart_history_survive() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = TaskStore::default();
        store.upsert(
            ScheduledTask {
                timezone: "UTC".into(),
                created_at: utc_ms("2026-03-01 08:00"),
                ..daily(&["09:00"])
            },
            0,
        );
        let now = utc_ms("2026-03-01 08:30");
        let run = store.begin_manual_run("t1", now).unwrap();
        assert_eq!(run.trigger, RunTrigger::Manual);
        assert!(store.begin_manual_run("t1", now).is_none());
        store.finish_run(RunOutcome {
            run_id: run.run_id,
            task_id: "t1".into(),
            finished_at: now + 1000,
            status: TaskRunStatus::Queued,
            session_id: Some("ses_q".into()),
            inbox_id: Some("inbox_1".into()),
            message: Some("Queued".into()),
            output_hash: None,
            worktree: None,
        });
        let task = store.task("t1").unwrap();
        assert!(task.is_queued());
        assert_eq!(task.queued_inbox_id.as_deref(), Some("inbox_1"));
        assert!(store.save_to(dir.path()));

        let mut reloaded = TaskStore::load_from(dir.path());
        assert!(reloaded.task("t1").unwrap().is_queued());
        // The scheduled 09:00 slot still fires after restart.
        let due = reloaded.take_due(utc_ms("2026-03-01 09:00"), 60_000);
        assert_eq!(due.len(), 1);
        assert_eq!(
            reloaded.task("t1").unwrap().queued_inbox_id,
            None,
            "a new run clears the old queue marker"
        );

        // Delivered / prune / cancel transitions.
        let mut queued = TaskStore::default();
        queued.upsert(
            ScheduledTask {
                last_status: Some(TaskRunStatus::Queued),
                queued_inbox_id: Some("in_1".into()),
                queued_session: Some("ses_1".into()),
                ..daily(&["09:00"])
            },
            1,
        );
        assert!(queued.mark_delivered("ses_1", 10));
        assert_eq!(
            queued.task("t1").unwrap().last_status,
            Some(TaskRunStatus::Success)
        );

        let mut cancel = TaskStore::default();
        cancel.upsert(
            ScheduledTask {
                last_status: Some(TaskRunStatus::Queued),
                queued_inbox_id: Some("in_2".into()),
                queued_session: Some("ses_2".into()),
                ..daily(&["09:00"])
            },
            1,
        );
        assert!(!cancel.prune_queued("ses_2", &["in_2".into()]));
        assert!(cancel.prune_queued("ses_2", &[]));
        assert_eq!(
            cancel.task("t1").unwrap().last_status,
            Some(TaskRunStatus::Success)
        );

        let mut manual_cancel = TaskStore::default();
        manual_cancel.upsert(
            ScheduledTask {
                last_status: Some(TaskRunStatus::Queued),
                queued_inbox_id: Some("in_3".into()),
                queued_session: Some("ses_3".into()),
                ..daily(&["09:00"])
            },
            1,
        );
        assert!(manual_cancel.cancel_queued("t1", 20));
        assert_eq!(
            manual_cancel.task("t1").unwrap().last_status,
            Some(TaskRunStatus::Cancelled)
        );
        assert!(!manual_cancel.cancel_queued("t1", 21));
    }

    #[test]
    fn loop_files_parse_frontmatter_and_require_reapproval_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let loops = dir.path().join(".agents").join("loops");
        std::fs::create_dir_all(&loops).unwrap();
        let file = loops.join("nightly.md");
        let body = "---\nname: Nightly sweep\ndescription: Fix tests\nschedule: daily 02:30\ntimezone: UTC\ncheck: cargo test --quiet\n---\nFix failing tests.\n";
        std::fs::write(&file, body).unwrap();
        let found = discover_loops_in(&loops, LoopScope::Project);
        assert_eq!(found.len(), 1);
        let loop_file = &found[0];
        assert_eq!(loop_file.name, "Nightly sweep");
        assert_eq!(loop_file.description, "Fix tests");
        assert_eq!(loop_file.schedule.as_deref(), Some("daily 02:30"));
        assert_eq!(loop_file.check.as_deref(), Some("cargo test --quiet"));
        assert_eq!(loop_file.prompt, "Fix failing tests.");
        assert_eq!(loop_file.sha256.len(), 64);

        let mut store = TaskStore::default();
        let mut task = ScheduledTask {
            id: "task-loop".into(),
            ..ScheduledTask::default()
        };
        assert!(sync_task_from_loop(&mut task, loop_file));
        assert_eq!(task.name, "Nightly sweep");
        assert_eq!(
            task.schedule,
            Schedule::Daily {
                times: vec!["02:30".into()]
            }
        );
        assert_eq!(task.check_command.as_deref(), Some("cargo test --quiet"));
        assert!(task.skip_unchanged);
        store.upsert(task.clone(), 1);
        let mut unapproved = task.clone();
        unapproved.loop_sha256 = None;
        assert!(
            loop_run_check(&unapproved).is_err(),
            "unapproved loop is refused"
        );
        assert!(loop_run_check(&task).is_ok());

        // Editing the file changes its hash and requires approval again.
        std::fs::write(
            &file,
            body.replace("Fix failing tests.", "Do something else."),
        )
        .unwrap();
        let changed = discover_loops_in(&loops, LoopScope::Project);
        assert_ne!(changed[0].sha256, loop_file.sha256);
        assert!(!store.loop_approved(&loop_file.path, &changed[0].sha256));
        let err = loop_run_check(&task).unwrap_err();
        assert!(err.contains("Approve it again"), "{err}");
        store.approve_loop(&loop_file.path, &changed[0].sha256, 3);
        sync_task_from_loop(&mut task, &changed[0]);
        assert!(loop_run_check(&task).is_ok());

        // Files without frontmatter use the file stem and full text.
        let plain = loops.join("plain.md");
        std::fs::write(&plain, "Just a prompt.\n").unwrap();
        let parsed = parse_loop_file(&plain, LoopScope::Global, "Just a prompt.\n");
        assert_eq!(parsed.name, "plain");
        assert_eq!(parsed.prompt, "Just a prompt.");
        assert!(parsed.schedule.is_none());

        // Non-markdown files are ignored.
        std::fs::write(loops.join("notes.txt"), "nope").unwrap();
        assert_eq!(discover_loops_in(&loops, LoopScope::Project).len(), 2);
    }

    #[test]
    fn check_gate_skips_unchanged_and_appends_changed_output() {
        let mut task = daily(&["09:00"]);
        // No check command: plain prompt.
        assert_eq!(
            gate_task(&task, None),
            GateDecision::Run {
                prompt: "Do the thing".into(),
                output_hash: None
            }
        );

        task.check_command = Some("cargo test".into());
        let unchanged = CheckOutcome {
            exit_code: Some(0),
            output: "FAILED test_a\n".into(),
            timed_out: false,
            error: None,
        };
        let GateDecision::Run {
            prompt,
            output_hash,
        } = gate_task(&task, Some(&unchanged))
        else {
            panic!("first run should pass");
        };
        assert!(prompt.starts_with("Do the thing"));
        assert!(prompt.contains("FAILED test_a"));
        assert!(output_hash.is_some());

        // Not skipping by default: same output runs again.
        assert!(matches!(
            gate_task(&task, Some(&unchanged)),
            GateDecision::Run { .. }
        ));

        task.skip_unchanged = true;
        task.last_output_hash = output_hash.clone();
        match gate_task(&task, Some(&unchanged)) {
            GateDecision::Skip { reason } => assert!(reason.contains("not changed")),
            other => panic!("expected skip, got {other:?}"),
        }
        let changed = CheckOutcome {
            exit_code: Some(0),
            output: "FAILED test_b\n".into(),
            timed_out: false,
            error: None,
        };
        match gate_task(&task, Some(&changed)) {
            GateDecision::Run {
                prompt,
                output_hash: hash,
            } => {
                assert!(prompt.contains("FAILED test_b"));
                assert_ne!(hash, output_hash);
            }
            other => panic!("expected run, got {other:?}"),
        }

        // Exit code 1 and empty output skip; timeout and spawn errors fail.
        let nothing = CheckOutcome {
            exit_code: Some(1),
            output: "some diagnostics".into(),
            timed_out: false,
            error: None,
        };
        assert!(matches!(
            gate_task(&task, Some(&nothing)),
            GateDecision::Skip { .. }
        ));
        let empty = CheckOutcome {
            exit_code: Some(0),
            output: "   \n".into(),
            timed_out: false,
            error: None,
        };
        assert!(matches!(
            gate_task(&task, Some(&empty)),
            GateDecision::Skip { .. }
        ));
        let timeout = CheckOutcome {
            exit_code: None,
            output: String::new(),
            timed_out: true,
            error: None,
        };
        assert!(matches!(
            gate_task(&task, Some(&timeout)),
            GateDecision::Error(_)
        ));
        let failed = CheckOutcome {
            exit_code: None,
            output: String::new(),
            timed_out: false,
            error: Some("not found".into()),
        };
        assert!(matches!(
            gate_task(&task, Some(&failed)),
            GateDecision::Error(_)
        ));

        // Long output is truncated on a char boundary.
        let long = with_check_output("P", &"é".repeat(MAX_CHECK_OUTPUT_BYTES));
        assert!(long.len() < MAX_CHECK_OUTPUT_BYTES + 200);
        assert!(long.contains("truncated"));
    }

    #[test]
    fn audit_prompt_redacts_secrets_and_bounds_length() {
        let long = format!("deploy --token supersecret {}", "x".repeat(2000));
        let redacted = audit_prompt(&long);
        assert!(!redacted.contains("supersecret"));
        assert!(redacted.contains("[redacted]"));
        assert!(redacted.chars().count() <= MAX_AUDIT_PROMPT_CHARS + 1);
    }
}
