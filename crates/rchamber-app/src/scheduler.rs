//! Scheduler runtime: leader lease, tick planning and task execution.
//!
//! Scheduled tasks run only while RustChamber is open. Each open instance
//! competes for a lease file in the config folder; only the lease holder runs
//! tasks, so `--new-instance` windows never double-run a slot. The lease has
//! a short time-to-live and is refreshed while the holder's scheduler ticks.
//! Missed slots are recorded as skipped by [`TaskStore::take_due`].

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rchamber_api::Client;
use serde::{Deserialize, Serialize};

use crate::scheduled::{
    CheckOutcome, DueRun, GateDecision, RunOutcome, RunTrigger, ScheduledTask, TaskRunStatus,
    TaskStore,
};

/// Lease lifetime. The holder refreshes it on every scheduler tick.
pub const LEASE_TTL_MS: i64 = 15_000;
/// Task wake interval upper bound when no task is due sooner.
pub const MAX_WAKE: Duration = Duration::from_secs(60);
/// Lease refresh cadence when no task is due sooner.
pub const LEASE_REFRESH: Duration = Duration::from_secs(5);
/// Check command timeout.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(120);

pub const LEASE_FILE: &str = "scheduler.lease";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LeaseRecord {
    holder: String,
    pid: u32,
    expires_at_ms: i64,
}

/// Outcome of trying to become the scheduler leader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseState {
    /// This holder owns the lease until `expires_at_ms`.
    Held { expires_at_ms: i64 },
    /// Another live holder owns the lease.
    Other { holder: String, expires_at_ms: i64 },
    /// The lease folder is unavailable; scheduling is disabled.
    Unavailable,
}

pub fn lease_path(dir: &Path) -> PathBuf {
    dir.join(LEASE_FILE)
}

/// Reads the current lease if it is still valid at `now_ms`.
fn read_valid_lease(dir: &Path, now_ms: i64) -> Option<LeaseRecord> {
    let text = std::fs::read_to_string(lease_path(dir)).ok()?;
    let record: LeaseRecord = serde_json::from_str(&text).ok()?;
    (record.expires_at_ms > now_ms).then_some(record)
}

fn write_lease(dir: &Path, record: &LeaseRecord) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let path = lease_path(dir);
    let temp = dir.join(format!("{LEASE_FILE}.{}.tmp", std::process::id()));
    let Ok(body) = serde_json::to_vec(record) else {
        return false;
    };
    if std::fs::write(&temp, body).is_err() {
        return false;
    }
    if std::fs::rename(&temp, &path).is_err() {
        let _ = std::fs::remove_file(&temp);
        // Another writer could have created it between read and rename on
        // some platforms; re-read once to decide.
        if let Some(existing) = read_valid_lease(dir, record.expires_at_ms)
            && existing.holder != record.holder
        {
            return false;
        }
        return std::fs::write(&path, serde_json::to_vec(record).unwrap_or_default()).is_ok();
    }
    true
}

/// Tries to acquire or refresh the scheduler lease for `holder` at `now_ms`.
///
/// An expired lease, a lease held by `holder` itself, or an unreadable lease
/// file can be claimed. A live lease held by someone else is respected.
pub fn acquire_lease(dir: &Path, holder: &str, now_ms: i64, ttl_ms: i64) -> LeaseState {
    let expires_at_ms = now_ms + ttl_ms.max(1_000);
    if !dir.exists() && std::fs::create_dir_all(dir).is_err() {
        return LeaseState::Unavailable;
    }
    match read_valid_lease(dir, now_ms) {
        Some(existing) if existing.holder != holder => LeaseState::Other {
            holder: existing.holder,
            expires_at_ms: existing.expires_at_ms,
        },
        Some(_) | None => {
            let record = LeaseRecord {
                holder: holder.to_string(),
                pid: std::process::id(),
                expires_at_ms,
            };
            if write_lease(dir, &record) {
                LeaseState::Held { expires_at_ms }
            } else {
                // Lost the race to another instance: report whoever holds it.
                match read_valid_lease(dir, now_ms) {
                    Some(existing) if existing.holder != holder => LeaseState::Other {
                        holder: existing.holder,
                        expires_at_ms: existing.expires_at_ms,
                    },
                    _ => LeaseState::Unavailable,
                }
            }
        }
    }
}

/// Releases the lease if `holder` still owns it.
pub fn release_lease(dir: &Path, holder: &str) {
    let path = lease_path(dir);
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(record) = serde_json::from_str::<LeaseRecord>(&text)
        && record.holder == holder
    {
        let _ = std::fs::remove_file(path);
    }
}

/// Wake delay until the next tick: the earliest next run, capped at
/// [`MAX_WAKE`], and never more than [`LEASE_REFRESH`] while leading.
pub fn wake_delay(store: &TaskStore, now_ms: i64) -> Duration {
    let mut delay = MAX_WAKE;
    if let Some(next) = store.next_wake_ms(now_ms) {
        let until = (next - now_ms).max(0) as u64;
        delay = delay.min(Duration::from_millis(until));
    }
    delay.min(LEASE_REFRESH).max(Duration::from_millis(50))
}

/// A unique-ish lease holder identifier for this backend instance.
pub fn holder_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let holder_seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now = crate::now_ms();
    format!(
        "{:x}-{:x}-{holder_seq:x}",
        std::process::id(),
        now.max(0.0) as u64
    )
}

/// Builds a worktree name for one scheduled run. Only letters, digits, `-`
/// and `_` survive so the name is valid on every platform and branch-safe.
pub fn run_worktree_name(task_id: &str, slot_ms: i64) -> String {
    let mut base = String::new();
    for ch in task_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            base.push(ch);
        }
        if base.len() >= 18 {
            break;
        }
    }
    if base.is_empty() {
        base.push_str("task");
    }
    let stamp = (slot_ms.max(0) / 1000) as u64;
    format!("schedule-{base}-{stamp:x}")
}

/// Creates a fresh worktree for one run through the existing worktree
/// plumbing (`rchamber_git::plan_add` + `add`). Returns the checkout path.
pub fn create_run_worktree(
    repo: &str,
    name: &str,
    base: Option<&str>,
    root: Option<&Path>,
) -> Result<String, String> {
    let repo_path = Path::new(repo);
    let plan = rchamber_git::plan_add(repo_path, name, name, false, base, root, &[])?;
    let path = plan.path.to_string_lossy().to_string();
    rchamber_git::add(repo_path, &plan).map_err(|error| error.to_string())?;
    Ok(path)
}

/// Runs the explicit check command through the platform shell in `cwd`.
pub async fn run_check_command(command: &str, cwd: &str) -> CheckOutcome {
    let mut process = shell_command(command);
    process
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match tokio::time::timeout(CHECK_TIMEOUT, process.output()).await {
        Ok(Ok(output)) => {
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&stderr);
            }
            CheckOutcome {
                exit_code: output.status.code(),
                output: text.trim().to_string(),
                timed_out: false,
                error: None,
            }
        }
        Ok(Err(error)) => CheckOutcome {
            exit_code: None,
            output: String::new(),
            timed_out: false,
            error: Some(error.to_string()),
        },
        Err(_) => CheckOutcome {
            exit_code: None,
            output: String::new(),
            timed_out: true,
            error: None,
        },
    }
}

fn shell_command(command: &str) -> tokio::process::Command {
    #[cfg(windows)]
    {
        let mut process = tokio::process::Command::new("cmd");
        process.arg("/C").arg(command);
        process
    }
    #[cfg(not(windows))]
    {
        let mut process = tokio::process::Command::new("sh");
        process.arg("-c").arg(command);
        process
    }
}

/// Extra context the backend passes to a run.
#[derive(Clone, Debug)]
pub struct RunContext {
    /// Default working directory when the task does not pin a project.
    pub workspace: String,
    /// Optional root for per-run worktrees.
    pub worktree_root: Option<String>,
}

/// Executes one scheduled or manual run and reports its outcome.
///
/// Order of operations:
/// 1. Loop approval check (loop-backed tasks only).
/// 2. Explicit check command gate in the project directory; skipped or
///    failed gates end the run before any session or worktree is created.
/// 3. Fresh worktree per run when the task asks for one.
/// 4. New session or existing-session queue/steer delivery.
pub async fn execute_run(client: &Client, run: &DueRun, context: &RunContext) -> RunOutcome {
    let task = &run.task;
    let finished = |status: TaskRunStatus,
                    session_id: Option<String>,
                    inbox_id: Option<String>,
                    message: Option<String>,
                    output_hash: Option<String>,
                    worktree: Option<String>| RunOutcome {
        run_id: run.run_id.clone(),
        task_id: task.id.clone(),
        finished_at: crate::now_ms() as i64,
        status,
        session_id,
        inbox_id,
        message,
        output_hash,
        worktree,
    };
    let project = task
        .project
        .clone()
        .filter(|dir| !dir.trim().is_empty())
        .unwrap_or_else(|| context.workspace.clone());
    if project.trim().is_empty() {
        return finished(
            TaskRunStatus::Error,
            None,
            None,
            Some("No project folder is set for this task.".into()),
            None,
            None,
        );
    }

    // 1. Loop approval: the file content must still match the approved hash.
    if let Err(reason) = crate::scheduled::loop_run_check(task) {
        return finished(
            TaskRunStatus::Skipped,
            None,
            None,
            Some(format!("Skipped: {reason}")),
            None,
            None,
        );
    }
    // 2. Check gate.
    let gate = if let Some(command) = task.check_command_trimmed() {
        let check = run_check_command(command, &project).await;
        crate::scheduled::gate_task(task, Some(&check))
    } else {
        crate::scheduled::gate_task(task, None)
    };
    let (prompt, output_hash) = match gate {
        GateDecision::Run {
            prompt,
            output_hash,
        } => (prompt, output_hash),
        GateDecision::Skip { reason } => {
            return finished(TaskRunStatus::Skipped, None, None, Some(reason), None, None);
        }
        GateDecision::Error(reason) => {
            return finished(TaskRunStatus::Error, None, None, Some(reason), None, None);
        }
    };

    // 3. Fresh worktree per run.
    let mut worktree_path: Option<String> = None;
    if task.worktree {
        let repo = project.clone();
        let name = run_worktree_name(&task.id, run.slot_ms);
        let base = task.worktree_base.clone();
        let root = context.worktree_root.clone();
        let created = tokio::task::spawn_blocking(move || {
            create_run_worktree(
                &repo,
                &name,
                base.as_deref(),
                root.as_deref().map(Path::new),
            )
        })
        .await
        .unwrap_or_else(|error| Err(format!("worktree task failed: {error}")));
        match created {
            Ok(path) => worktree_path = Some(path),
            Err(error) => {
                return finished(
                    TaskRunStatus::Error,
                    None,
                    None,
                    Some(format!("Could not create a worktree for this run: {error}")),
                    output_hash,
                    None,
                );
            }
        }
    }
    let directory = worktree_path.clone().unwrap_or_else(|| project.clone());

    // 4. Delivery.
    match task.mode.clone() {
        crate::scheduled::TaskMode::New => {
            let mut created = match client
                .create_session(
                    &directory,
                    Some(task.title()),
                    task.agent.as_deref(),
                    task.model.as_ref(),
                    None,
                )
                .await
            {
                Ok(session) => session,
                Err(error) => {
                    return finished(
                        TaskRunStatus::Error,
                        None,
                        None,
                        Some(format!("Could not start the session: {error}")),
                        output_hash,
                        worktree_path,
                    );
                }
            };
            let metadata = scheduler_metadata(created.metadata.as_ref(), task, run);
            created.metadata = Some(metadata.clone());
            if let Err(error) = client.update_session_metadata(&created.id, metadata).await {
                tracing::debug!(%error, "could not tag the scheduled session");
            }
            match client.prompt_full(&created.id, &prompt, &[], None).await {
                Ok(_) => finished(
                    TaskRunStatus::Success,
                    Some(created.id),
                    None,
                    None,
                    output_hash,
                    worktree_path,
                ),
                Err(error) => finished(
                    TaskRunStatus::Error,
                    Some(created.id),
                    None,
                    Some(format!("The prompt could not be sent: {error}")),
                    None,
                    worktree_path,
                ),
            }
        }
        crate::scheduled::TaskMode::Existing { target } => {
            let target = target.trim().to_string();
            let session = match client.get_session(&target).await {
                Ok(session) => session,
                Err(error) => {
                    return finished(
                        TaskRunStatus::Error,
                        Some(target),
                        None,
                        Some(format!("The target session could not be loaded: {error}")),
                        output_hash,
                        worktree_path,
                    );
                }
            };
            // A per-run worktree session cannot deliver into another
            // session's transcript; reject clearly instead of dropping it.
            if worktree_path.is_some() {
                return finished(
                        TaskRunStatus::Error,
                        Some(target),
                        None,
                        Some(
                            "Existing-session tasks cannot use a fresh worktree per run. Turn off the worktree option or use a new session."
                                .into(),
                        ),
                        output_hash,
                        worktree_path,
                    );
            }
            let busy = session.is_busy();
            let delivery = if busy { "queue" } else { "steer" };
            match client
                .prompt_full(&target, &prompt, &[], Some(delivery))
                .await
            {
                Ok(_) => {
                    if busy {
                        let inbox_id = find_queued_id(client, &target, &prompt).await;
                        let message = if inbox_id.is_some() {
                            "Queued: waits in the session's message queue until it is idle."
                        } else {
                            "Queued in the session's message queue."
                        };
                        finished(
                            TaskRunStatus::Queued,
                            Some(target),
                            inbox_id,
                            Some(message.into()),
                            output_hash,
                            None,
                        )
                    } else {
                        finished(
                            TaskRunStatus::Success,
                            Some(target),
                            None,
                            Some("Sent to the session.".into()),
                            output_hash,
                            None,
                        )
                    }
                }
                Err(error) => finished(
                    TaskRunStatus::Error,
                    Some(target),
                    None,
                    Some(format!("The prompt could not be sent: {error}")),
                    None,
                    worktree_path,
                ),
            }
        }
    }
}

/// Finds the matching queue item after enqueueing into a busy session.
async fn find_queued_id(client: &Client, session_id: &str, prompt: &str) -> Option<String> {
    let items = client.inbox(session_id).await.ok()?;
    let mut matched: Option<String> = None;
    for item in items {
        let text = item
            .get("payload")
            .and_then(|payload| payload.get("text"))
            .or_else(|| item.get("text"))
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        if text != prompt {
            continue;
        }
        if let Some(id) = item
            .get("id")
            .or_else(|| item.get("inboxID"))
            .and_then(|value| value.as_str())
        {
            matched = Some(id.to_string());
        }
    }
    matched
}

/// Session metadata tag for scheduled-run provenance.
pub fn scheduler_metadata(
    existing: Option<&serde_json::Value>,
    task: &ScheduledTask,
    run: &DueRun,
) -> serde_json::Value {
    use serde_json::{Map, Value};
    let mut root = match existing {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    root.insert(
        "rustchamber.scheduled".to_string(),
        serde_json::json!({
            "task": task.id,
            "name": task.title(),
            "run": run.run_id,
            "slot": run.slot_ms,
            "trigger": match run.trigger { RunTrigger::Scheduled => "scheduled", RunTrigger::Manual => "manual" },
            "worktree": task.worktree,
        }),
    );
    Value::Object(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduled::{Schedule, ScheduledRun, TaskMode};
    use std::sync::{Arc, Mutex};

    fn task(id: &str) -> ScheduledTask {
        ScheduledTask {
            id: id.into(),
            name: "Task".into(),
            prompt: "Do work".into(),
            schedule: Schedule::Daily {
                times: vec!["09:00".into()],
            },
            timezone: "UTC".into(),
            created_at: 1_000,
            ..ScheduledTask::default()
        }
    }

    fn expected_slot_is_0900(run: &DueRun, base: i64) {
        let date = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(base)
            .unwrap()
            .date_naive();
        let nine = date
            .and_hms_opt(9, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        assert_eq!(run.slot_ms, nine);
    }

    #[test]
    fn lease_allows_one_leader_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let state = acquire_lease(dir.path(), "one", 10_000, LEASE_TTL_MS);
        assert_eq!(
            state,
            LeaseState::Held {
                expires_at_ms: 10_000 + LEASE_TTL_MS
            }
        );
        // A second instance cannot take over while the lease is live.
        let second = acquire_lease(dir.path(), "two", 12_000, LEASE_TTL_MS);
        assert!(matches!(second, LeaseState::Other { ref holder, .. } if holder == "one"));
        // The holder refreshes its own lease.
        let refreshed = acquire_lease(dir.path(), "one", 20_000, LEASE_TTL_MS);
        assert_eq!(
            refreshed,
            LeaseState::Held {
                expires_at_ms: 20_000 + LEASE_TTL_MS
            }
        );
        // After the TTL passes, the second instance takes over.
        let taken = acquire_lease(dir.path(), "two", 20_000 + LEASE_TTL_MS + 1, LEASE_TTL_MS);
        assert!(matches!(taken, LeaseState::Held { .. }));
        // The old holder cannot take it back while the new one is live.
        assert!(matches!(
            acquire_lease(dir.path(), "one", 20_000 + LEASE_TTL_MS + 2, LEASE_TTL_MS),
            LeaseState::Other { .. }
        ));
        // Releasing a lease you do not own is a no-op.
        release_lease(dir.path(), "one");
        assert!(matches!(
            acquire_lease(dir.path(), "three", 20_000 + LEASE_TTL_MS + 3, LEASE_TTL_MS),
            LeaseState::Other { .. }
        ));
        release_lease(dir.path(), "two");
        assert!(matches!(
            acquire_lease(dir.path(), "three", 20_000 + LEASE_TTL_MS + 4, LEASE_TTL_MS),
            LeaseState::Held { .. }
        ));
    }

    #[test]
    fn corrupt_lease_is_reclaimed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(lease_path(dir.path()), "garbage").unwrap();
        assert!(matches!(
            acquire_lease(dir.path(), "one", 1_000, LEASE_TTL_MS),
            LeaseState::Held { .. }
        ));
    }

    #[test]
    fn second_instance_does_not_double_run_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_800_000_000_000i64; // fixed clock
        let mut store = TaskStore::default();
        let mut scheduled = task("t1");
        scheduled.created_at = now - 86_400_000;
        scheduled.last_slot = Some(now - 24 * 3600 * 1000);
        store.upsert(scheduled, 0);
        store.save_to(dir.path());

        // 08:00 UTC; the next 09:00 slot is one hour away.
        let first_tick = now + 3_600_000 + 30_000;
        // Instance one leads and consumes the due slot.
        let leader = acquire_lease(dir.path(), "one", now, LEASE_TTL_MS);
        assert!(matches!(leader, LeaseState::Held { .. }));
        let mut leader_store = TaskStore::load_from(dir.path());
        let due = leader_store.take_due(first_tick, 60_000);
        assert_eq!(due.len(), 1);
        expected_slot_is_0900(&due[0], now);
        assert!(leader_store.save_to(dir.path()));

        // Instance two starts while the lease is live and loads the store.
        assert!(matches!(
            acquire_lease(dir.path(), "two", now + 5_000, LEASE_TTL_MS),
            LeaseState::Other { .. }
        ));
        let mut second_store = TaskStore::load_from(dir.path());
        assert!(
            second_store.take_due(first_tick + 1_000, 60_000).is_empty(),
            "consumed slot must not run again"
        );

        // Restart after the leader closed: interrupted runs and missed slots
        // are skipped, not run.
        let restart_time = first_tick + 3 * 86_400_000 + 5 * 3_600_000;
        assert!(matches!(
            acquire_lease(dir.path(), "two", restart_time, LEASE_TTL_MS),
            LeaseState::Held { .. }
        ));
        assert_eq!(second_store.recover_running(restart_time), 1);
        let due = second_store.take_due(restart_time, 60_000);
        assert!(due.is_empty());
        let skipped: Vec<&ScheduledRun> = second_store
            .runs
            .iter()
            .filter(|run| run.status == TaskRunStatus::Skipped)
            .collect();
        assert_eq!(skipped.len(), 2);
        assert!(
            skipped[0]
                .message
                .as_deref()
                .unwrap_or("")
                .contains("Interrupted")
        );
        assert!(
            skipped[1]
                .message
                .as_deref()
                .unwrap_or("")
                .contains("not open")
        );
    }

    #[test]
    fn wake_delay_is_capped_and_tracks_next_run() {
        let mut store = TaskStore::default();
        let now = chrono::NaiveDate::from_ymd_opt(2026, 3, 1)
            .unwrap()
            .and_hms_opt(8, 59, 30)
            .unwrap()
            .and_utc()
            .timestamp_millis();
        let mut scheduled = task("t1");
        scheduled.created_at = now - 1000;
        store.upsert(scheduled, 0);
        let delay = wake_delay(&store, now);
        assert!(delay <= Duration::from_secs(30));
        assert!(delay <= LEASE_REFRESH);

        let empty = TaskStore::default();
        assert_eq!(wake_delay(&empty, now), LEASE_REFRESH);
        // A task hours away still wakes within the refresh cadence.
        let mut far = TaskStore::default();
        far.upsert(task("far"), 0);
        assert!(wake_delay(&far, now) <= MAX_WAKE.min(LEASE_REFRESH));
    }

    #[test]
    fn worktree_run_uses_existing_worktree_plumbing() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .status()
                .expect("git must be available for worktree tests");
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init", "--quiet"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "initial"]);

        let name = run_worktree_name("task-abc", 1_800_000_000_000);
        assert!(name.starts_with("schedule-task-abc-"));
        let root = dir.path().join("worktrees");
        let path = create_run_worktree(&repo.to_string_lossy(), &name, None, Some(&root)).unwrap();
        assert!(Path::new(&path).join("README.md").exists());
        assert!(Path::new(&path).starts_with(&root));
        // The checkout is a real worktree on its own branch.
        let list = rchamber_git::list(&repo).unwrap();
        assert!(
            list.iter()
                .any(|checkout| checkout.branch.as_deref() == Some(name.as_str()))
        );

        // The scheduler metadata marks the run and its worktree.
        let mut t = task("task-abc");
        t.worktree = true;
        let run = DueRun {
            run_id: "run-1".into(),
            task: t.clone(),
            slot_ms: 1_800_000_000_000,
            trigger: RunTrigger::Manual,
        };
        let meta = scheduler_metadata(None, &t, &run);
        assert_eq!(meta["rustchamber.scheduled"]["task"], "task-abc");
        assert_eq!(meta["rustchamber.scheduled"]["worktree"], true);
    }

    #[test]
    fn run_worktree_name_is_sanitized() {
        assert_eq!(
            run_worktree_name("weird/id with spaces", 0),
            "schedule-weirdidwithspaces-0"
        );
        assert_eq!(
            run_worktree_name("", 1_800_000_000_000),
            "schedule-task-6b49d200"
        );
        let mut t = task("x");
        t.mode = TaskMode::Existing {
            target: "ses".into(),
        };
        assert!(t.target_session().is_some());
    }

    /// Tiny loopback HTTP mock for exercising queue/steer delivery.
    async fn mock_session_server(
        busy: bool,
        prompt_text: &str,
    ) -> (String, Arc<Mutex<Vec<(String, String, String)>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let log_clone = log.clone();
        let prompt_text = prompt_text.to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let log = log_clone.clone();
                let prompt_text = prompt_text.clone();
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let header_end;
                    loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
                    let content_length = head
                        .lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buffer.len() < header_end + content_length {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&chunk[..n]);
                    }
                    let body = String::from_utf8_lossy(
                        &buffer[header_end..(header_end + content_length).min(buffer.len())],
                    )
                    .to_string();
                    let mut parts = head.lines().next().unwrap_or("").split_whitespace();
                    let method = parts.next().unwrap_or("").to_string();
                    let path = parts.next().unwrap_or("").to_string();
                    log.lock()
                        .unwrap()
                        .push((method.clone(), path.clone(), body));
                    let payload = if method == "GET" && path == "/api/session/ses" {
                        let time = if busy {
                            serde_json::json!({ "created": 1.0, "updated": 2.0, "busy": 3.0, "idle": 1.0 })
                        } else {
                            serde_json::json!({ "created": 1.0, "updated": 2.0, "idle": 5.0 })
                        };
                        serde_json::json!({
                            "data": {
                                "id": "ses",
                                "projectID": "proj",
                                "time": time,
                                "location": { "directory": "/tmp/project" }
                            }
                        })
                    } else if method == "GET" && path == "/api/session/ses/inbox" {
                        if busy {
                            serde_json::json!({
                                "data": [{
                                    "id": "inbox_1",
                                    "delivery": "queue",
                                    "payload": { "text": prompt_text }
                                }]
                            })
                        } else {
                            serde_json::json!({ "data": [] })
                        }
                    } else {
                        serde_json::json!({ "data": { "ok": true } })
                    };
                    let body = payload.to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), log)
    }

    fn test_client(url: &str) -> Client {
        Client::new(rchamber_api::ClientConfig::new(url).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn existing_session_run_queues_into_busy_inbox_and_can_cancel() {
        let mut queued_task = task("t-queue");
        queued_task.name = "Queued task".into();
        queued_task.prompt = "Please run the checks".into();
        queued_task.mode = TaskMode::Existing {
            target: "ses".into(),
        };
        let run = DueRun {
            run_id: "run-q".into(),
            task: queued_task.clone(),
            slot_ms: 1_000,
            trigger: RunTrigger::Manual,
        };
        let (url, log) = mock_session_server(true, &queued_task.prompt).await;
        let client = test_client(&url);
        let context = RunContext {
            workspace: "/tmp/project".into(),
            worktree_root: None,
        };
        let outcome = execute_run(&client, &run, &context).await;
        assert_eq!(outcome.status, TaskRunStatus::Queued);
        assert_eq!(outcome.session_id.as_deref(), Some("ses"));
        assert_eq!(outcome.inbox_id.as_deref(), Some("inbox_1"));
        assert!(outcome.message.as_deref().unwrap_or("").contains("Queued"));

        {
            let requests = log.lock().unwrap();
            let prompt = requests
                .iter()
                .find(|(method, path, _)| method == "POST" && path == "/api/session/ses/prompt")
                .expect("prompt request was sent");
            let body: serde_json::Value = serde_json::from_str(&prompt.2).unwrap();
            assert_eq!(body["delivery"], "queue");
            assert_eq!(body["text"], "Please run the checks");
            // No new session was created for existing-session mode.
            assert!(
                !requests
                    .iter()
                    .any(|(method, path, _)| { method == "POST" && path == "/api/session" })
            );
        }

        // Store marks the task queued with its inbox id; finishing clears it.
        let mut store = TaskStore::default();
        store.upsert(queued_task.clone(), 0);
        let manual = store.begin_manual_run("t-queue", 1_000).unwrap();
        let mut outcome = outcome;
        outcome.run_id = manual.run_id;
        store.finish_run(outcome);
        assert!(store.task("t-queue").unwrap().is_queued());
        assert_eq!(
            store.task("t-queue").unwrap().queued_inbox_id.as_deref(),
            Some("inbox_1")
        );

        // Cancelling while queued removes the inbox item through the API.
        client.cancel_inbox("ses", "inbox_1").await.unwrap();
        assert!(log.lock().unwrap().iter().any(|(method, path, _)| {
            method == "DELETE" && path == "/api/session/ses/inbox/inbox_1"
        }));
        assert!(store.cancel_queued("t-queue", 2_000));
        let task = store.task("t-queue").unwrap();
        assert_eq!(task.last_status, Some(TaskRunStatus::Cancelled));
        assert!(!task.is_queued());
    }

    #[tokio::test]
    async fn existing_session_run_steers_when_session_is_idle() {
        let mut idle_task = task("t-idle");
        idle_task.prompt = "Run the checks".into();
        idle_task.mode = TaskMode::Existing {
            target: "ses".into(),
        };
        let run = DueRun {
            run_id: "run-i".into(),
            task: idle_task.clone(),
            slot_ms: 1_000,
            trigger: RunTrigger::Scheduled,
        };
        let (url, log) = mock_session_server(false, &idle_task.prompt).await;
        let client = test_client(&url);
        let context = RunContext {
            workspace: "/tmp/project".into(),
            worktree_root: None,
        };
        let outcome = execute_run(&client, &run, &context).await;
        assert_eq!(outcome.status, TaskRunStatus::Success);
        assert_eq!(outcome.inbox_id, None);
        let requests = log.lock().unwrap();
        let prompt = requests
            .iter()
            .find(|(method, path, _)| method == "POST" && path == "/api/session/ses/prompt")
            .unwrap();
        let body: serde_json::Value = serde_json::from_str(&prompt.2).unwrap();
        assert_eq!(body["delivery"], "steer");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn check_command_captures_output_and_exit_code() {
        let outcome = run_check_command("printf 'hello\\n'; exit 1", ".").await;
        assert_eq!(outcome.exit_code, Some(1));
        assert!(outcome.output.contains("hello"));
        let outcome = run_check_command("printf ''", ".").await;
        assert_eq!(outcome.exit_code, Some(0));
        assert!(outcome.output.is_empty());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn check_command_captures_output_and_exit_code() {
        let outcome = run_check_command("echo hello & exit 1", ".").await;
        assert_eq!(outcome.exit_code, Some(1));
        assert!(outcome.output.to_lowercase().contains("hello"));
    }
}
