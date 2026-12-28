use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rchamber_api::ProbeStatus;
use rchamber_api::PromptFile;
use rchamber_api::models::{Agent, Message, Model, Part, Provider, Session};
use rchamber_api::process::LaunchOptions;
use rchamber_api::{ApiError, Client, RawEvent, ServerHandle};
use serde_json::{Map, Value};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;

use crate::action::{
    Action, BackendEvent, BootConnection, BootOutcome, BootTarget, CliStatus, Connection,
    ExecutionState, GitAppliedOp, GitFileOp, LaunchConfig, LiveEvent, McpConfigOutcomeView,
    ToastKind, TrackedProject,
};
use crate::connections::{
    ConnectionDraft, ConnectionKind, ConnectionSecrets, ConnectionsStore, SavedConnection,
    apply_connection_save, delete_connection_secret, resolve_connection_password, sync_secrets,
};
use crate::extensions::{BridgeMessage, ExtensionHost};
use crate::files::{self, ContentHit};
use crate::goals::{self, Goal, GoalCommand, GoalEffect, GoalEvent, GoalStatus, GoalsStore};
use crate::integrations;
use crate::live;
use crate::opencode_config::{self, ConfigScope};
use crate::quota::{self, CachedQuota, QuotaCache, QuotaProvider, QuotaRequest, QuotaStatus};
use crate::scheduled::{
    self, DueRun, RunOutcome, RunTrigger, ScheduledRun, ScheduledTask, TaskRunStatus, TaskStore,
};
use crate::scheduler;
use crate::search::{self, IndexedSession, SearchIndexStatus, SearchStore};
use crate::snippets;
use crate::usage::{self, UsageRow, UsageStore, UsageSyncMeta};
use crate::walkthrough;
use crate::workspace::paths_match;
use rchamber_ext::{HostCall, HostContext, SessionContext, WorkerEvent, WorkerRequest};
use rchamber_trust::{AuditEntry, AuditLog, redact_command, redact_text};
use serde_json::json;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

const MCP_SETTLE_ATTEMPTS: u32 = 8;
const MCP_SETTLE_DELAY: Duration = Duration::from_secs(2);
const SESSIONS_PER_PROJECT: u32 = 100;
const CATALOG_SETTLE_TIMEOUT: Duration = Duration::from_secs(15);
const CATALOG_POLL_INTERVAL: Duration = Duration::from_millis(400);
const HOST_CALL_TIMEOUT: Duration = Duration::from_secs(30);
const STORE_INDEX_MAX_BYTES: usize = 2 * 1024 * 1024;
const STORE_SIGNATURE_MAX_BYTES: usize = 4 * 1024;
const STORE_ARCHIVE_MAX_BYTES: usize = 40 * 1024 * 1024;
const STORE_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const STORE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const EXTENSION_WATCH_INTERVAL: Duration = Duration::from_millis(700);
const STORE_URL_ENV: &str = "RCHAMBER_EXTENSION_STORE_URL";
const STORE_KEY_ENV: &str = "RCHAMBER_EXTENSION_STORE_KEY";
/// Sessions fetched and folded into the usage roll-up per background pass.
const USAGE_SYNC_BATCH: usize = 4;
/// Messages requested per page while reading a session for usage.
const USAGE_SYNC_PAGE: u32 = 200;
/// Hard cap of messages read per session for usage (oldest are kept).
const USAGE_SYNC_MAX_MESSAGES: usize = 4_000;
const USAGE_SYNC_DELAY: Duration = Duration::from_millis(1_200);
const USAGE_SYNC_RETRY: Duration = Duration::from_millis(200);
const USAGE_SYNC_BUSY_RETRY: Duration = Duration::from_millis(800);

/// One queued usage sync item.
struct PendingUsage {
    meta: UsageSyncMeta,
    /// Re-read messages even when the session timestamp is unchanged.
    force: bool,
}

struct StoreCache {
    index_url: String,
    index: rchamber_ext::StoreIndex,
}

fn confine_extension_path(
    base: &std::path::Path,
    value: &str,
) -> Result<std::path::PathBuf, String> {
    let base = std::fs::canonicalize(base).map_err(|error| error.to_string())?;
    let requested = std::path::Path::new(value);
    let path = if requested.is_absolute() {
        std::path::PathBuf::from(value)
    } else {
        if requested
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err("the path is outside the open project".into());
        }
        base.join(requested)
    };
    if let Ok(canonical) = std::fs::canonicalize(&path) {
        if !canonical.starts_with(&base) {
            return Err("the path is outside the open project".into());
        }
        return Ok(canonical);
    }
    if std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return Err("the path is a symbolic link".into());
    }
    let parent = path
        .parent()
        .and_then(|parent| std::fs::canonicalize(parent).ok())
        .ok_or_else(|| "the parent folder does not exist".to_string())?;
    if !parent.starts_with(&base) {
        return Err("the path is outside the open project".into());
    }
    let name = path
        .file_name()
        .ok_or_else(|| "the path has no file name".to_string())?;
    Ok(parent.join(name))
}

fn sanitize_prompt_fragment(value: &str) -> String {
    value.replace("</RustChamber", "< /RustChamber")
}

const UI_BLOCK_GUIDANCE: &str = "RustChamber draws native UI blocks. When a table, chart, form or status reads better than prose, end the answer with a fenced ```openui-lang block containing a program such as:\nroot = Stack([title, rows])\ntitle = Text(\"Deploys\")\nrows = Table([\"Service\", \"State\"], [[\"api\", \"running\"]])\nUse positional arguments only. Components: Stack, Row, Card, Tabs, Text, Heading, Code, Badge, Callout, KeyValue, Table, List, Steps, Stat, Progress, BarChart, LineChart, Choice, Input, DateInput, Slider, Details, Divider, Button. A Choice or Input asks the user and the answer comes back as a message.";

#[derive(Clone)]
pub struct ActionSink(UnboundedSender<Action>);

impl ActionSink {
    pub fn send(&self, action: Action) {
        let _ = self.0.send(action);
    }
}

pub struct Backend {
    pub actions: UnboundedSender<Action>,
    pub events: UnboundedReceiver<BackendEvent>,
}

impl Backend {
    pub fn spawn(config: LaunchConfig, wake: Wake) -> Self {
        let (action_tx, action_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let config_clone = config.clone();
        std::thread::Builder::new()
            .name("rchamber-backend".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(async move {
                        let mut inner = Inner::new(config_clone, event_tx, wake);
                        inner.run(action_rx).await;
                    }),
                    Err(err) => {
                        let _ = event_tx.send(BackendEvent::Connection(Connection::Failed(
                            format!("could not start async runtime: {err}"),
                        )));
                    }
                }
            })
            .expect("spawn backend thread");
        Self {
            actions: action_tx,
            events: event_rx,
        }
    }

    pub fn send(&self, action: Action) {
        let _ = self.actions.send(action);
    }

    pub fn sink(&self) -> ActionSink {
        ActionSink(self.actions.clone())
    }
}

struct Inner {
    tx: UnboundedSender<BackendEvent>,
    wake: Wake,
    config: LaunchConfig,
    client: Option<Client>,
    server: Option<ServerHandle>,
    ssh_directory: Option<String>,
    connections: ConnectionsStore,
    connection_secrets: ConnectionSecrets,
    active: Option<String>,
    subscription: Option<rchamber_api::Subscription>,
    cursors: HashMap<String, Option<String>>,
    pending_sessions: bool,
    pending_messages: bool,
    pending_inbox: bool,
    pending_mcp: bool,
    pending_catalog: bool,
    mcp_attempts: u32,
    snippets: Vec<snippets::Snippet>,
    tracked: Vec<TrackedProject>,
    cached_sessions: HashMap<String, Vec<Session>>,
    next_flush: Option<Instant>,
    next_tunnel_check: Option<Instant>,
    extensions: ExtensionHost,
    next_extension_status: Option<Instant>,
    extension_status_due: HashMap<String, Instant>,
    extension_theme: String,
    extension_locale: String,
    store: Option<StoreCache>,
    store_busy: HashSet<String>,
    next_extension_watch: Option<Instant>,
    /// Grant scope key (full project id, or legacy directory path).
    active_project: Option<String>,
    /// Canonical directory shown to the user for the active project.
    active_project_path: Option<String>,
    viewer_selection: ViewerSnapshot,
    audit: Option<AuditLog>,
    audit_enabled: bool,
    next_capability_request: u64,
    pending_capability: HashMap<(String, String, String), u64>,
    last_boot_target: Option<BootTarget>,
    /// Sessions queued for incremental re-indexing (metadata when known).
    pending_search_sessions: HashMap<String, Option<IndexedSession>>,
    pending_search_removals: HashSet<String>,
    next_search_flush: Option<Instant>,
    /// Last session metadata seen by the backend, keyed by session id.
    known_sessions: HashMap<String, IndexedSession>,
    /// Number of background search-index tasks currently running.
    search_active: Arc<AtomicUsize>,
    /// Cancellation flags for in-flight parallel run launches, keyed by group.
    multi_cancels: HashMap<String, Arc<AtomicBool>>,
    /// Cancellation flags for in-flight fusion requests, keyed by request id.
    fuse_cancels: HashMap<u64, Arc<AtomicBool>>,
    /// Cancellation flags of in-flight walkthrough generations by request id.
    walkthrough_cancels: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>,
    /// Persisted scheduled tasks, lease state and run history.
    tasks: TaskStore,
    scheduler_holder: String,
    scheduler_lease_dir: Option<PathBuf>,
    scheduler_rx: UnboundedReceiver<RunOutcome>,
    scheduler_tx: UnboundedSender<RunOutcome>,
    scheduler_leader: bool,
    next_scheduler_tick: Option<Instant>,
    /// Persisted session goals and pending evaluator results.
    goals: GoalsStore,
    goal_rx: UnboundedReceiver<GoalEvalResult>,
    goal_tx: UnboundedSender<GoalEvalResult>,
    goal_evals: HashMap<String, (u64, tokio::task::JoinHandle<()>)>,
    models: Vec<Model>,
    housekeeping_model: Option<rchamber_api::models::ModelRef>,
    worktree_root: Option<String>,
    /// Sessions queued for the usage roll-up sync.
    pending_usage: HashMap<String, PendingUsage>,
    /// Last session metadata seen for usage attribution, keyed by session id.
    known_usage: HashMap<String, UsageSyncMeta>,
    next_usage_flush: Option<Instant>,
    usage_in_flight: Arc<AtomicBool>,
    /// Per-project OpenCode config trust decisions.
    project_trust: rchamber_trust::ProjectTrustStore,
    project_trust_path: Option<PathBuf>,
    policy: rchamber_trust::Policy,
}

/// Result sent from a background goal evaluator task back to the actor.
struct GoalEvalResult {
    session_id: String,
    epoch: u64,
    verdict: goals::EvalVerdict,
    used_tokens: u64,
    model_label: Option<String>,
}

/// Decrements the active search task counter when a background task exits.
struct SearchActivity(Arc<AtomicUsize>);

impl SearchActivity {
    fn enter(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for SearchActivity {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn search_store_path() -> Result<PathBuf, String> {
    search::default_search_path()
        .ok_or_else(|| "No configuration folder is available on this system.".to_string())
}

fn usage_store_path() -> Option<PathBuf> {
    usage::default_usage_path()
}

/// Reads the usage roll-up on a blocking thread and emits `UsageLoaded`.
fn spawn_usage_load(tx: UnboundedSender<BackendEvent>, wake: Wake) {
    tokio::spawn(async move {
        let result = tokio::task::spawn_blocking(|| -> Result<(Vec<UsageRow>, usize), String> {
            let store = UsageStore::open_default()?;
            let rows = store.rollup()?;
            Ok((rows, store.project_count()))
        })
        .await
        .unwrap_or_else(|error| Err(format!("usage task failed: {error}")));
        match result {
            Ok((rows, projects)) => emit_index_event(
                &tx,
                &wake,
                BackendEvent::UsageLoaded {
                    rows,
                    projects,
                    error: None,
                },
            ),
            Err(error) => emit_index_event(
                &tx,
                &wake,
                BackendEvent::UsageLoaded {
                    rows: Vec::new(),
                    projects: 0,
                    error: Some(error),
                },
            ),
        }
    });
}

/// Fetches every page (up to [`USAGE_SYNC_MAX_MESSAGES`]) of a session's
/// messages in chronological order.
async fn fetch_usage_messages(client: &Client, session_id: &str) -> Result<Vec<Message>, ApiError> {
    let page = client.messages_page(session_id, USAGE_SYNC_PAGE).await?;
    let mut messages = page.data;
    let mut cursor = page.cursor.and_then(|cursor| cursor.next);
    while let Some(next) = cursor.take() {
        if messages.len() >= USAGE_SYNC_MAX_MESSAGES {
            break;
        }
        let (mut older, next_cursor) = client
            .list_messages_before(session_id, USAGE_SYNC_PAGE, &next)
            .await?;
        if older.is_empty() {
            break;
        }
        older.append(&mut messages);
        if older.len() > USAGE_SYNC_MAX_MESSAGES {
            let drop = older.len() - USAGE_SYNC_MAX_MESSAGES;
            older.drain(..drop);
        }
        messages = older;
        cursor = next_cursor;
    }
    Ok(messages)
}

/// Runs one bounded usage pass: skips sessions already synced at the same
/// timestamp, fetches messages, then folds them into `usage.sqlite` inside a
/// blocking task (never on the UI thread).
async fn run_usage_pass(
    client: Option<Client>,
    path: PathBuf,
    batch: Vec<PendingUsage>,
    tx: UnboundedSender<BackendEvent>,
    wake: Wake,
) {
    if batch.is_empty() {
        return;
    }
    let check_path = path.clone();
    let checks: Vec<(String, i64, bool)> = batch
        .iter()
        .map(|item| {
            (
                item.meta.session_id.clone(),
                item.meta.updated_ms,
                item.force,
            )
        })
        .collect();
    let mut skipped: HashSet<String> = tokio::task::spawn_blocking(move || {
        let Ok(store) = UsageStore::open(&check_path) else {
            return HashSet::new();
        };
        checks
            .into_iter()
            .filter(|(id, updated, force)| {
                !force
                    && store
                        .session_updated(id)
                        .is_some_and(|seen| seen >= *updated)
            })
            .map(|(id, _, _)| id)
            .collect()
    })
    .await
    .unwrap_or_default();

    let mut synced: Vec<(UsageSyncMeta, Vec<Message>)> = Vec::new();
    for item in batch {
        if skipped.remove(&item.meta.session_id) {
            continue;
        }
        let Some(client) = client.as_ref() else {
            continue;
        };
        match fetch_usage_messages(client, &item.meta.session_id).await {
            Ok(messages) => synced.push((item.meta, messages)),
            Err(error) => {
                tracing::debug!(session = %item.meta.session_id, %error, "usage sync fetch skipped");
            }
        }
    }
    if synced.is_empty() {
        return;
    }
    let result = tokio::task::spawn_blocking(move || -> Result<(Vec<UsageRow>, usize), String> {
        let mut store = UsageStore::open(&path)?;
        for (meta, messages) in synced {
            store.sync_session(&meta, &messages)?;
        }
        let rows = store.rollup()?;
        Ok((rows, store.project_count()))
    })
    .await
    .unwrap_or_else(|error| Err(format!("usage sync task failed: {error}")));
    match result {
        Ok((rows, projects)) => emit_index_event(
            &tx,
            &wake,
            BackendEvent::UsageLoaded {
                rows,
                projects,
                error: None,
            },
        ),
        Err(error) => emit_index_event(
            &tx,
            &wake,
            BackendEvent::UsageLoaded {
                rows: Vec::new(),
                projects: 0,
                error: Some(error),
            },
        ),
    }
}

/// Performs a quota HTTP GET for one provider request. Only called for
/// providers the user enabled; headers (which carry the token) are never
/// logged or returned in errors.
async fn quota_http_get(request: &QuotaRequest) -> Result<(u16, Result<Value, String>), String> {
    let client = reqwest::Client::builder()
        .timeout(quota::QUOTA_TIMEOUT)
        .build()
        .map_err(|_| "Could not start the quota request.".to_string())?;
    let mut builder = client.get(&request.url);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| format!("Could not reach the provider ({}).", error.without_url()))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Ok((status, Err(String::new())));
    }
    match response.json::<Value>().await {
        Ok(payload) => Ok((status, Ok(payload))),
        Err(_) => Ok((status, Err("unreadable response".into()))),
    }
}

fn quota_now_ms() -> i64 {
    crate::state::now_ms() as i64
}

/// Loads cached quota snapshots from disk and emits them.
fn spawn_quota_cache_load(tx: UnboundedSender<BackendEvent>, wake: Wake) {
    tokio::spawn(async move {
        let snapshots = tokio::task::spawn_blocking(|| -> Vec<CachedQuota> {
            QuotaCache::load().snapshots.into_values().collect()
        })
        .await
        .unwrap_or_default();
        emit_index_event(&tx, &wake, BackendEvent::QuotaLoaded { snapshots });
    });
}

/// Fetches quota windows for the given providers, records the result in the
/// local cache and emits the updated snapshots.
fn spawn_quota_refresh(
    providers: Vec<QuotaProvider>,
    tx: UnboundedSender<BackendEvent>,
    wake: Wake,
) {
    tokio::spawn(async move {
        let now = quota_now_ms();
        let mut fetched: Vec<(QuotaProvider, QuotaStatus)> = Vec::new();
        for provider in providers {
            let request =
                tokio::task::spawn_blocking(move || -> Result<QuotaRequest, QuotaStatus> {
                    match quota::resolve_credentials(provider) {
                        Ok(credentials) => quota::adapter(provider).build_request(&credentials),
                        Err(detail) => Err(QuotaStatus::Unknown { detail }),
                    }
                })
                .await
                .unwrap_or_else(|_| {
                    Err(QuotaStatus::Unknown {
                        detail: "Credential lookup failed.".into(),
                    })
                });
            let status = match request {
                Ok(request) => match quota_http_get(&request).await {
                    Ok((code, payload)) => {
                        quota::status_from_response(provider, code, payload, now)
                    }
                    Err(detail) => QuotaStatus::Unknown { detail },
                },
                Err(status) => status,
            };
            fetched.push((provider, status));
        }
        let snapshots = tokio::task::spawn_blocking(move || -> Vec<CachedQuota> {
            let mut cache = QuotaCache::load();
            for (provider, status) in fetched {
                cache.record(provider, status, now);
            }
            let _ = cache.save();
            cache.snapshots.into_values().collect()
        })
        .await
        .unwrap_or_default();
        emit_index_event(&tx, &wake, BackendEvent::QuotaLoaded { snapshots });
    });
}

fn session_index_meta(session: &Session, server_key: &str) -> IndexedSession {
    IndexedSession {
        id: session.id.clone(),
        server_key: server_key.to_string(),
        title: session.title().to_string(),
        project: session
            .directory()
            .map(str::to_string)
            .or_else(|| {
                session
                    .location
                    .as_ref()
                    .map(|location| location.directory.clone())
            })
            .unwrap_or_default(),
        archived: session.time.archived.is_some(),
        updated_at: session.time.updated.round() as i64,
    }
}

fn emit_index_event(tx: &UnboundedSender<BackendEvent>, wake: &Wake, event: BackendEvent) {
    let _ = tx.send(event);
    wake();
}

/// Fetches messages for `items`, writes them in bounded chunks, and reports
/// progress after every chunk. Handles removals first.
#[allow(clippy::too_many_arguments)]
async fn run_index_pass(
    client: Option<Client>,
    server_key: String,
    path: PathBuf,
    items: Vec<(String, Option<IndexedSession>)>,
    removals: Vec<String>,
    clear_first: bool,
    tx: UnboundedSender<BackendEvent>,
    wake: Wake,
) {
    let total = items.len();

    // Initial progress signal so the palette can show "Indexing 0/N" at once.
    if total > 0 || clear_first || !removals.is_empty() {
        let path_for_status = path.clone();
        let base = tokio::task::spawn_blocking(move || search::status_at(&path_for_status))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        emit_index_event(
            &tx,
            &wake,
            BackendEvent::SearchStatus(SearchIndexStatus {
                indexing: total > 0,
                done: 0,
                total,
                ..base
            }),
        );
    }

    if clear_first || !removals.is_empty() {
        let path_cleanup = path.clone();
        let removals_cleanup = removals.clone();
        let cleaned = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut store = SearchStore::open(&path_cleanup)?;
            if clear_first {
                store.clear()?;
            } else {
                for id in &removals_cleanup {
                    store.delete_session(id)?;
                }
            }
            Ok(())
        })
        .await
        .unwrap_or_else(|error| Err(format!("index cleanup failed: {error}")));
        if let Err(error) = cleaned {
            emit_index_event(
                &tx,
                &wake,
                BackendEvent::SearchStatus(SearchIndexStatus {
                    error: Some(error),
                    ..SearchIndexStatus::default()
                }),
            );
            return;
        }
    }

    let mut done = 0usize;
    let mut offset = 0usize;
    // Sessions resolved lazily during the pass (e.g. a turn-end trigger whose
    // metadata was not cached yet).
    let mut queue: VecDeque<(String, Option<IndexedSession>)> = items.into_iter().collect();
    while let Some((session_id, mut meta)) = queue.pop_front() {
        if meta.is_none()
            && let Some(client) = client.as_ref()
            && let Ok(session) = client.get_session(&session_id).await
        {
            meta = Some(session_index_meta(&session, &server_key));
        }
        offset += 1;
        done = offset;
        let meta = meta.unwrap_or_else(|| IndexedSession {
            id: session_id.clone(),
            server_key: server_key.clone(),
            ..IndexedSession::default()
        });
        let (messages, fetched) = match client.as_ref() {
            Some(client) => match client.messages_page(&session_id, 100).await {
                Ok(page) => (page.data, true),
                Err(_) => (Vec::new(), false),
            },
            None => (Vec::new(), false),
        };
        let indexed = search::extract_indexed_messages(&messages);
        let path_write = path.clone();
        let write_meta = meta.clone();
        let write = tokio::task::spawn_blocking(move || -> Result<SearchIndexStatus, String> {
            let mut store = SearchStore::open(&path_write)?;
            if fetched {
                store.replace_session(&write_meta, &indexed)?;
            } else {
                store.upsert_session(&write_meta)?;
            }
            store.stats()
        })
        .await
        .unwrap_or_else(|error| Err(format!("index write failed: {error}")));
        match write {
            Ok(mut status) => {
                status.indexing = done < total;
                status.done = done;
                status.total = total;
                status.error = None;
                emit_index_event(&tx, &wake, BackendEvent::SearchStatus(status));
            }
            Err(error) => {
                emit_index_event(
                    &tx,
                    &wake,
                    BackendEvent::SearchStatus(SearchIndexStatus {
                        indexing: false,
                        done,
                        total,
                        error: Some(error),
                        ..SearchIndexStatus::default()
                    }),
                );
                return;
            }
        }
    }

    let path_final = path.clone();
    let final_status = tokio::task::spawn_blocking(move || search::status_at(&path_final))
        .await
        .unwrap_or_else(|error| Err(format!("index status failed: {error}")));
    let status = match final_status {
        Ok(mut status) => {
            status.indexing = false;
            status.done = done;
            status.total = total;
            status.error = None;
            status
        }
        Err(error) => SearchIndexStatus {
            error: Some(error),
            ..SearchIndexStatus::default()
        },
    };
    emit_index_event(&tx, &wake, BackendEvent::SearchStatus(status));
}

fn local_cli_status(configured: Option<&Path>) -> CliStatus {
    let path = configured
        .map(Path::to_path_buf)
        .or_else(rchamber_api::process::find_opencode_binary);
    let Some(path) = path else {
        return CliStatus::Missing;
    };
    let display = path.to_string_lossy().to_string();
    if !path.exists() {
        return CliStatus::NotRunnable {
            path: display,
            reason: "the file does not exist".into(),
        };
    }
    match rchamber_api::process::opencode_version(&path) {
        Some(version) => match rchamber_api::process::version_major(&version) {
            Some(major) if major >= 2 => CliStatus::Found {
                path: display,
                version,
            },
            Some(major) => CliStatus::Unsupported {
                path: display,
                version,
                major,
            },
            None => CliStatus::NotRunnable {
                path: display,
                reason: "the version could not be read".into(),
            },
        },
        None => CliStatus::NotRunnable {
            path: display,
            reason: "`--version` did not run successfully".into(),
        },
    }
}

fn local_error_status(error: &ApiError) -> ProbeStatus {
    match error {
        ApiError::Status {
            status: 401 | 403, ..
        } => ProbeStatus::Auth,
        other => ProbeStatus::Unreachable {
            reason: other.to_string(),
        },
    }
}

async fn next_queued_action(
    actions: &mut UnboundedReceiver<Action>,
    queued: &mut VecDeque<Action>,
) -> Option<Action> {
    match queued.pop_front() {
        Some(action) => Some(action),
        None => actions.recv().await,
    }
}

enum Control {
    Continue,
    Reconnect,
    Exit,
}

impl Inner {
    fn new(config: LaunchConfig, tx: UnboundedSender<BackendEvent>, wake: Wake) -> Self {
        let ssh_directory = config.ssh_directory.clone();
        let mut connections = ConnectionsStore::load();
        let mut connection_secrets = ConnectionSecrets::load();
        let keychain = crate::vault::keychain_store();
        let secret_report = sync_secrets(&mut connections, &mut connection_secrets, keychain);
        if secret_report.changed() {
            if !connections.save() {
                tracing::warn!("could not save connections after secret migration");
            }
            if !connection_secrets.save() {
                tracing::warn!("could not save connection secret references");
            }
        }
        let audit_enabled = config.audit_enabled;
        let active_project = config
            .workspace
            .clone()
            .map(|workspace| workspace.trim().to_string())
            .filter(|workspace| !workspace.is_empty());
        let active_project_path = active_project.clone();
        let pending_problem = crate::connections::take_pending_secret_problem();
        let secret_problem = connection_secrets.load_problem.clone().or(pending_problem);
        let now_i = crate::now_ms() as i64;
        let mut tasks = TaskStore::load();
        if tasks.recover_running(now_i) > 0 {
            tasks.save();
        }
        let mut goals = GoalsStore::load();
        let mut goals_changed = false;
        for goal in goals.goals.values_mut() {
            if goal.status == GoalStatus::Evaluating {
                goal.status = GoalStatus::Paused;
                goal.epoch = goal.epoch.wrapping_add(1);
                goal.reason = Some(
                    "RustChamber closed while the evaluator was running. Resume the goal to continue."
                        .into(),
                );
                goals_changed = true;
            }
        }
        if goals_changed {
            goals.save();
        }
        let (scheduler_tx, scheduler_rx) = mpsc::unbounded_channel();
        let (goal_tx, goal_rx) = mpsc::unbounded_channel();
        let scheduler_lease_dir = TaskStore::dir();
        let scheduler_holder = scheduler::holder_id();
        let housekeeping_model = config.housekeeping_model.clone();
        let worktree_root = config.worktree_root.clone();
        let project_trust_path =
            crate::connections::config_dir().map(|dir| dir.join("project-trust.json"));
        let project_trust = project_trust_path
            .as_deref()
            .map(rchamber_trust::ProjectTrustStore::load)
            .unwrap_or_default();
        let policy = rchamber_trust::Policy::load();
        let mut config = config;
        if let Some(pinned) = &policy.opencode_binary {
            config.opencode_binary = Some(pinned.clone());
        }
        let extension_allowlist = policy.allowed_extensions.clone();
        let allow_local_extensions = policy.local_extensions_allowed();
        let mut inner = Self {
            tx,
            wake,
            config,
            client: None,
            server: None,
            ssh_directory,
            connections,
            connection_secrets,
            active: None,
            subscription: None,
            cursors: HashMap::new(),
            pending_sessions: false,
            pending_messages: false,
            pending_inbox: false,
            pending_mcp: false,
            pending_catalog: false,
            mcp_attempts: 0,
            snippets: Vec::new(),
            tracked: Vec::new(),
            cached_sessions: HashMap::new(),
            next_flush: None,
            next_tunnel_check: None,
            extensions: {
                let mut extensions = ExtensionHost::new(rchamber_ext::default_root());
                extensions.set_context(HostContext {
                    theme: "dark".into(),
                    locale: "en".into(),
                    ..HostContext::default()
                });
                extensions.apply_policy(extension_allowlist, allow_local_extensions);
                extensions
            },
            next_extension_status: Some(Instant::now() + Duration::from_millis(1_200)),
            extension_status_due: HashMap::new(),
            extension_theme: "dark".into(),
            extension_locale: "en".into(),
            store: None,
            store_busy: HashSet::new(),
            next_extension_watch: None,
            active_project,
            active_project_path,
            viewer_selection: ViewerSnapshot::default(),
            audit: rchamber_trust::default_audit_dir().map(AuditLog::new),
            audit_enabled,
            next_capability_request: 1,
            pending_capability: HashMap::new(),
            last_boot_target: None,
            pending_search_sessions: HashMap::new(),
            pending_search_removals: HashSet::new(),
            next_search_flush: None,
            known_sessions: HashMap::new(),
            search_active: Arc::new(AtomicUsize::new(0)),
            multi_cancels: HashMap::new(),
            fuse_cancels: HashMap::new(),
            walkthrough_cancels: Arc::new(Mutex::new(HashMap::new())),
            tasks,
            scheduler_holder,
            scheduler_lease_dir,
            scheduler_rx,
            scheduler_tx,
            scheduler_leader: false,
            next_scheduler_tick: None,
            goals,
            goal_rx,
            goal_tx,
            goal_evals: HashMap::new(),
            models: Vec::new(),
            housekeeping_model,
            worktree_root,
            pending_usage: HashMap::new(),
            known_usage: HashMap::new(),
            next_usage_flush: None,
            usage_in_flight: Arc::new(AtomicBool::new(false)),
            project_trust,
            project_trust_path,
            policy,
        };
        inner
            .extensions
            .set_active_project(inner.active_project.clone());
        if let Some(problem) = secret_problem {
            inner.audit(
                "system",
                "secrets",
                problem.clone(),
                "warning",
                json!({ "connection_secrets_read_only": inner.connection_secrets.read_only }),
            );
            inner.emit(BackendEvent::Toast {
                kind: ToastKind::Warning,
                message: problem,
            });
        }
        if secret_report.changed() || secret_report.kept_inline > 0 {
            inner.audit(
                "system",
                "secrets",
                format!(
                    "Connection password migration: {} moved to the OS keychain, {} kept inline, {} references cleaned up",
                    secret_report.migrated, secret_report.kept_inline, secret_report.removed_refs
                ),
                if secret_report.migrated > 0 {
                    "migrated"
                } else if secret_report.kept_inline > 0 {
                    "fallback"
                } else {
                    "cleaned"
                },
                json!({
                    "migrated": secret_report.migrated,
                    "kept_inline": secret_report.kept_inline,
                    "removed_refs": secret_report.removed_refs,
                    "keychain_available": secret_report.keychain_available,
                    "reason": secret_report.reason,
                }),
            );
        }
        inner
    }

    async fn run(&mut self, mut actions: UnboundedReceiver<Action>) {
        self.emit_connections();
        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
        self.emit_project_trust();
        let mut queued_actions: VecDeque<Action> = VecDeque::new();
        loop {
            self.connect().await;
            self.emit_project_trust();
            // Requests that arrived while the boot was in flight are already
            // stale for the target that just finished; coalesce identical
            // ResolveBoot requests into the fresh outcome just emitted.
            while let Ok(action) = actions.try_recv() {
                if let Action::ResolveBoot { target } = &action
                    && self.last_boot_target.as_ref() == Some(target)
                {
                    continue;
                }
                queued_actions.push_back(action);
            }
            let mut sub = self.subscription.take();
            loop {
                if self.next_extension_watch.is_none() && self.extensions.has_watchable() {
                    self.next_extension_watch = Some(Instant::now() + EXTENSION_WATCH_INTERVAL);
                }
                let due = self.next_flush;
                let has_sub = sub.is_some();
                tokio::select! {
                    action = next_queued_action(&mut actions, &mut queued_actions) => {
                        match action {
                            Some(Action::Shutdown) | None => return,
                            Some(action) => match self.handle(action).await {
                                Control::Exit => return,
                                Control::Reconnect => break,
                                Control::Continue => {}
                            },
                        }
                    }
                    raw = async {
                        match sub.as_mut() {
                            Some(sub) => sub.rx.recv().await,
                            None => std::future::pending::<Option<RawEvent>>().await,
                        }
                    }, if has_sub => {
                        if let Some(raw) = raw {
                            self.event(raw).await;
                        }
                    }
                    _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                        self.flush().await;
                    }
                    _ = tokio::time::sleep_until(self.next_tunnel_check.unwrap_or_else(Instant::now)), if self.next_tunnel_check.is_some() => {
                        if self.server.as_mut().is_some_and(ServerHandle::ssh_exited) {
                            self.emit(BackendEvent::Connection(Connection::Failed(
                                "The SSH tunnel closed. Reconnectingâ€¦".into(),
                            )));
                            break;
                        }
                        self.next_tunnel_check = Some(Instant::now() + Duration::from_secs(1));
                    }
                    Some(event) = self.extensions.events.recv() => {
                        self.worker_event(event).await;
                    }
                    Some(message) = self.extensions.bridge_rx.recv() => {
                        self.extension_bridge(message).await;
                    }
                    _ = tokio::time::sleep_until(self.next_extension_status.unwrap_or_else(Instant::now)), if self.next_extension_status.is_some() => {
                        self.refresh_extension_status();
                    }
                    _ = tokio::time::sleep_until(self.next_extension_watch.unwrap_or_else(Instant::now)), if self.next_extension_watch.is_some() => {
                        self.watch_extensions();
                    }
                    _ = tokio::time::sleep_until(self.next_search_flush.unwrap_or_else(Instant::now)), if self.next_search_flush.is_some() => {
                        self.next_search_flush = None;
                        self.flush_search_sync();
                    }
                    _ = tokio::time::sleep_until(self.next_scheduler_tick.unwrap_or_else(Instant::now)), if self.next_scheduler_tick.is_some() => {
                        self.scheduler_tick().await;
                    }
                    Some(outcome) = self.scheduler_rx.recv() => {
                        self.handle_run_outcome(outcome).await;
                    }
                    Some(result) = self.goal_rx.recv() => {
                        self.handle_goal_result(result).await;
                    }
                    _ = tokio::time::sleep_until(self.next_usage_flush.unwrap_or_else(Instant::now)), if self.next_usage_flush.is_some() => {
                        self.next_usage_flush = None;
                        self.flush_usage_sync();
                    }
                }
            }
            if let Some(sub) = sub.take() {
                sub.stop();
            }
            self.subscription = None;
            self.drop_connection();
        }
    }

    fn boot_identity(&self) -> (BootTarget, Option<BootConnection>) {
        if let Some(id) = self.connections.active_id()
            && let Some(connection) = self.connections.find(id)
        {
            return (
                BootTarget::Connection(connection.id.clone()),
                Some(BootConnection {
                    id: connection.id.clone(),
                    name: connection.display_name(),
                    kind: connection.kind,
                    endpoint: (connection.kind == ConnectionKind::Endpoint)
                        .then(|| connection.endpoint.clone()),
                    ssh: (connection.kind == ConnectionKind::Ssh).then(|| connection.ssh.clone()),
                }),
            );
        }
        if self.config.ssh.is_some() || self.config.endpoint.is_some() {
            let kind = if self.config.ssh.is_some() {
                ConnectionKind::Ssh
            } else {
                ConnectionKind::Endpoint
            };
            return (
                BootTarget::Connection(String::new()),
                Some(BootConnection {
                    id: String::new(),
                    name: "Saved server".into(),
                    kind,
                    endpoint: self.config.endpoint.clone(),
                    ssh: self.config.ssh.clone(),
                }),
            );
        }
        (BootTarget::Local, None)
    }

    async fn accept_connection(&mut self, handle: ServerHandle) {
        self.client = Some(handle.client.clone());
        self.server = Some(handle);
        self.next_tunnel_check = self
            .config
            .ssh
            .is_some()
            .then(|| Instant::now() + Duration::from_secs(1));
        self.emit(BackendEvent::Connection(Connection::Ready));
        self.sync_extension_context();
        self.extensions.ensure_workers();
        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
        self.refresh_extension_status();
        if let Some(server) = &self.server {
            self.emit(BackendEvent::Server(Box::new(server.info.clone())));
        }
        if let Some(client) = &self.client {
            self.subscription = Some(client.subscribe(None));
        }
        self.bootstrap().await;
        self.start_search_sync();
        self.emit_scheduler_state();
        self.emit_goals();
        self.next_scheduler_tick = Some(Instant::now());
        self.schedule_usage_all(false);
    }

    async fn connect(&mut self) {
        self.emit(BackendEvent::Connection(Connection::Connecting));
        if (self.config.endpoint.is_some() && !self.policy.network_allowed())
            || (self.config.ssh.is_some() && !self.policy.ssh_allowed())
        {
            let reason = if self.config.ssh.is_some() && !self.policy.ssh_allowed() {
                "SSH connections are disabled by managed policy."
            } else {
                "Remote network connections are disabled by managed policy."
            };
            self.config.endpoint = None;
            self.config.ssh = None;
            self.config.password = None;
            self.ssh_directory = None;
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Warning,
                message: format!("{reason} Using the managed local server instead."),
            });
        }
        let started = Instant::now();
        let (target, connection) = self.boot_identity();
        self.last_boot_target = Some(target.clone());
        let cli = if connection.is_none() {
            local_cli_status(self.config.opencode_binary.as_deref().map(Path::new))
        } else {
            CliStatus::Missing
        };
        let outcome = if connection
            .as_ref()
            .is_some_and(|connection| connection.kind == ConnectionKind::Ssh)
        {
            match rchamber_api::ssh::launch(rchamber_api::SshLaunchOptions {
                target: self.config.ssh.clone().unwrap_or_default(),
                directory: self.ssh_directory.clone(),
            })
            .await
            {
                Ok(handle) => {
                    let version = handle.info.version.clone();
                    let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    self.accept_connection(handle).await;
                    BootOutcome {
                        target,
                        connection,
                        missing: false,
                        status: ProbeStatus::for_version(&version, latency_ms),
                        cli,
                        server_version: Some(version),
                    }
                }
                Err(err) => {
                    self.client = None;
                    self.server = None;
                    self.next_tunnel_check = None;
                    let reason = err.to_string();
                    self.emit(BackendEvent::Connection(Connection::Failed(reason.clone())));
                    BootOutcome {
                        target,
                        connection,
                        missing: false,
                        status: ProbeStatus::Unreachable { reason },
                        cli,
                        server_version: None,
                    }
                }
            }
        } else if let Some(url) = self.config.endpoint.clone() {
            let status = rchamber_api::probe(
                &url,
                self.config.password.as_deref(),
                Duration::from_secs(8),
            )
            .await;
            if status.is_connectable() {
                let options = LaunchOptions {
                    directory: self.config.workspace.as_ref().map(std::path::PathBuf::from),
                    binary: None,
                    port: None,
                    password: self.config.password.clone(),
                    external_url: Some(url),
                };
                match rchamber_api::launch(options).await {
                    Ok(handle) => {
                        let version = handle.info.version.clone();
                        self.accept_connection(handle).await;
                        BootOutcome {
                            target,
                            connection,
                            missing: false,
                            status,
                            cli,
                            server_version: Some(version),
                        }
                    }
                    Err(err) => {
                        self.client = None;
                        self.server = None;
                        self.next_tunnel_check = None;
                        let reason = err.to_string();
                        self.emit(BackendEvent::Connection(Connection::Failed(reason.clone())));
                        BootOutcome {
                            target,
                            connection,
                            missing: false,
                            status: ProbeStatus::Unreachable { reason },
                            cli,
                            server_version: None,
                        }
                    }
                }
            } else {
                self.client = None;
                self.server = None;
                self.next_tunnel_check = None;
                self.emit(BackendEvent::Connection(Connection::Failed(
                    status.summary(),
                )));
                BootOutcome {
                    target,
                    connection,
                    missing: false,
                    status,
                    cli,
                    server_version: None,
                }
            }
        } else {
            let binary = self
                .config
                .opencode_binary
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(std::path::PathBuf::from);
            let options = LaunchOptions {
                directory: self.config.workspace.as_ref().map(std::path::PathBuf::from),
                binary,
                port: None,
                password: self.config.password.clone(),
                external_url: None,
            };
            match rchamber_api::launch(options).await {
                Ok(handle) => {
                    let version = handle.info.version.clone();
                    let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    self.accept_connection(handle).await;
                    BootOutcome {
                        target,
                        connection,
                        missing: false,
                        status: ProbeStatus::Ok { latency_ms },
                        cli,
                        server_version: Some(version),
                    }
                }
                Err(err) => {
                    self.client = None;
                    self.server = None;
                    self.next_tunnel_check = None;
                    self.emit(BackendEvent::Connection(Connection::Failed(
                        err.to_string(),
                    )));
                    BootOutcome {
                        target,
                        connection,
                        missing: false,
                        status: local_error_status(&err),
                        cli,
                        server_version: None,
                    }
                }
            }
        };
        self.emit(BackendEvent::BootOutcome(Box::new(outcome)));
    }

    fn drop_connection(&mut self) {
        self.server = None;
        self.client = None;
        self.subscription = None;
        self.active = None;
        self.cursors.clear();
        self.pending_mcp = false;
        self.mcp_attempts = 0;
        self.next_tunnel_check = None;
    }

    async fn bootstrap(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        tracing::debug!("bootstrapping OpenCode client");
        let commands = with_retry(|| {
            let client = client.clone();
            async move { client.commands().await }
        })
        .await;
        let projects = with_retry(|| {
            let client = client.clone();
            async move { client.projects().await }
        })
        .await;
        let vcs = with_retry(|| {
            let client = client.clone();
            async move { client.vcs_info().await }
        })
        .await;
        let skills = with_retry(|| {
            let client = client.clone();
            async move { client.skills().await }
        })
        .await;
        self.load_catalog(&client).await;
        match commands {
            Ok(commands) => self.emit(BackendEvent::Commands(commands)),
            Err(err) => self.error("Could not load commands", err),
        }
        match projects {
            Ok(projects) => self.emit(BackendEvent::Projects {
                connection: self.connections.active_id().map(str::to_string),
                projects,
            }),
            Err(err) => self.error("Could not load projects", err),
        }
        match vcs {
            Ok(vcs) => self.emit(BackendEvent::Vcs(Some(vcs))),
            Err(_) => self.emit(BackendEvent::Vcs(None)),
        }
        if let Ok(skills) = skills {
            self.emit(BackendEvent::Skills(skills))
        }
        self.load_mcp(&client).await;
        self.reload_snippets(client.directory());
        if self.config.ssh.is_some() || !self.tracked.is_empty() {
            self.refresh_sessions(&client).await;
        }
        if self
            .extensions
            .catalog()
            .iter()
            .any(|extension| extension.source.is_managed())
        {
            self.refresh_store(false).await;
        }
    }

    fn reload_snippets(&mut self, workspace: Option<&str>) {
        let snippets = snippets::load(workspace);
        self.emit(BackendEvent::Snippets(snippets.clone()));
        self.snippets = snippets;
    }

    async fn handle(&mut self, action: Action) -> Control {
        if let Action::SetTrackedProjects(projects) = &action {
            let directories: HashSet<&str> = projects
                .iter()
                .map(|project| project.directory.as_str())
                .collect();
            self.cached_sessions
                .retain(|directory, _| directories.contains(directory.as_str()));
            self.tracked = projects.clone();
            self.sync_extension_context();
            if let Some(client) = self.client.clone() {
                self.refresh_sessions(&client).await;
            }
            return Control::Continue;
        }
        if let Action::SetActiveProject(project) = &action {
            self.set_active_project_context(project.clone(), project.clone());
            return Control::Continue;
        }
        if let Action::SetActiveProjectContext { id, directory } = &action {
            self.set_active_project_context(id.clone(), directory.clone());
            return Control::Continue;
        }
        if let Action::SetAuditEnabled(enabled) = &action {
            let enabled = *enabled;
            if enabled != self.audit_enabled {
                if enabled {
                    self.audit_enabled = true;
                    self.audit(
                        "user",
                        "audit",
                        "Audit logging enabled",
                        "enabled",
                        json!({}),
                    );
                } else {
                    self.audit(
                        "user",
                        "audit",
                        "Audit logging disabled",
                        "disabled",
                        json!({}),
                    );
                    self.audit_enabled = false;
                }
            }
            return Control::Continue;
        }
        if let Action::SetViewerSelection(selection) = &action {
            self.viewer_selection.set(selection.clone());
            return Control::Continue;
        }
        if let Action::CancelMultiRun { group_id } = &action {
            if let Some(flag) = self.multi_cancels.get(group_id) {
                flag.store(true, Ordering::SeqCst);
            }
            return Control::Continue;
        }
        if let Action::CancelFuse { request_id } = &action {
            if let Some(flag) = self.fuse_cancels.get(request_id) {
                flag.store(true, Ordering::SeqCst);
            }
            return Control::Continue;
        }
        if let Action::WorktreeCommandAudit {
            project,
            worktree,
            phase,
            command,
            outcome,
        } = &action
        {
            let redacted = crate::worktree::redact_command(command);
            self.audit(
                "user",
                "worktree-command",
                format!("Worktree {phase} command {outcome}"),
                outcome.as_str(),
                json!({
                    "project": project,
                    "worktree": worktree,
                    "phase": phase,
                    "command": redacted,
                    "outcome": outcome,
                }),
            );
            return Control::Continue;
        }
        if let Action::ConnectServer { id } = &action {
            self.connections = ConnectionsStore::load();
            self.connection_secrets = ConnectionSecrets::load();
            let keychain = crate::vault::keychain_store();
            let report = sync_secrets(
                &mut self.connections,
                &mut self.connection_secrets,
                keychain,
            );
            if report.changed() {
                let _ = self.save_connections();
                let _ = self.save_connection_secrets();
            }
            let target = id
                .as_ref()
                .and_then(|id| self.connections.find(id).cloned());
            if id.is_some() && target.is_none() {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Error,
                    message: "That server connection no longer exists.".into(),
                });
                return Control::Continue;
            }
            if let Some(connection) = &target
                && let Some(reason) = self.connection_policy_error(connection.kind)
            {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Error,
                    message: reason.to_string(),
                });
                return Control::Continue;
            }
            match target {
                Some(connection) => self.use_connection(&connection),
                None => {
                    self.config.ssh = None;
                    self.config.endpoint = None;
                    self.config.password = None;
                    self.ssh_directory = None;
                }
            }
            self.connections
                .set_active(id.clone(), crate::state::now_ms());
            self.save_connections();
            self.emit_connections();
            return Control::Reconnect;
        }
        if let Action::SaveConnection { draft } = &action {
            return self.handle_save_connection(draft.clone(), false);
        }
        if let Action::ConnectDraft { draft } = &action {
            return self.handle_save_connection(draft.clone(), true);
        }
        if let Action::ResolveBoot { target } = &action {
            match target.clone() {
                BootTarget::Local => {
                    self.config.ssh = None;
                    self.config.endpoint = None;
                    self.config.password = None;
                    self.ssh_directory = None;
                    self.connections.set_active(None, crate::state::now_ms());
                    self.save_connections();
                    self.emit_connections();
                    return Control::Reconnect;
                }
                BootTarget::Connection(id) => {
                    self.connections = ConnectionsStore::load();
                    self.connection_secrets = ConnectionSecrets::load();
                    let keychain = crate::vault::keychain_store();
                    let report = sync_secrets(
                        &mut self.connections,
                        &mut self.connection_secrets,
                        keychain,
                    );
                    if report.changed() {
                        let _ = self.save_connections();
                        let _ = self.save_connection_secrets();
                    }
                    if id.is_empty()
                        && (self.config.endpoint.is_some() || self.config.ssh.is_some())
                    {
                        return Control::Reconnect;
                    }
                    let Some(connection) = self.connections.find(&id).cloned() else {
                        let reason = "That server connection no longer exists.".to_string();
                        self.emit(BackendEvent::Connection(Connection::Failed(reason.clone())));
                        self.emit(BackendEvent::BootOutcome(Box::new(BootOutcome {
                            target: BootTarget::Connection(id),
                            connection: None,
                            missing: true,
                            status: ProbeStatus::Unreachable { reason },
                            cli: CliStatus::Missing,
                            server_version: None,
                        })));
                        return Control::Continue;
                    };
                    if let Some(reason) = self.connection_policy_error(connection.kind) {
                        let reason = reason.to_string();
                        self.client = None;
                        self.server = None;
                        self.config.endpoint = None;
                        self.config.ssh = None;
                        self.config.password = None;
                        self.ssh_directory = None;
                        self.emit(BackendEvent::Connection(Connection::Failed(reason.clone())));
                        self.emit(BackendEvent::BootOutcome(Box::new(BootOutcome {
                            target: BootTarget::Connection(id.clone()),
                            connection: Some(BootConnection {
                                id: connection.id.clone(),
                                name: connection.display_name(),
                                kind: connection.kind,
                                endpoint: (connection.kind == ConnectionKind::Endpoint)
                                    .then(|| connection.endpoint.clone()),
                                ssh: (connection.kind == ConnectionKind::Ssh)
                                    .then(|| connection.ssh.clone()),
                            }),
                            missing: false,
                            status: ProbeStatus::Unreachable { reason },
                            cli: CliStatus::Missing,
                            server_version: None,
                        })));
                        return Control::Continue;
                    }
                    self.use_connection(&connection);
                    self.connections
                        .set_active(Some(id), crate::state::now_ms());
                    self.save_connections();
                    self.emit_connections();
                    return Control::Reconnect;
                }
            }
        }
        if let Action::ProbeConnection { draft, request_id } = &action {
            let request_id = *request_id;
            let draft = draft.clone();
            let status = if let Some(reason) = self.connection_policy_error(draft.kind) {
                ProbeStatus::Unreachable {
                    reason: reason.to_string(),
                }
            } else {
                self.probe_draft(&draft).await
            };
            self.emit(BackendEvent::ProbeResult { request_id, status });
            return Control::Continue;
        }
        if let Action::ValidateBinary { path, request_id } = &action {
            if let Some(pinned) = &self.policy.opencode_binary
                && path.trim() != pinned
            {
                let request_id = *request_id;
                self.emit(BackendEvent::BinaryValidated {
                    request_id,
                    path: path.clone(),
                    result: Err(format!(
                        "The OpenCode binary is pinned by managed policy to {pinned}."
                    )),
                });
                return Control::Continue;
            }
            let path = path.clone();
            let validation_path = path.clone();
            let request_id = *request_id;
            let result = tokio::task::spawn_blocking(move || {
                let candidate = std::path::PathBuf::from(&validation_path);
                rchamber_api::process::validate_opencode_binary(&candidate)
                    .map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|error| Err(format!("validation could not run: {error}")));
            self.emit(BackendEvent::BinaryValidated {
                request_id,
                path,
                result,
            });
            return Control::Continue;
        }
        if let Action::SetOpencodeBinary { path } = &action {
            if let Some(pinned) = &self.policy.opencode_binary {
                self.config.opencode_binary = Some(pinned.clone());
                if path.as_deref().map(str::trim) != Some(pinned.as_str()) {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message: format!(
                            "The OpenCode binary is pinned by managed policy to {pinned}."
                        ),
                    });
                }
            } else {
                self.config.opencode_binary = path
                    .as_ref()
                    .map(|path| path.trim().to_string())
                    .filter(|path| !path.is_empty());
            }
            if self.config.endpoint.is_none() && self.config.ssh.is_none() {
                return Control::Reconnect;
            }
            return Control::Continue;
        }
        if let Action::DeleteConnection { id } = &action {
            self.connections = ConnectionsStore::load();
            self.connection_secrets = ConnectionSecrets::load();
            let removed_name = self
                .connections
                .find(id)
                .map(|connection| connection.display_name())
                .unwrap_or_else(|| id.clone());
            self.connections.remove(id);
            // Delete the stored secret using the reference's actual account.
            let deleted_account = delete_connection_secret(
                &mut self.connection_secrets,
                crate::vault::keychain_store(),
                id,
            );
            let _ = sync_secrets(
                &mut self.connections,
                &mut self.connection_secrets,
                crate::vault::keychain_store(),
            );
            if !self.save_connections() {
                self.connections = ConnectionsStore::load();
                self.connection_secrets = ConnectionSecrets::load();
                self.emit_connections();
                return Control::Continue;
            }
            let _ = self.save_connection_secrets();
            self.emit_connections();
            self.audit(
                "user",
                "connection",
                format!("Removed server connection \"{removed_name}\""),
                "removed",
                json!({ "connection": id, "deleted_secret_account": deleted_account }),
            );
            return Control::Continue;
        }
        if let Some(control) = self.handle_extension_action(&action).await {
            return control;
        }
        if let Some(control) = self.handle_git_action(&action) {
            return control;
        }
        if let Action::DraftCommitMessage {
            workspace,
            request_id,
            model,
        } = &action
        {
            self.spawn_draft_commit_message(workspace.clone(), *request_id, model.clone());
            return Control::Continue;
        }
        if let Some(control) = self.handle_github_action(&action) {
            return control;
        }
        if let Some(control) = self.handle_walkthrough_action(&action) {
            return control;
        }
        if let Some(control) = self.handle_usage_action(&action).await {
            return control;
        }
        if let Some(control) = self.handle_search_action(&action).await {
            return control;
        }
        if let Action::SetHelperSettings {
            housekeeping_model,
            worktree_root,
        } = &action
        {
            self.housekeeping_model = housekeeping_model.clone();
            self.worktree_root = worktree_root.clone();
            return Control::Continue;
        }
        if let Some(control) = self.handle_scheduled_admin(&action).await {
            return control;
        }
        if let Some(control) = self.handle_goal_action(&action).await {
            return control;
        }
        if let Some(control) = self.handle_integrations_action(&action) {
            return control;
        }
        let Some(client) = self.client.clone() else {
            match action {
                Action::Reconnect => return Control::Reconnect,
                Action::Shutdown => return Control::Exit,
                Action::SetWorkspace(directory) => {
                    self.config.workspace = Some(directory.clone());
                    self.set_active_project_context(
                        Some(directory.clone()),
                        Some(directory.clone()),
                    );
                    self.viewer_selection.clear();
                    self.emit(BackendEvent::WorkspaceChanged(directory));
                    return Control::Reconnect;
                }
                _ => {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: "Not connected to an OpenCode server".into(),
                    });
                    return Control::Continue;
                }
            }
        };
        if let Action::RunScheduledTaskNow { id } = &action {
            self.start_manual_run(id);
            return Control::Continue;
        }
        match action {
            Action::SetTrackedProjects(_)
            | Action::SetActiveProject(_)
            | Action::SetActiveProjectContext { .. }
            | Action::SetAuditEnabled(_)
            | Action::SetViewerSelection(_) => {}
            Action::SetHelperSettings { .. }
            | Action::SaveScheduledTask { .. }
            | Action::DeleteScheduledTask { .. }
            | Action::SetScheduledTaskEnabled { .. }
            | Action::RunScheduledTaskNow { .. }
            | Action::CancelScheduledTaskQueued { .. }
            | Action::ApproveLoop { .. }
            | Action::SetGoal { .. }
            | Action::GoalCommand { .. } => {}
            Action::SelectSession(id) => {
                self.activate(client, id).await;
            }
            Action::CreateSession {
                directory,
                prompt,
                files,
                model,
                agent,
                allow_all,
            } => {
                let directory = self.ssh_directory.clone().unwrap_or(directory);
                let permissions = allow_all.then(|| {
                    serde_json::json!([
                        { "action": "*", "resource": "*", "effect": "allow" }
                    ])
                });
                match client
                    .create_session(
                        &directory,
                        None,
                        agent.as_deref(),
                        model.as_ref(),
                        permissions.as_ref(),
                    )
                    .await
                {
                    Ok(mut session) => {
                        let id = session.id.clone();
                        mark_work_open(&mut session);
                        if let Some(metadata) = session.metadata.clone()
                            && let Err(err) = client.update_session_metadata(&id, metadata).await
                        {
                            self.error("Could not track session", err);
                        }
                        self.emit(BackendEvent::SessionUpsert(Box::new(session)));
                        self.activate(client.clone(), id.clone()).await;
                        if let Some(prompt) = prompt.filter(|p| !p.trim().is_empty()) {
                            self.send_prompt(&client, &id, &prompt, &files, "steer", false)
                                .await;
                        }
                    }
                    Err(err) => {
                        self.error("Could not create session", remote_error(&directory, err))
                    }
                }
            }
            Action::Send {
                session_id,
                text,
                files,
                delivery,
            } => {
                if text.trim().is_empty() && files.is_empty() {
                    return Control::Continue;
                }
                self.send_prompt(&client, &session_id, &text, &files, &delivery, false)
                    .await;
            }
            Action::RunShell {
                session_id,
                command,
            } => {
                let command = command.trim();
                if command.is_empty() {
                    return Control::Continue;
                }
                match client.shell(&session_id, command).await {
                    Ok(()) => {
                        self.active = Some(session_id.clone());
                        self.emit(BackendEvent::PromptQueued {
                            session_id: session_id.clone(),
                        });
                        tokio::time::sleep(std::time::Duration::from_millis(140)).await;
                        self.refresh_messages(&client, &session_id).await;
                    }
                    Err(err) => self.error("Could not run shell command", err),
                }
            }
            Action::BackgroundSession(session_id) => {
                match client.background_session(&session_id).await {
                    Ok(()) => {
                        tokio::time::sleep(std::time::Duration::from_millis(140)).await;
                        self.refresh_messages(&client, &session_id).await;
                    }
                    Err(err) => self.error("Could not move tools to background", err),
                }
            }
            Action::LoadInbox(session_id) => {
                self.refresh_inbox(&client, &session_id).await;
            }
            Action::CancelInbox {
                session_id,
                inbox_id,
            } => match client.cancel_inbox(&session_id, &inbox_id).await {
                Ok(()) => self.refresh_inbox(&client, &session_id).await,
                Err(err) => self.error("Could not cancel queued message", err),
            },
            Action::SetInboxDelivery {
                session_id,
                inbox_id,
                delivery,
            } => match client
                .set_inbox_delivery(&session_id, &inbox_id, &delivery)
                .await
            {
                Ok(()) => self.refresh_inbox(&client, &session_id).await,
                Err(err) => self.error("Could not change delivery", err),
            },
            Action::ReorderInbox {
                session_id,
                inbox_ids,
            } => {
                self.reorder_inbox(&client, &session_id, &inbox_ids).await;
            }
            Action::Interrupt(session_id) => match client.interrupt(&session_id).await {
                Ok(()) => self.emit(BackendEvent::Toast {
                    kind: ToastKind::Info,
                    message: "Stopping the agentâ€¦".into(),
                }),
                Err(err) => self.error("Could not stop the agent", err),
            },
            Action::RenameSession { id, title } => match client.rename_session(&id, &title).await {
                Ok(()) => {
                    if let Some(meta) = self.known_sessions.get_mut(&id) {
                        meta.title = title.clone();
                        let meta = meta.clone();
                        self.pending_search_sessions.insert(id.clone(), Some(meta));
                        self.arm_search_flush(Duration::from_millis(300));
                    }
                    self.emit(BackendEvent::Live(LiveEvent::SessionRenamed {
                        session_id: id,
                        title,
                    }));
                }
                Err(err) => self.error("Could not rename session", err),
            },
            Action::ArchiveSession { id, archived } => {
                match client.archive_session(&id, archived).await {
                    Ok(()) => {
                        if let Some(meta) = self.known_sessions.get_mut(&id) {
                            meta.archived = archived;
                            let meta = meta.clone();
                            self.pending_search_sessions.insert(id.clone(), Some(meta));
                            self.arm_search_flush(Duration::from_millis(300));
                        }
                        self.schedule_sessions();
                        if archived {
                            self.emit(BackendEvent::SessionRemoved(id));
                        }
                    }
                    Err(err) => self.error("Could not archive session", err),
                }
            }
            Action::DeleteSession(id) => match client.delete_session(&id).await {
                Ok(()) => {
                    self.known_sessions.remove(&id);
                    // Usage roll-up rows are never removed for a deleted session.
                    self.pending_usage.remove(&id);
                    self.known_usage.remove(&id);
                    self.schedule_search_removal(&id);
                    self.emit(BackendEvent::SessionRemoved(id));
                    self.schedule_sessions();
                }
                Err(err) => self.error("Could not delete session", err),
            },
            Action::SetSessionPinned { id, pinned } => {
                self.set_session_metadata_flag(&client, &id, "pinned", pinned)
                    .await;
            }
            Action::SetSessionWork { id, work } => {
                self.set_session_metadata_flag(&client, &id, "work", work)
                    .await;
            }
            Action::SetSessionPermissions { id, allow_all } => {
                let permissions = if allow_all {
                    serde_json::json!([
                        { "action": "*", "resource": "*", "effect": "allow" }
                    ])
                } else {
                    serde_json::json!([])
                };
                match client.update_session_permissions(&id, &permissions).await {
                    Ok(()) => {
                        self.audit(
                            "user",
                            "permission",
                            format!(
                                "Session permissions set to {}",
                                if allow_all { "allow all" } else { "ask" }
                            ),
                            if allow_all { "allowed" } else { "updated" },
                            json!({ "session": id, "allow_all": allow_all }),
                        );
                        match client.get_session(&id).await {
                            Ok(session) => {
                                self.emit(BackendEvent::SessionUpsert(Box::new(session)));
                            }
                            Err(err) => self.error("Could not reload session", err),
                        }
                    }
                    Err(err) => self.error("Could not change permissions", err),
                }
            }
            Action::MarkSessionViewed(id) => match view_session(&client, &id).await {
                Ok(Some(idle)) => {
                    self.emit(BackendEvent::SessionViewed { id, idle });
                }
                Ok(None) => {}
                Err(err) => self.error("Could not mark session as viewed", err),
            },
            Action::MarkAllSessionsViewed(ids) => {
                let mut failed = 0usize;
                for id in ids.into_iter().take(2000) {
                    match view_session(&client, &id).await {
                        Ok(Some(idle)) => {
                            self.emit(BackendEvent::SessionViewed { id, idle });
                        }
                        Ok(None) => {}
                        Err(_) => failed += 1,
                    }
                }
                if failed > 0 {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message: format!("Could not mark {failed} sessions as viewed"),
                    });
                }
            }
            Action::MoveSession { id, directory } => {
                if let Err(err) = client.move_session(&id, &directory).await {
                    self.error("Could not move session", err);
                } else {
                    self.refresh_sessions(&client).await;
                }
            }
            Action::ArchiveSessions { ids, archived } => {
                let mut changed = false;
                let mut failed = 0usize;
                for id in ids {
                    match client.archive_session(&id, archived).await {
                        Ok(()) => changed = true,
                        Err(_) => failed += 1,
                    }
                }
                if failed > 0 {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message: format!("Could not archive {failed} sessions"),
                    });
                }
                if changed {
                    self.schedule_sessions();
                    self.emit(BackendEvent::Live(LiveEvent::SessionsDirty));
                }
            }
            Action::DeleteSessions(ids) => {
                let mut failed = 0usize;
                for id in ids {
                    match client.delete_session(&id).await {
                        Ok(()) => {
                            self.known_sessions.remove(&id);
                            self.schedule_search_removal(&id);
                            self.emit(BackendEvent::SessionRemoved(id));
                        }
                        Err(_) => failed += 1,
                    }
                }
                if failed > 0 {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message: format!("Could not delete {failed} sessions"),
                    });
                }
                self.schedule_sessions();
            }
            Action::SwitchModel { session_id, model } => {
                match client.switch_model(&session_id, &model).await {
                    Ok(()) => {
                        self.emit(BackendEvent::Live(LiveEvent::SessionModel {
                            session_id,
                            model,
                        }));
                    }
                    Err(err) => self.error("Could not switch model", err),
                }
            }
            Action::SwitchAgent { session_id, agent } => {
                match client.switch_agent(&session_id, &agent).await {
                    Ok(()) => {
                        self.emit(BackendEvent::Live(LiveEvent::SessionAgent {
                            session_id,
                            agent,
                        }));
                    }
                    Err(err) => self.error("Could not switch agent", err),
                }
            }
            Action::ReplyPermission {
                session_id,
                request_id,
                decision,
                message,
            } => {
                let decision_label = match decision.as_str() {
                    "once" | "always" => "approved",
                    "reject" => "denied",
                    _ => "answered",
                };
                let reason = message
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty());
                match client
                    .reply_permission(&session_id, &request_id, &decision, reason)
                    .await
                {
                    Ok(()) => {
                        self.audit(
                            "user",
                            "permission",
                            format!("Permission {decision_label} for {request_id}"),
                            decision_label,
                            json!({
                                "session": session_id,
                                "request_id": request_id,
                                "reply": decision,
                            }),
                        );
                        self.emit(BackendEvent::Live(LiveEvent::PermissionReplied {
                            session_id,
                            request_id,
                        }));
                    }
                    Err(err) => {
                        self.audit(
                            "user",
                            "permission",
                            format!("Permission reply failed for {request_id}"),
                            "failed",
                            json!({ "session": session_id, "request_id": request_id }),
                        );
                        self.error("Could not answer permission", err);
                    }
                }
            }
            Action::ReplyForm {
                session_id,
                form_id,
                answer,
            } => match client.reply_form(&session_id, &form_id, &answer).await {
                Ok(()) => {
                    self.emit(BackendEvent::Live(LiveEvent::FormReplied {
                        session_id,
                        form_id,
                    }));
                }
                Err(err) => self.error("Could not submit answer", err),
            },
            Action::CancelForm { session_id, form_id } => {
                match client.cancel_form(&session_id, &form_id, None).await {
                    Ok(()) => {
                        self.emit(BackendEvent::Live(LiveEvent::FormReplied {
                            session_id,
                            form_id,
                        }));
                    }
                    Err(err) => self.error("Could not dismiss question", err),
                }
            }
            Action::ForkSession { session_id, before } => {
                match client
                    .fork_session(&session_id, Some(before.as_str()))
                    .await
                {
                    Ok(session) => {
                        let id = session.id.clone();
                        self.emit(BackendEvent::SessionUpsert(Box::new(session)));
                        self.activate(client.clone(), id).await;
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Success,
                            message: "Forked into a new session".into(),
                        });
                    }
                    Err(err) => self.error("Could not fork session", err),
                }
            }
            Action::RevertSession {
                session_id,
                message_id,
                files,
            } => match client.revert_stage(&session_id, &message_id, files).await {
                Ok(_) => {
                    self.refresh_session(&client, &session_id).await;
                    self.refresh_messages(&client, &session_id).await;
                    self.emit(BackendEvent::Live(LiveEvent::MessagesDirty { session_id }));
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Info,
                        message: "Conversation reverted. Use Undo to restore it.".into(),
                    });
                }
                Err(err) => self.error("Could not revert conversation", err),
            },
            Action::ClearRevert { session_id } => match client.revert_clear(&session_id).await {
                Ok(()) => {
                    self.refresh_session(&client, &session_id).await;
                    self.refresh_messages(&client, &session_id).await;
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Success,
                        message: "Revert undone".into(),
                    });
                }
                Err(err) => self.error("Could not undo revert", err),
            },
            Action::LaunchMultiRun {
                group_id,
                group_title,
                shared_directory,
                worktree_mode,
                repo,
                worktree_root,
                base,
                runs,
            } => {
                let directory = self
                    .ssh_directory
                    .clone()
                    .unwrap_or_else(|| shared_directory.clone());
                self.spawn_multi_run(
                    client.clone(),
                    group_id,
                    group_title,
                    directory,
                    worktree_mode,
                    repo,
                    worktree_root,
                    base,
                    runs,
                );
            }
            Action::FuseRuns {
                request_id,
                group_id,
                group_title,
                judge,
                directory,
                answers,
            } => {
                self.spawn_fuse(
                    client.clone(),
                    request_id,
                    group_id,
                    group_title,
                    judge,
                    directory,
                    answers,
                );
            }
            Action::SetWorkspace(directory) => {
                if self.config.ssh.is_some() {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Info,
                        message: "Edit the SSH connection to change its remote folder.".into(),
                    });
                    return Control::Continue;
                }
                self.config.workspace = Some(directory.clone());
                self.set_active_project_context(Some(directory.clone()), Some(directory.clone()));
                self.viewer_selection.clear();
                let mut next = client.clone();
                next.set_directory(Some(directory.clone()));
                self.client = Some(next.clone());
                self.emit(BackendEvent::WorkspaceChanged(directory.clone()));
                self.reload_snippets(next.directory());
                self.refresh_sessions(&next).await;
                match next.projects().await {
                    Ok(projects) => self.emit(BackendEvent::Projects {
                        connection: self.connections.active_id().map(str::to_string),
                        projects,
                    }),
                    Err(err) => self.error("Could not load projects", err),
                }
            }
            Action::LoadSessionPreview(id) => {
                let text = match client.list_messages(&id, 1).await {
                    Ok(messages) => messages.last().map(preview_text).unwrap_or_default(),
                    Err(_) => String::new(),
                };
                self.emit(BackendEvent::SessionPreview { id, text });
            }
            Action::LoadSessionAnswer { session_id } => {
                match client.list_messages(&session_id, 50).await {
                    Ok(messages) => {
                        let text = messages.iter().rev().find_map(|message| match message {
                            Message::Assistant(assistant) => {
                                let text =
                                    rchamber_api::models::text_from_parts(&assistant.content);
                                (!text.trim().is_empty()).then_some(text)
                            }
                            _ => None,
                        });
                        self.emit(BackendEvent::SessionAnswerLoaded {
                            session_id,
                            text,
                            error: None,
                        });
                    }
                    Err(error) => self.emit(BackendEvent::SessionAnswerLoaded {
                        session_id,
                        text: None,
                        error: Some(error.to_string()),
                    }),
                }
            }
            Action::LoadOlder(session_id) => {
                let cursor = self.cursors.get(&session_id).cloned().flatten();
                if let Some(cursor) = cursor {
                    match client.list_messages_before(&session_id, 100, &cursor).await {
                        Ok((messages, previous)) => {
                            if let Some(slot) = self.cursors.get_mut(&session_id) {
                                *slot = previous.clone();
                            }
                            self.emit(BackendEvent::OlderMessages {
                                session_id,
                                messages,
                                next: previous,
                            });
                        }
                        Err(err) => self.error("Could not load earlier messages", err),
                    }
                }
            }
            Action::LoadDiff(session_id) => match client.session_diff(&session_id).await {
                Ok(files) => self.emit(BackendEvent::Diff { session_id, files }),
                Err(err) => self.error("Could not load changes", err),
            },
            Action::LoadContextUsage(session_id) => {
                match client.context_usage(&session_id).await {
                    Ok(usage) => self.emit(BackendEvent::ContextUsage {
                        session_id,
                        usage: Some(usage),
                    }),
                    Err(_) => self.emit(BackendEvent::ContextUsage {
                        session_id,
                        usage: None,
                    }),
                }
            }
            Action::LoadDirectory(path) => match client.fs_list(&path).await {
                Ok(entries) => self.emit(BackendEvent::Files { path, entries }),
                Err(err) => self.error("Could not read directory", err),
            },
            Action::LoadFile(path) => match client.fs_read(&path).await {
                Ok(bytes) => self.emit(BackendEvent::FileContents { path, bytes }),
                Err(err) => self.error("Could not read file", err),
            },
            Action::SearchFiles(query) => match client.fs_find(&query, 60).await {
                Ok(entries) => self.emit(BackendEvent::FileSearch { query, entries }),
                Err(err) => self.error("Could not search files", err),
            },
            Action::ConnectServer { .. }
            | Action::SaveConnection { .. }
            | Action::ConnectDraft { .. }
            | Action::DeleteConnection { .. }
            | Action::ResolveBoot { .. }
            | Action::ProbeConnection { .. }
            | Action::ValidateBinary { .. }
            | Action::SetOpencodeBinary { .. }
            | Action::InstallExtension { .. }
            | Action::InstallExtensionUrl { .. }
            | Action::ApproveExtension { .. }
            | Action::ApproveExtensionCapability { .. }
            | Action::DenyExtensionCapability { .. }
            | Action::RevokeExtensionGrant { .. }
            | Action::SetExtensionEnabled { .. }
            | Action::RemoveExtension(_)
            | Action::ReloadExtension(_)
            | Action::ExtensionCall { .. }
            | Action::ExtensionMentions { .. }
            | Action::ExtensionBlock { .. }
            | Action::ExtensionCommand { .. }
            | Action::ExtensionAction { .. }
            | Action::ExtensionStatusRefresh
            | Action::LoadExtensionStore { .. }
            | Action::InstallStoreExtension { .. }
            | Action::UpdateStoreExtension { .. }
            | Action::SetExtensionAppearance { .. } => {}
            Action::GitRefresh { .. }
            | Action::GitApplyHunk { .. }
            | Action::GitApplyLines { .. }
            | Action::GitApplyPatch { .. }
            | Action::GitFileAction { .. }
            | Action::GitBlob { .. }
            | Action::GitBranchDiff { .. }
            | Action::DraftCommitMessage { .. }
            | Action::GitHubTestConnection { .. }
            | Action::GitHubRefreshPr { .. }
            | Action::GitHubCreatePr { .. }
            | Action::WorktreeList { .. }
            | Action::WorktreeCreate { .. }
            | Action::WorktreeArchive { .. }
            | Action::WorktreeRestore { .. }
            | Action::WorktreeCheck { .. }
            | Action::WorktreeCommandAudit { .. }
            | Action::CancelMultiRun { .. }
            | Action::CancelFuse { .. }
            | Action::WalkthroughLookup { .. }
            | Action::WalkthroughGenerate { .. }
            | Action::WalkthroughCancel { .. }
            | Action::UsageLoad
            | Action::UsageReset
            | Action::UsageSyncNow
            | Action::QuotaLoad
            | Action::QuotaRefresh { .. }
            | Action::InstallMcpServer { .. }
            | Action::UninstallMcpServer { .. }
            | Action::RestoreMcpConfigBackup { .. }
            | Action::SetProjectConfigTrust { .. }
            | Action::RevokeProjectConfigTrust { .. }
            | Action::RefreshProjectTrust => {}
            Action::SearchMessages { .. }
            | Action::RefreshSearchStatus
            | Action::ReindexSearch
            | Action::ClearSearchIndex
            | Action::SearchFileContents { .. }
            | Action::FileTreeOp { .. } => {}
            Action::Reconnect => return Control::Reconnect,
            Action::Shutdown => return Control::Exit,
        }
        Control::Continue
    }

    fn handle_walkthrough_action(&mut self, action: &Action) -> Option<Control> {
        match action {
            Action::WalkthroughLookup {
                workspace,
                request_id,
                target,
                model,
                language,
                content_hash,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let target = target.clone();
                let model_key = model.key();
                let language = language.clone();
                let content_hash = content_hash.clone();
                let key = walkthrough::CacheKey {
                    target: target.clone(),
                    model: model_key.clone(),
                    language: language.clone(),
                    content_hash: content_hash.clone(),
                };
                let tx = self.tx.clone();
                let wake = self.wake.clone();
                tokio::spawn(async move {
                    let entry = tokio::task::spawn_blocking(move || walkthrough::load_cached(&key))
                        .await
                        .ok()
                        .flatten();
                    let _ = tx.send(BackendEvent::WalkthroughLoaded {
                        workspace,
                        request_id,
                        result: Ok(walkthrough::WalkthroughPayload {
                            entry,
                            generated: false,
                            target,
                            model: model_key,
                            language,
                            content_hash,
                        }),
                    });
                    wake();
                });
                Some(Control::Continue)
            }
            Action::WalkthroughGenerate {
                workspace,
                request_id,
                source,
                model,
                language,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let source = source.clone();
                let model = model.clone();
                let language = language.clone();
                let client = self.client.clone();
                let tx = self.tx.clone();
                let wake = self.wake.clone();
                let cancels = self.walkthrough_cancels.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                if let Ok(mut map) = cancels.lock() {
                    map.insert(request_id, cancel.clone());
                }
                tokio::spawn(async move {
                    let result = run_walkthrough_generate(
                        client,
                        workspace.clone(),
                        source,
                        model,
                        language,
                        cancel,
                    )
                    .await;
                    if let Ok(mut map) = cancels.lock() {
                        map.remove(&request_id);
                    }
                    let _ = tx.send(BackendEvent::WalkthroughLoaded {
                        workspace,
                        request_id,
                        result,
                    });
                    wake();
                });
                Some(Control::Continue)
            }
            Action::WalkthroughCancel { request_id } => {
                if let Ok(map) = self.walkthrough_cancels.lock()
                    && let Some(flag) = map.get(request_id)
                {
                    flag.store(true, Ordering::SeqCst);
                }
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // Scheduled tasks and goals
    // -----------------------------------------------------------------------

    fn emit_scheduler_state(&self) {
        self.emit(BackendEvent::ScheduledTasks {
            tasks: self.tasks.tasks.clone(),
            runs: self.tasks.runs.clone(),
            loops: self.tasks.loops.clone(),
            leader: self.scheduler_leader,
        });
    }

    fn emit_goals(&self) {
        self.emit(BackendEvent::Goals(self.goals.goals.clone()));
    }

    /// Moves the next scheduler tick earlier when a store change asks for it.
    fn reschedule_scheduler(&mut self) {
        let now_ms = crate::now_ms() as i64;
        let delay = scheduler::wake_delay(&self.tasks, now_ms);
        let due = Instant::now() + delay;
        self.next_scheduler_tick = Some(match self.next_scheduler_tick {
            Some(current) => current.min(due),
            None => due,
        });
    }

    async fn scheduler_tick(&mut self) {
        self.next_scheduler_tick = None;
        let now_ms = crate::now_ms() as i64;
        let was_leader = self.scheduler_leader;
        self.scheduler_leader = match self.scheduler_lease_dir.clone() {
            Some(dir) => matches!(
                scheduler::acquire_lease(
                    &dir,
                    &self.scheduler_holder,
                    now_ms,
                    scheduler::LEASE_TTL_MS
                ),
                scheduler::LeaseState::Held { .. }
            ),
            None => false,
        };
        let mut changed = self.scheduler_leader != was_leader;
        if self.scheduler_leader {
            let before = self.tasks.runs.len();
            let due = self.tasks.take_due(now_ms, scheduled::DEFAULT_GRACE_MS);
            let new_records: Vec<ScheduledRun> =
                self.tasks.runs.iter().skip(before).cloned().collect();
            if !new_records.is_empty() || !due.is_empty() {
                changed = true;
                self.tasks.save();
            }
            for record in &new_records {
                if record.status == TaskRunStatus::Skipped {
                    let task = self.tasks.task(&record.task_id).cloned();
                    self.audit_run_record(record, task.as_ref(), "skipped");
                }
            }
            for run in due {
                self.dispatch_run(run);
            }
            let delay = scheduler::wake_delay(&self.tasks, now_ms);
            self.next_scheduler_tick = Some(Instant::now() + delay);
        } else {
            // Another instance leads: check again shortly.
            self.next_scheduler_tick = Some(Instant::now() + Duration::from_secs(5));
        }
        if changed {
            self.emit_scheduler_state();
        }
    }

    fn dispatch_run(&mut self, run: DueRun) {
        let context = scheduler::RunContext {
            workspace: self.config.workspace.clone().unwrap_or_default(),
            worktree_root: self.worktree_root.clone(),
        };
        let tx = self.scheduler_tx.clone();
        match self.client.clone() {
            Some(client) => {
                tokio::spawn(async move {
                    let outcome = scheduler::execute_run(&client, &run, &context).await;
                    let _ = tx.send(outcome);
                });
            }
            None => {
                let outcome = RunOutcome {
                    run_id: run.run_id.clone(),
                    task_id: run.task.id.clone(),
                    finished_at: crate::now_ms() as i64,
                    status: TaskRunStatus::Error,
                    session_id: None,
                    inbox_id: None,
                    message: Some("Not connected to a server; the task was not run.".into()),
                    output_hash: None,
                    worktree: None,
                };
                tokio::spawn(async move {
                    let _ = tx.send(outcome);
                });
            }
        }
    }

    fn audit_run_record(&self, run: &ScheduledRun, task: Option<&ScheduledTask>, outcome: &str) {
        let trigger = match run.trigger {
            RunTrigger::Scheduled => "scheduled",
            RunTrigger::Manual => "manual",
        };
        let verb = match outcome {
            "success" => "completed",
            "queued" => "was queued",
            "skipped" => "was skipped",
            "error" => "failed",
            "cancelled" => "was cancelled",
            other => other,
        };
        self.audit(
            "scheduler",
            "scheduled-task-run",
            format!("Scheduled task \"{}\" {verb}", run.task_name),
            outcome,
            json!({
                "task": run.task_id,
                "task_name": run.task_name,
                "run": run.id,
                "trigger": trigger,
                "status": outcome,
                "slot_ms": run.slot_ms,
                "started_at": run.started_at,
                "finished_at": run.finished_at,
                "session": run.session_id,
                "message": run.message,
                "check_command": task
                    .and_then(|task| task.check_command_trimmed())
                    .map(crate::worktree::redact_command),
                "prompt": task.map(|task| scheduled::audit_prompt(&task.prompt)),
                "worktree": task.is_some_and(|task| task.worktree),
                "run_as_goal": task.is_some_and(|task| task.run_as_goal),
            }),
        );
    }

    async fn handle_run_outcome(&mut self, outcome: RunOutcome) {
        let run_record = self
            .tasks
            .runs
            .iter()
            .find(|run| run.id == outcome.run_id)
            .cloned();
        let task_snapshot = self.tasks.task(&outcome.task_id).cloned();
        let status = outcome.status;
        let session_id = outcome.session_id.clone();
        self.tasks.finish_run(outcome);
        self.tasks.save();
        if let Some(record) = &run_record {
            let status_label = match status {
                TaskRunStatus::Success => "success",
                TaskRunStatus::Queued => "queued",
                TaskRunStatus::Skipped => "skipped",
                TaskRunStatus::Error => "error",
                TaskRunStatus::Cancelled => "cancelled",
                TaskRunStatus::Running => "running",
                TaskRunStatus::Idle => "idle",
            };
            self.audit_run_record(record, task_snapshot.as_ref(), status_label);
        }
        self.emit_scheduler_state();
        self.reschedule_scheduler();
        if let Some(client) = self.client.clone() {
            self.refresh_sessions(&client).await;
        }
        // "Run as goal": arm the goal after the task's prompt was sent.
        if let Some(task) = task_snapshot
            && matches!(status, TaskRunStatus::Success | TaskRunStatus::Queued)
            && let Some(session_id) = session_id
            && let Some(goal) = goals::goal_from_task(&task, status, crate::now_ms() as i64)
        {
            self.goals.set(&session_id, goal);
            self.goals.save();
            self.emit_goals();
            if let Some(client) = self.client.clone()
                && let Ok(session) = client.get_session(&session_id).await
                && !session.is_busy()
            {
                // The sent prompt's turn already ended before the goal was
                // armed; start it and evaluate now.
                self.goal_prompt_sent(&session_id, false);
                self.apply_goal_event(&session_id, GoalEvent::TurnSucceeded)
                    .await;
            }
        }
    }

    fn start_manual_run(&mut self, id: &str) {
        let now_ms = crate::now_ms() as i64;
        let Some(task) = self.tasks.task(id).cloned() else {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Warning,
                message: "That scheduled task no longer exists.".into(),
            });
            return;
        };
        let errors = scheduled::validate_task(&task);
        if !errors.is_empty() {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Error,
                message: errors.join(" "),
            });
            return;
        }
        match self.tasks.begin_manual_run(id, now_ms) {
            Some(run) => {
                self.tasks.save();
                self.emit_scheduler_state();
                self.dispatch_run(run);
                self.reschedule_scheduler();
            }
            None => {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Info,
                    message: "That task is already running.".into(),
                });
            }
        }
    }

    /// Task operations that do not need a server connection.
    async fn handle_scheduled_admin(&mut self, action: &Action) -> Option<Control> {
        match action {
            Action::SaveScheduledTask { task } => {
                let mut task = task.as_ref().clone();
                let now_ms = crate::now_ms() as i64;
                let errors = scheduled::validate_task(&task);
                if !errors.is_empty() {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: errors.join(" "),
                    });
                    return Some(Control::Continue);
                }
                if let Some(source) = task.source.clone() {
                    let current = scheduled::loop_sha256(&source);
                    let approved = task.loop_sha256.clone();
                    let ok = match (current.as_deref(), approved.as_deref()) {
                        (Some(sha), Some(approved))
                            if sha == approved && self.tasks.loop_approved(&source, sha) =>
                        {
                            true
                        }
                        (None, _) => {
                            self.emit(BackendEvent::Toast {
                                kind: ToastKind::Error,
                                message: "The loop file could not be read.".into(),
                            });
                            return Some(Control::Continue);
                        }
                        _ => false,
                    };
                    if !ok {
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Warning,
                            message:
                                "The loop file changed. Approve the current file before saving the task."
                                    .into(),
                        });
                        self.emit_scheduler_state();
                        return Some(Control::Continue);
                    }
                }
                if let Some(existing) = self.tasks.task(&task.id).cloned() {
                    task.id = existing.id.clone();
                    task.created_at = existing.created_at;
                    if task.last_status.is_none() {
                        task.last_status = existing.last_status;
                    }
                    task.last_slot = existing.last_slot;
                    task.last_run_at = existing.last_run_at;
                    task.last_run_id = existing.last_run_id.clone();
                    task.last_session = existing.last_session.clone();
                    task.last_worktree = existing.last_worktree.clone();
                    task.last_output_hash = existing.last_output_hash.clone();
                    if existing.is_queued() {
                        task.queued_inbox_id = existing.queued_inbox_id.clone();
                        task.queued_session = existing.queued_session.clone();
                        task.last_status = existing.last_status;
                        task.last_message = existing.last_message.clone();
                    }
                }
                self.tasks.upsert(task, now_ms);
                self.tasks.save();
                self.emit_scheduler_state();
                self.reschedule_scheduler();
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Success,
                    message: "Scheduled task saved.".into(),
                });
                Some(Control::Continue)
            }
            Action::SetScheduledTaskEnabled { id, enabled } => {
                if self.tasks.set_enabled(id, *enabled) {
                    self.tasks.save();
                    self.emit_scheduler_state();
                    self.reschedule_scheduler();
                }
                Some(Control::Continue)
            }
            Action::DeleteScheduledTask { id } => {
                let queued = self
                    .tasks
                    .task(id)
                    .filter(|task| task.is_queued())
                    .map(|task| {
                        (
                            task.queued_session.clone().unwrap_or_default(),
                            task.queued_inbox_id.clone().unwrap_or_default(),
                        )
                    });
                if let Some((session, inbox)) = queued
                    && !session.is_empty()
                    && !inbox.is_empty()
                    && let Some(client) = self.client.clone()
                {
                    let _ = client.cancel_inbox(&session, &inbox).await;
                }
                if self.tasks.remove(id) {
                    self.clear_task_goal_arm(id);
                    self.tasks.save();
                    self.emit_scheduler_state();
                    self.reschedule_scheduler();
                }
                Some(Control::Continue)
            }
            Action::CancelScheduledTaskQueued { id } => {
                let Some(task) = self.tasks.task(id).cloned() else {
                    return Some(Control::Continue);
                };
                let Some(session) = task.queued_session.clone() else {
                    return Some(Control::Continue);
                };
                let Some(inbox) = task.queued_inbox_id.clone() else {
                    return Some(Control::Continue);
                };
                let Some(client) = self.client.clone() else {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: "Not connected to a server, so the queued run cannot be removed."
                            .into(),
                    });
                    return Some(Control::Continue);
                };
                match client.cancel_inbox(&session, &inbox).await {
                    Ok(()) => {
                        self.tasks.cancel_queued(id, crate::now_ms() as i64);
                        self.clear_task_goal_arm(id);
                        self.tasks.save();
                        self.emit_scheduler_state();
                        self.refresh_inbox(&client, &session).await;
                    }
                    Err(err) => {
                        self.error("Could not remove the queued run", err);
                        self.refresh_inbox(&client, &session).await;
                    }
                }
                Some(Control::Continue)
            }
            Action::ApproveLoop { path, sha256 } => {
                let current = scheduled::loop_sha256(path);
                if current.as_deref() != Some(sha256.as_str()) {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message:
                            "The loop file changed. Review the current file before approving it."
                                .into(),
                    });
                } else {
                    self.tasks
                        .approve_loop(path, sha256, crate::now_ms() as i64);
                    // Approved loop content replaces the read-only fields of
                    // existing loop-backed tasks so they can run again.
                    if let Some(file) = scheduled::read_loop_file(path)
                        && file.sha256 == *sha256
                    {
                        for task in &mut self.tasks.tasks {
                            if task.source.as_deref() == Some(path.as_str()) {
                                scheduled::sync_task_from_loop(task, &file);
                            }
                        }
                    }
                    self.tasks.save();
                    self.reschedule_scheduler();
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Success,
                        message: "Loop file approved.".into(),
                    });
                }
                self.emit_scheduler_state();
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    /// True only while the managed local server is the active target.
    fn is_managed_local(&self) -> bool {
        matches!(self.boot_identity().0, BootTarget::Local)
    }

    /// Canonical key for a project trust decision (the project folder path).
    fn canonical_trust_key(directory: &str) -> String {
        let trimmed = directory.trim();
        std::fs::canonicalize(trimmed)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| trimmed.to_string())
    }

    fn active_local_project(&self) -> Option<String> {
        self.active_project_path
            .clone()
            .filter(|dir| !dir.trim().is_empty())
    }

    fn trust_entries(&self) -> Vec<crate::state::ProjectTrustEntry> {
        self.project_trust
            .projects
            .iter()
            .map(|(directory, decision)| crate::state::ProjectTrustEntry {
                directory: directory.clone(),
                decision: decision.clone(),
            })
            .collect()
    }

    /// Evaluate the active local project's OpenCode config. Remote/SSH targets
    /// return `None` without reading any file.
    fn active_project_trust(&self) -> Option<crate::state::ActiveProjectConfigTrust> {
        if !self.is_managed_local() {
            return None;
        }
        let directory = self.active_local_project()?;
        let key = Self::canonical_trust_key(&directory);
        let (scan, status) =
            opencode_config::evaluate_project(Path::new(&key), &key, &self.project_trust);
        Some(crate::state::ActiveProjectConfigTrust {
            directory: key,
            path: scan.path.to_string_lossy().into_owned(),
            status,
            parse_error: scan.error,
        })
    }

    fn emit_project_trust(&self) {
        self.emit(BackendEvent::ProjectTrust {
            active: self.active_project_trust(),
            entries: self.trust_entries(),
        });
    }

    fn save_project_trust(&mut self) -> bool {
        let Some(path) = self.project_trust_path.clone() else {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Error,
                message:
                    "No per-user config folder was found; project trust decisions cannot be saved."
                        .into(),
            });
            return false;
        };
        match self.project_trust.save(&path) {
            Ok(()) => true,
            Err(error) => {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Error,
                    message: format!("Could not save project trust decisions: {error}"),
                });
                false
            }
        }
    }

    /// Local project folder for project-scope config writes, refusing paths
    /// that do not exist on this machine.
    fn project_write_dir(&self) -> Result<PathBuf, String> {
        let directory = self.active_local_project().ok_or_else(|| {
            "No local project is open, so the project OpenCode config is unavailable.".to_string()
        })?;
        let key = Self::canonical_trust_key(&directory);
        let path = PathBuf::from(&key);
        if !path.is_dir() {
            return Err("The active project folder is not available on this machine.".into());
        }
        Ok(path)
    }

    fn emit_mcp_result(
        &self,
        request_id: u64,
        operation: &str,
        entry_id: &str,
        label: &str,
        scope: ConfigScope,
        result: Result<McpConfigOutcomeView, String>,
    ) {
        self.emit(BackendEvent::McpConfigResult {
            request_id,
            operation: operation.to_string(),
            entry_id: entry_id.to_string(),
            label: label.to_string(),
            scope,
            result,
        });
    }

    /// Refuse an MCP config write with a visible reason and an audit record.
    fn refuse_mcp_write(
        &mut self,
        request_id: u64,
        operation: &str,
        entry_id: &str,
        label: &str,
        scope: ConfigScope,
        message: String,
    ) {
        let audit_kind = if operation == "uninstall" {
            "mcp-config-uninstall"
        } else {
            "mcp-config-write"
        };
        self.audit(
            "user",
            audit_kind,
            message.clone(),
            "blocked",
            json!({
                "operation": operation,
                "entry": entry_id,
                "name": label,
                "scope": scope.key(),
                "request_id": request_id,
                "outcome": "refused",
            }),
        );
        self.emit_mcp_result(request_id, operation, entry_id, label, scope, Err(message));
    }

    /// Integrations: curated remote MCP install/uninstall/restore and the
    /// per-project OpenCode config trust gate. All of these work without a
    /// server connection, but writes are refused while a remote/SSH target is
    /// active and project-config writes require a current trusted snapshot.
    fn handle_integrations_action(&mut self, action: &Action) -> Option<Control> {
        match action {
            Action::InstallMcpServer {
                request_id,
                scope,
                entry_id,
            } => {
                let (request_id, scope) = (*request_id, *scope);
                let Some(entry) = integrations::find(entry_id) else {
                    self.emit_mcp_result(
                        request_id,
                        "install",
                        entry_id,
                        entry_id,
                        scope,
                        Err(format!("Unknown integration \"{entry_id}\".")),
                    );
                    return Some(Control::Continue);
                };
                let label = entry.name.clone();
                if !self.is_managed_local() {
                    self.refuse_mcp_write(
                        request_id,
                        "install",
                        &entry.id,
                        &label,
                        scope,
                        "Integrations are read-only while connected to a remote or SSH server. RustChamber only writes the local OpenCode config."
                            .into(),
                    );
                    return Some(Control::Continue);
                }
                let project_dir = match scope {
                    ConfigScope::Global => None,
                    ConfigScope::Project => match self.project_write_dir() {
                        Ok(dir) => Some(dir),
                        Err(message) => {
                            self.refuse_mcp_write(
                                request_id, "install", &entry.id, &label, scope, message,
                            );
                            return Some(Control::Continue);
                        }
                    },
                };
                if let Some(dir) = project_dir.as_deref() {
                    let key = Self::canonical_trust_key(&dir.to_string_lossy());
                    if let Err(reason) =
                        opencode_config::check_project_write(dir, &key, &self.project_trust)
                    {
                        self.refuse_mcp_write(
                            request_id, "install", &entry.id, &label, scope, reason,
                        );
                        return Some(Control::Continue);
                    }
                }
                let now = crate::state::now_ms() as i64;
                match opencode_config::apply_install(scope, project_dir.as_deref(), entry, now) {
                    Ok(outcome) => {
                        let view = McpConfigOutcomeView::from(&outcome);
                        self.audit(
                            "user",
                            "mcp-config-write",
                            format!(
                                "Installed MCP server \"{}\" in {}",
                                entry.name,
                                scope.label().to_lowercase()
                            ),
                            "allowed",
                            json!({
                                "operation": outcome.operation.audit_verb(),
                                "entry": entry.id,
                                "name": entry.name,
                                "scope": scope.key(),
                                "file": view.path,
                                "key": view.key,
                                "keys": view.keys,
                                "url": entry.url,
                                "auth": entry.auth.key(),
                                "backup": view.backup,
                                "request_id": request_id,
                            }),
                        );
                        self.emit_mcp_result(
                            request_id,
                            "install",
                            &entry.id,
                            &label,
                            scope,
                            Ok(view),
                        );
                    }
                    Err(error) => {
                        let message = error.to_string();
                        self.audit(
                            "user",
                            "mcp-config-write",
                            format!("Could not install MCP server \"{}\"", entry.name),
                            "failed",
                            json!({
                                "operation": "install",
                                "entry": entry.id,
                                "scope": scope.key(),
                                "request_id": request_id,
                                "error": message,
                            }),
                        );
                        self.emit_mcp_result(
                            request_id,
                            "install",
                            &entry.id,
                            &label,
                            scope,
                            Err(message),
                        );
                    }
                }
                self.emit_project_trust();
                Some(Control::Continue)
            }
            Action::UninstallMcpServer {
                request_id,
                scope,
                id,
            } => {
                let (request_id, scope) = (*request_id, *scope);
                let label = integrations::find(id)
                    .map(|entry| entry.name.clone())
                    .unwrap_or_else(|| id.clone());
                if !self.is_managed_local() {
                    self.refuse_mcp_write(
                        request_id,
                        "uninstall",
                        id,
                        &label,
                        scope,
                        "Integrations are read-only while connected to a remote or SSH server. RustChamber only writes the local OpenCode config."
                            .into(),
                    );
                    return Some(Control::Continue);
                }
                let project_dir = match scope {
                    ConfigScope::Global => None,
                    ConfigScope::Project => match self.project_write_dir() {
                        Ok(dir) => Some(dir),
                        Err(message) => {
                            self.refuse_mcp_write(
                                request_id,
                                "uninstall",
                                id,
                                &label,
                                scope,
                                message,
                            );
                            return Some(Control::Continue);
                        }
                    },
                };
                if let Some(dir) = project_dir.as_deref() {
                    let key = Self::canonical_trust_key(&dir.to_string_lossy());
                    if let Err(reason) =
                        opencode_config::check_project_write(dir, &key, &self.project_trust)
                    {
                        self.refuse_mcp_write(request_id, "uninstall", id, &label, scope, reason);
                        return Some(Control::Continue);
                    }
                }
                let now = crate::state::now_ms() as i64;
                match opencode_config::apply_uninstall(scope, project_dir.as_deref(), id, now) {
                    Ok(outcome) => {
                        let view = McpConfigOutcomeView::from(&outcome);
                        self.audit(
                            "user",
                            "mcp-config-uninstall",
                            format!(
                                "Removed MCP server \"{label}\" from {}",
                                scope.label().to_lowercase()
                            ),
                            "allowed",
                            json!({
                                "operation": outcome.operation.audit_verb(),
                                "entry": id,
                                "name": label,
                                "scope": scope.key(),
                                "file": view.path,
                                "key": view.key,
                                "keys": view.keys,
                                "backup": view.backup,
                                "request_id": request_id,
                            }),
                        );
                        self.emit_mcp_result(request_id, "uninstall", id, &label, scope, Ok(view));
                    }
                    Err(error) => {
                        let message = error.to_string();
                        self.audit(
                            "user",
                            "mcp-config-uninstall",
                            format!("Could not remove MCP server \"{label}\""),
                            "failed",
                            json!({
                                "operation": "uninstall",
                                "entry": id,
                                "scope": scope.key(),
                                "request_id": request_id,
                                "error": message,
                            }),
                        );
                        self.emit_mcp_result(
                            request_id,
                            "uninstall",
                            id,
                            &label,
                            scope,
                            Err(message),
                        );
                    }
                }
                self.emit_project_trust();
                Some(Control::Continue)
            }
            Action::RestoreMcpConfigBackup {
                request_id,
                scope,
                backup,
            } => {
                let (request_id, scope) = (*request_id, *scope);
                let label = backup.clone();
                if !self.is_managed_local() {
                    self.refuse_mcp_write(
                        request_id,
                        "restore",
                        backup,
                        &label,
                        scope,
                        "Integrations are read-only while connected to a remote or SSH server. RustChamber only writes the local OpenCode config."
                            .into(),
                    );
                    return Some(Control::Continue);
                }
                let project_dir = match scope {
                    ConfigScope::Global => None,
                    ConfigScope::Project => match self.project_write_dir() {
                        Ok(dir) => Some(dir),
                        Err(message) => {
                            self.refuse_mcp_write(
                                request_id, "restore", backup, &label, scope, message,
                            );
                            return Some(Control::Continue);
                        }
                    },
                };
                if let Some(dir) = project_dir.as_deref() {
                    let key = Self::canonical_trust_key(&dir.to_string_lossy());
                    if let Err(reason) =
                        opencode_config::check_project_write(dir, &key, &self.project_trust)
                    {
                        self.refuse_mcp_write(request_id, "restore", backup, &label, scope, reason);
                        return Some(Control::Continue);
                    }
                }
                let now = crate::state::now_ms() as i64;
                match opencode_config::apply_restore(scope, project_dir.as_deref(), backup, now) {
                    Ok(outcome) => {
                        let view = McpConfigOutcomeView::from(&outcome);
                        self.audit(
                            "user",
                            "mcp-config-write",
                            format!(
                                "Restored OpenCode config backup in {}",
                                scope.label().to_lowercase()
                            ),
                            "allowed",
                            json!({
                                "operation": "restored",
                                "entry": backup,
                                "scope": scope.key(),
                                "file": view.path,
                                "backup": view.backup,
                                "request_id": request_id,
                            }),
                        );
                        self.emit_mcp_result(
                            request_id,
                            "restore",
                            backup,
                            &label,
                            scope,
                            Ok(view),
                        );
                    }
                    Err(error) => {
                        let message = error.to_string();
                        self.audit(
                            "user",
                            "mcp-config-write",
                            "Could not restore OpenCode config backup",
                            "failed",
                            json!({
                                "operation": "restore",
                                "entry": backup,
                                "scope": scope.key(),
                                "request_id": request_id,
                                "error": message,
                            }),
                        );
                        self.emit_mcp_result(
                            request_id,
                            "restore",
                            backup,
                            &label,
                            scope,
                            Err(message),
                        );
                    }
                }
                self.emit_project_trust();
                Some(Control::Continue)
            }
            Action::SetProjectConfigTrust {
                directory,
                trusted,
                request_id,
            } => {
                let _ = request_id;
                if !self.is_managed_local() {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message: "Project config trust applies to local projects only; remote and SSH files are never read."
                            .into(),
                    });
                    self.emit_project_trust();
                    return Some(Control::Continue);
                }
                let key = Self::canonical_trust_key(directory);
                let path = Path::new(&key);
                if !path.is_dir() {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: "That project folder is not available on this machine.".into(),
                    });
                    return Some(Control::Continue);
                }
                let (scan, status) =
                    opencode_config::evaluate_project(path, &key, &self.project_trust);
                if let Some(error) = &scan.error {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: format!(
                            "The project's OpenCode config cannot be parsed ({error}). Fix it before trusting it."
                        ),
                    });
                    return Some(Control::Continue);
                }
                let fingerprint = opencode_config::fingerprint_from_scan(&scan);
                let decision = if *trusted {
                    rchamber_trust::TrustDecision::Trusted
                } else {
                    rchamber_trust::TrustDecision::Blocked
                };
                let previous = self.project_trust.clone();
                self.project_trust.record(
                    &key,
                    &fingerprint,
                    decision,
                    crate::state::now_ms() as i64,
                );
                if !self.save_project_trust() {
                    self.project_trust = previous;
                    return Some(Control::Continue);
                }
                let decision_label = decision.label().to_lowercase();
                self.audit(
                    "user",
                    "project-trust",
                    format!("Project OpenCode config {decision_label} for {key}"),
                    &decision_label,
                    json!({
                        "project": key,
                        "config_path": fingerprint.path,
                        "config_hash": fingerprint.hash,
                        "previous_status": status.label(),
                        "decision": decision_label,
                        "mcp_servers": fingerprint.mcp_servers,
                        "plugins": fingerprint.plugins,
                    }),
                );
                self.emit_project_trust();
                Some(Control::Continue)
            }
            Action::RefreshProjectTrust => {
                self.emit_project_trust();
                Some(Control::Continue)
            }
            Action::RevokeProjectConfigTrust { directory, .. } => {
                if !self.is_managed_local() {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message: "Project config trust applies to local projects only; remote and SSH files are never read."
                            .into(),
                    });
                    self.emit_project_trust();
                    return Some(Control::Continue);
                }
                let key = Self::canonical_trust_key(directory);
                let previous = self.project_trust.clone();
                let removed = self.project_trust.decision_for(&key).cloned();
                if !self.project_trust.revoke(&key) {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Info,
                        message: "No stored trust decision matched that project.".into(),
                    });
                    return Some(Control::Continue);
                }
                if !self.save_project_trust() {
                    self.project_trust = previous;
                    return Some(Control::Continue);
                }
                let config_hash = removed
                    .as_ref()
                    .map(|decision| decision.config_hash.clone())
                    .unwrap_or_default();
                self.audit(
                    "user",
                    "project-trust",
                    format!("Revoked project OpenCode config trust for {key}"),
                    "revoked",
                    json!({
                        "project": key,
                        "config_hash": config_hash,
                    }),
                );
                self.emit_project_trust();
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    /// Goal operations that do not need a server connection.
    async fn handle_goal_action(&mut self, action: &Action) -> Option<Control> {
        match action {
            Action::SetGoal {
                session_id,
                objective,
                token_budget,
                eval_model,
                arm_with_next_message,
            } => {
                let objective = objective.trim();
                if objective.is_empty() {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message: "Write what the goal should achieve.".into(),
                    });
                    return Some(Control::Continue);
                }
                let now = crate::now_ms() as i64;
                self.abort_goal_eval(session_id);
                let mut goal = Goal::armed(objective, *token_budget, eval_model.clone(), now);
                goal.arm_with_next_message = *arm_with_next_message;
                goal.epoch = 1;
                let queued = *arm_with_next_message;
                self.goals.set(session_id, goal);
                self.goals.save();
                self.emit_goals();
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Success,
                    message: if queued {
                        "Goal armed. It starts when the next queued message is sent.".into()
                    } else {
                        "Goal armed. It starts with the next message.".into()
                    },
                });
                Some(Control::Continue)
            }
            Action::GoalCommand {
                session_id,
                command,
            } => {
                match command {
                    GoalCommand::Remove => {
                        self.abort_goal_eval(session_id);
                        if self.goals.remove(session_id) {
                            self.goals.save();
                            self.emit_goals();
                            self.emit(BackendEvent::Toast {
                                kind: ToastKind::Info,
                                message: "Goal removed.".into(),
                            });
                        }
                    }
                    GoalCommand::Pause | GoalCommand::Resume | GoalCommand::MarkComplete => {
                        let event = match command {
                            GoalCommand::Pause => GoalEvent::Pause,
                            GoalCommand::Resume => GoalEvent::Resume,
                            GoalCommand::MarkComplete => GoalEvent::MarkComplete,
                            GoalCommand::Remove => unreachable!(),
                        };
                        if self.goals.get(session_id).is_some() {
                            self.apply_goal_event(session_id, event).await;
                        } else {
                            self.emit(BackendEvent::Toast {
                                kind: ToastKind::Info,
                                message: "This session has no goal.".into(),
                            });
                        }
                    }
                }
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    fn abort_goal_eval(&mut self, session_id: &str) {
        if let Some((_, handle)) = self.goal_evals.remove(session_id) {
            handle.abort();
        }
    }

    fn drop_goal(&mut self, session_id: &str) {
        self.abort_goal_eval(session_id);
        if self.goals.remove(session_id) {
            self.goals.save();
            self.emit_goals();
        }
    }

    /// Clears an armed (not yet started) goal that a scheduled task set, so
    /// deleting or un-queueing the task never leaves a stale arm behind.
    fn clear_task_goal_arm(&mut self, task_id: &str) {
        let armed: Vec<String> = self
            .goals
            .goals
            .iter()
            .filter(|(_, goal)| {
                goal.source_task.as_deref() == Some(task_id) && goal.status == GoalStatus::Armed
            })
            .map(|(session_id, _)| session_id.clone())
            .collect();
        if armed.is_empty() {
            return;
        }
        for session_id in armed {
            self.abort_goal_eval(&session_id);
            self.goals.remove(&session_id);
        }
        self.goals.save();
        self.emit_goals();
    }

    fn goal_prompt_sent(&mut self, session_id: &str, continuation: bool) {
        if self.goals.get(session_id).is_none() {
            return;
        }
        let now = crate::now_ms() as i64;
        let Some(goal) = self.goals.get_mut(session_id) else {
            return;
        };
        let before_epoch = goal.epoch;
        let _ = goals::reduce(goal, GoalEvent::PromptSent { continuation }, now);
        let epoch = goal.epoch;
        let status = goal.status;
        self.goals.save();
        self.emit_goals();
        if epoch != before_epoch || status != GoalStatus::Evaluating {
            self.abort_goal_eval(session_id);
        }
    }

    async fn apply_goal_event(&mut self, session_id: &str, event: GoalEvent) {
        let now = crate::now_ms() as i64;
        let Some(goal) = self.goals.get_mut(session_id) else {
            return;
        };
        let before_epoch = goal.epoch;
        let effect = goals::reduce(goal, event, now);
        let epoch = goal.epoch;
        let status = goal.status;
        self.goals.save();
        self.emit_goals();
        if status != GoalStatus::Evaluating || epoch != before_epoch {
            self.abort_goal_eval(session_id);
        }
        match effect {
            GoalEffect::None => {}
            GoalEffect::Evaluate { epoch } => {
                self.spawn_goal_eval(session_id, epoch);
            }
            GoalEffect::SendContinuation { prompt, .. } => {
                if status == GoalStatus::Active
                    && let Some(client) = self.client.clone()
                {
                    self.send_goal_continuation(&client, session_id, &prompt)
                        .await;
                }
            }
        }
    }

    fn spawn_goal_eval(&mut self, session_id: &str, epoch: u64) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(goal) = self.goals.get(session_id).cloned() else {
            return;
        };
        let models = self.models.clone();
        let housekeeping = self.housekeeping_model.clone();
        let tx = self.goal_tx.clone();
        let sid = session_id.to_string();
        let handle = tokio::spawn(async move {
            let result =
                run_goal_evaluation(&client, &sid, &goal, epoch, &models, housekeeping.as_ref())
                    .await;
            let _ = tx.send(result);
        });
        self.goal_evals
            .insert(session_id.to_string(), (epoch, handle));
    }

    async fn send_goal_continuation(&mut self, client: &Client, session_id: &str, prompt: &str) {
        match client
            .prompt_full(session_id, prompt, &[], Some("steer"))
            .await
        {
            Ok(_) => {
                self.emit(BackendEvent::PromptQueued {
                    session_id: session_id.to_string(),
                });
                let now = crate::now_ms() as i64;
                if let Some(goal) = self.goals.get_mut(session_id) {
                    let _ = goals::reduce(goal, GoalEvent::PromptSent { continuation: true }, now);
                    self.goals.save();
                }
                self.emit_goals();
                tokio::time::sleep(Duration::from_millis(140)).await;
                self.refresh_messages(client, session_id).await;
            }
            Err(err) => {
                self.error("Could not send the goal continuation", err);
                let now = crate::now_ms() as i64;
                if let Some(goal) = self.goals.get_mut(session_id) {
                    let _ = goals::reduce(
                        goal,
                        GoalEvent::TurnFailed(
                            "The continuation prompt could not be sent; the goal is paused.".into(),
                        ),
                        now,
                    );
                    self.goals.save();
                }
                self.abort_goal_eval(session_id);
                self.emit_goals();
            }
        }
    }

    async fn handle_goal_result(&mut self, result: GoalEvalResult) {
        let current = self
            .goals
            .get(&result.session_id)
            .is_some_and(|goal| goal.evaluation_current(result.epoch));
        if !current {
            self.goal_evals.remove(&result.session_id);
            return;
        }
        self.goal_evals.remove(&result.session_id);
        let verdict_label = match &result.verdict {
            goals::EvalVerdict::Done { .. } => "done",
            goals::EvalVerdict::Continue { .. } => "continue",
            goals::EvalVerdict::NeedsUser { .. } => "needs_user",
            goals::EvalVerdict::Error(_) => "error",
        };
        let session_for_audit = result.session_id.clone();
        self.audit(
            "agent",
            "goal-evaluation",
            format!("Goal evaluator returned {verdict_label}"),
            verdict_label,
            json!({
                "session": session_for_audit,
                "model": result.model_label,
                "used_tokens": result.used_tokens,
            }),
        );
        self.apply_goal_event(
            &result.session_id,
            GoalEvent::Evaluation {
                verdict: result.verdict,
                used_tokens: result.used_tokens,
            },
        )
        .await;
    }

    async fn on_execution_event(
        &mut self,
        session_id: &str,
        state: &ExecutionState,
        error: Option<&str>,
    ) {
        let Some(status) = self.goals.get(session_id).map(|goal| goal.status) else {
            return;
        };
        match state {
            ExecutionState::Started => {
                if status == GoalStatus::Armed {
                    self.apply_goal_event(
                        session_id,
                        GoalEvent::PromptSent {
                            continuation: false,
                        },
                    )
                    .await;
                }
            }
            ExecutionState::Succeeded => {
                match status {
                    GoalStatus::Active => {
                        self.apply_goal_event(session_id, GoalEvent::TurnSucceeded)
                            .await;
                    }
                    GoalStatus::Armed => {
                        // The run's turn both started and finished between
                        // polls; activate and evaluate it now.
                        self.apply_goal_event(
                            session_id,
                            GoalEvent::PromptSent {
                                continuation: false,
                            },
                        )
                        .await;
                        self.apply_goal_event(session_id, GoalEvent::TurnSucceeded)
                            .await;
                    }
                    _ => {}
                }
            }
            ExecutionState::Failed => {
                if status.is_running() {
                    let reason = match error {
                        Some(message) if !message.trim().is_empty() => {
                            format!("The turn failed: {message}")
                        }
                        _ => "The turn failed.".to_string(),
                    };
                    self.apply_goal_event(session_id, GoalEvent::TurnFailed(reason))
                        .await;
                }
            }
            ExecutionState::Interrupted => {
                if status.is_running() {
                    self.apply_goal_event(
                        session_id,
                        GoalEvent::TurnFailed("The turn was interrupted.".into()),
                    )
                    .await;
                }
            }
        }
    }

    async fn on_inbox_delivered(&mut self, session_id: &str) {
        let now = crate::now_ms() as i64;
        if self.tasks.mark_delivered(session_id, now) {
            self.tasks.save();
            self.emit_scheduler_state();
        }
        if self
            .goals
            .get(session_id)
            .is_some_and(|goal| goal.status == GoalStatus::Armed)
        {
            self.apply_goal_event(
                session_id,
                GoalEvent::PromptSent {
                    continuation: false,
                },
            )
            .await;
        }
    }

    async fn on_permission_asked(&mut self, session_id: &str, action: &str) {
        if self
            .goals
            .get(session_id)
            .is_some_and(|goal| goal.status.is_running())
        {
            self.apply_goal_event(session_id, GoalEvent::PermissionAsked(action.to_string()))
                .await;
        }
    }

    fn handle_git_action(&mut self, action: &Action) -> Option<Control> {
        match action {
            Action::GitRefresh {
                workspace,
                request_id,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let fallback_workspace = workspace.clone();
                self.spawn_git(move || {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        git_load_events(&workspace, request_id)
                    }))
                    .unwrap_or_else(|_| {
                        vec![BackendEvent::GitLoaded {
                            workspace: fallback_workspace,
                            request_id,
                            root: None,
                            snapshot: Err("The changes list could not be loaded.".into()),
                        }]
                    })
                });
                Some(Control::Continue)
            }
            Action::GitApplyHunk {
                workspace,
                request_id,
                file,
                patch,
                reverse,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let file = file.clone();
                let patch = patch.clone();
                let reverse = *reverse;
                let fallback = (workspace.clone(), request_id, file.clone());
                self.spawn_git(move || {
                    let operation = GitAppliedOp::Hunk { reverse };
                    let fallback_operation = operation.clone();
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        git_apply_events(&workspace, request_id, &file, operation, |root| {
                            rchamber_git::apply_cached(root, &patch, reverse)
                        })
                    }))
                    .unwrap_or_else(|_| {
                        vec![BackendEvent::GitApplied {
                            workspace: fallback.0,
                            request_id: fallback.1,
                            file: fallback.2,
                            operation: fallback_operation,
                            error: Some("The hunk could not be applied.".into()),
                            snapshot: None,
                        }]
                    })
                });
                Some(Control::Continue)
            }
            Action::GitApplyLines {
                workspace,
                request_id,
                file,
                patch,
                reverse,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let file = file.clone();
                let patch = patch.clone();
                let reverse = *reverse;
                let fallback = (workspace.clone(), request_id, file.clone());
                self.spawn_git(move || {
                    let operation = GitAppliedOp::Lines { reverse };
                    let fallback_operation = operation.clone();
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        git_apply_events(&workspace, request_id, &file, operation, |root| {
                            rchamber_git::apply_cached(root, &patch, reverse)
                        })
                    }))
                    .unwrap_or_else(|_| {
                        vec![BackendEvent::GitApplied {
                            workspace: fallback.0,
                            request_id: fallback.1,
                            file: fallback.2,
                            operation: fallback_operation,
                            error: Some("The selected lines could not be applied.".into()),
                            snapshot: None,
                        }]
                    })
                });
                Some(Control::Continue)
            }
            Action::GitApplyPatch {
                workspace,
                request_id,
                file,
                patch,
                reverse,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let file = file.clone();
                let patch = patch.clone();
                let reverse = *reverse;
                let fallback = (workspace.clone(), request_id, file.clone());
                self.spawn_git(move || {
                    let operation = GitAppliedOp::Patch { reverse };
                    let fallback_operation = operation.clone();
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        git_apply_events(&workspace, request_id, &file, operation, |root| {
                            rchamber_git::apply_cached(root, &patch, reverse)
                        })
                    }))
                    .unwrap_or_else(|_| {
                        vec![BackendEvent::GitApplied {
                            workspace: fallback.0,
                            request_id: fallback.1,
                            file: fallback.2,
                            operation: fallback_operation,
                            error: Some("The change could not be applied.".into()),
                            snapshot: None,
                        }]
                    })
                });
                Some(Control::Continue)
            }
            Action::GitFileAction {
                workspace,
                request_id,
                paths,
                operation,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let paths = paths.clone();
                let operation = *operation;
                let fallback_workspace = workspace.clone();
                self.spawn_git(move || {
                    let fallback_label = if paths.len() == 1 {
                        paths[0].clone()
                    } else {
                        format!("{} files", paths.len())
                    };
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        git_file_events(&workspace, request_id, &paths, operation)
                    }))
                    .unwrap_or_else(|_| {
                        vec![BackendEvent::GitApplied {
                            workspace: fallback_workspace,
                            request_id,
                            file: fallback_label,
                            operation: GitAppliedOp::File(operation),
                            error: Some("The file operation could not be completed.".into()),
                            snapshot: None,
                        }]
                    })
                });
                Some(Control::Continue)
            }
            Action::GitBlob {
                workspace,
                request_id,
                spec,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let spec = spec.clone();
                let fallback = (workspace.clone(), spec.clone());
                self.spawn_git(move || {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        git_blob_events(&workspace, request_id, &spec)
                    }))
                    .unwrap_or_else(|_| {
                        vec![BackendEvent::GitBlobLoaded {
                            workspace: fallback.0,
                            request_id,
                            spec: fallback.1,
                            result: Err("The file could not be read.".into()),
                        }]
                    })
                });
                Some(Control::Continue)
            }
            Action::GitBranchDiff {
                workspace,
                request_id,
                base,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let base = base.clone();
                let fallback_workspace = workspace.clone();
                self.spawn_git(move || {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        git_branch_events(&workspace, request_id, base.as_deref())
                    }))
                    .unwrap_or_else(|_| {
                        vec![BackendEvent::GitBranchLoaded {
                            workspace: fallback_workspace,
                            request_id,
                            upstream: None,
                            merge_base: None,
                            branches: Vec::new(),
                            base: None,
                            label: None,
                            files: Vec::new(),
                            truncated: false,
                            error: Some("The branch comparison could not be loaded.".into()),
                        }]
                    })
                });
                Some(Control::Continue)
            }
            Action::WorktreeList { repo, request_id } => {
                let repo = repo.clone();
                let request_id = *request_id;
                self.spawn_git(move || vec![worktree_list_event(&repo, request_id)]);
                Some(Control::Continue)
            }
            Action::WorktreeCreate {
                repo,
                name,
                root,
                branch,
                existing_branch,
                base,
                move_from,
                request_id,
            } => {
                let repo = repo.clone();
                let name = name.clone();
                let root = root.clone();
                let branch = branch.clone();
                let existing_branch = *existing_branch;
                let base = base.clone();
                let move_from = move_from.clone();
                let request_id = *request_id;
                let event_repo = repo.clone();
                self.spawn_git(move || {
                    let result = worktree_create(
                        &repo,
                        &name,
                        root.as_deref(),
                        &branch,
                        existing_branch,
                        base.as_deref(),
                        move_from.as_deref(),
                    );
                    vec![BackendEvent::WorktreeCreated {
                        request_id,
                        repo: event_repo,
                        result,
                    }]
                });
                Some(Control::Continue)
            }
            Action::WorktreeArchive {
                repo,
                path,
                force,
                request_id,
            } => {
                let repo = repo.clone();
                let path = path.clone();
                let force = *force;
                let request_id = *request_id;
                let event_path = path.clone();
                let event_repo = repo.clone();
                self.spawn_git(move || {
                    let result = worktree_archive(&repo, &path, force);
                    vec![BackendEvent::WorktreeArchived {
                        request_id,
                        repo: event_repo,
                        path: event_path,
                        result,
                    }]
                });
                Some(Control::Continue)
            }
            Action::WorktreeRestore {
                repo,
                path,
                branch,
                head_sha,
                request_id,
            } => {
                let repo = repo.clone();
                let path = path.clone();
                let branch = branch.clone();
                let head_sha = head_sha.clone();
                let request_id = *request_id;
                let event_path = path.clone();
                let event_repo = repo.clone();
                self.spawn_git(move || {
                    let result = rchamber_git::restore(
                        Path::new(&repo),
                        Path::new(&path),
                        &branch,
                        head_sha.as_deref(),
                    )
                    .map(|checkout| crate::worktree::WorktreeCreatedInfo {
                        path: checkout.path,
                        branch: checkout.branch.unwrap_or(branch.clone()),
                        head: checkout.head,
                    });
                    vec![BackendEvent::WorktreeRestored {
                        request_id,
                        repo: event_repo,
                        path: event_path,
                        result,
                    }]
                });
                Some(Control::Continue)
            }
            Action::WorktreeCheck { path, request_id } => {
                let path = path.clone();
                let request_id = *request_id;
                let event_path = path.clone();
                self.spawn_git(move || {
                    let result = worktree_check(&path);
                    vec![BackendEvent::WorktreeChecked {
                        request_id,
                        path: event_path,
                        result,
                    }]
                });
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    fn spawn_draft_commit_message(
        &self,
        workspace: String,
        request_id: u64,
        model: Option<rchamber_api::models::ModelRef>,
    ) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        tokio::spawn(async move {
            let (result, used_model, truncated) = match (client, model) {
                (None, model) => (
                    Err(
                        "Not connected to a model server. The simple fallback message can still be used."
                            .to_string(),
                    ),
                    model,
                    false,
                ),
                (Some(_), None) => (
                    Err("No model is available for drafting a commit message.".to_string()),
                    None,
                    false,
                ),
                (Some(client), Some(model)) => {
                    let outcome =
                        draft_commit_message(&client, &workspace, model.clone()).await;
                    match outcome {
                        Ok((draft, truncated)) => (Ok(draft), Some(model), truncated),
                        Err(error) => (Err(error), Some(model), false),
                    }
                }
            };
            let _ = tx.send(BackendEvent::CommitMessageDrafted {
                workspace,
                request_id,
                result,
                model: used_model,
                truncated,
            });
            wake();
        });
    }

    fn handle_github_action(&self, action: &Action) -> Option<Control> {
        match action {
            Action::GitHubTestConnection { request_id } => {
                let request_id = *request_id;
                self.spawn_async(async move {
                    let result = github_with_token(|client| async move {
                        client
                            .test_connection()
                            .await
                            .map_err(|error| error.message)
                    })
                    .await;
                    vec![BackendEvent::GitHubConnectionTested { request_id, result }]
                });
                Some(Control::Continue)
            }
            Action::GitHubRefreshPr {
                workspace,
                request_id,
                branch,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let branch = branch.clone();
                self.spawn_async(async move {
                    let outcome = refresh_github_pr(&workspace, &branch).await;
                    let checked_at_ms = crate::github::now_ms();
                    vec![BackendEvent::GitHubPrLoaded {
                        workspace,
                        request_id,
                        branch,
                        result: outcome,
                        checked_at_ms,
                    }]
                });
                Some(Control::Continue)
            }
            Action::GitHubCreatePr {
                workspace,
                request_id,
                branch,
                title,
                body,
                base,
                draft,
                push_first,
            } => {
                let workspace = workspace.clone();
                let request_id = *request_id;
                let branch = branch.clone();
                let title = title.clone();
                let body = body.clone();
                let base = base.clone();
                let draft = *draft;
                let push_first = *push_first;
                self.spawn_async(async move {
                    let result =
                        create_github_pr(&workspace, &branch, title, body, base, draft, push_first)
                            .await;
                    vec![BackendEvent::GitHubPrCreated {
                        workspace,
                        request_id,
                        branch,
                        result,
                    }]
                });
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    fn spawn_async<F>(&self, task: F)
    where
        F: std::future::Future<Output = Vec<BackendEvent>> + Send + 'static,
    {
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        tokio::spawn(async move {
            for event in task.await {
                let _ = tx.send(event);
            }
            wake();
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_multi_run(
        &mut self,
        client: Client,
        group_id: String,
        group_title: String,
        shared_directory: String,
        worktree_mode: bool,
        repo: String,
        worktree_root: Option<String>,
        base: Option<String>,
        runs: Vec<crate::action::MultiRunTarget>,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.multi_cancels.insert(group_id.clone(), cancel.clone());
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        tokio::spawn(async move {
            let total = runs.len();
            let mut launched: Vec<String> = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            let mut stopped_early = false;
            let mut registered: Vec<String> = Vec::new();
            for (index, run) in runs.into_iter().enumerate() {
                if cancel.load(Ordering::SeqCst) {
                    stopped_early = true;
                    break;
                }
                let worktree_path = if worktree_mode {
                    let name = run
                        .worktree_name
                        .clone()
                        .unwrap_or_else(|| crate::multirun::worktree_slug(&group_id, index, total));
                    let branch = run.worktree_branch.clone().unwrap_or_else(|| name.clone());
                    let repo_clone = repo.clone();
                    let root_clone = worktree_root.clone();
                    let base_clone = base.clone();
                    let registered_clone = registered.clone();
                    let name_for_task = name.clone();
                    let created = tokio::task::spawn_blocking(move || -> Result<String, String> {
                        let root_path = root_clone.as_deref().map(PathBuf::from);
                        let plan = rchamber_git::plan_add(
                            Path::new(&repo_clone),
                            &name_for_task,
                            &branch,
                            false,
                            base_clone.as_deref(),
                            root_path.as_deref(),
                            &registered_clone,
                        )?;
                        let path = plan.path.to_string_lossy().to_string();
                        rchamber_git::add(Path::new(&repo_clone), &plan)
                            .map_err(|error| error.to_string())?;
                        Ok(path)
                    })
                    .await
                    .unwrap_or_else(|error| Err(format!("worktree task failed: {error}")));
                    match created {
                        Ok(path) => {
                            registered.push(name);
                            Some(path)
                        }
                        Err(error) => {
                            errors.push(format!("Run {}: {error}", index + 1));
                            continue;
                        }
                    }
                } else {
                    None
                };
                let directory = worktree_path
                    .clone()
                    .unwrap_or_else(|| shared_directory.clone());
                let title = format!("{} ┬╖ {}", group_title.trim(), run.model_key);
                let title = title.trim_start_matches(" ┬╖ ").to_string();
                let mut session = match client
                    .create_session(
                        &directory,
                        Some(&title),
                        run.agent.as_deref(),
                        Some(&run.model),
                        None,
                    )
                    .await
                {
                    Ok(session) => session,
                    Err(error) => {
                        errors.push(format!(
                            "Run {}: could not start the session: {error}",
                            index + 1
                        ));
                        continue;
                    }
                };
                let meta = crate::multirun::MultiRunMeta {
                    group: group_id.clone(),
                    role: "run".into(),
                    index,
                    total,
                    model: run.model_key.clone(),
                    variant: run.variant,
                    worktree: worktree_path.clone(),
                    base: if worktree_mode { base.clone() } else { None },
                    title: Some(group_title.clone()),
                    ..crate::multirun::MultiRunMeta::default()
                };
                let metadata = crate::multirun::with_meta(session.metadata.as_ref(), &meta);
                session.metadata = Some(metadata.clone());
                let session_id = session.id.clone();
                if let Err(error) = client.update_session_metadata(&session_id, metadata).await {
                    errors.push(format!(
                        "Run {}: started, but the run-group tag could not be saved: {error}",
                        index + 1
                    ));
                }
                let _ = tx.send(BackendEvent::SessionUpsert(Box::new(session)));
                wake();
                if let Err(error) = client
                    .prompt_full(&session_id, &run.prompt, &[], None)
                    .await
                {
                    errors.push(format!(
                        "Run {}: the prompt could not be sent: {error}",
                        index + 1
                    ));
                }
                launched.push(session_id);
                wake();
            }
            let _ = tx.send(BackendEvent::MultiRunLaunchDone {
                group_id,
                cancelled: stopped_early,
                launched: launched.len(),
                total,
                sessions: launched,
                errors,
            });
            wake();
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_fuse(
        &mut self,
        client: Client,
        request_id: u64,
        group_id: String,
        group_title: String,
        judge: rchamber_api::models::ModelRef,
        directory: String,
        answers: Vec<crate::multirun::FusedAnswer>,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.fuse_cancels.insert(request_id, cancel.clone());
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let judge_key = judge.key();
        let note = crate::multirun::cost_note(&judge_key);
        let _ = tx.send(BackendEvent::RunsFuseStarted {
            request_id,
            group_id: group_id.clone(),
            judge: judge_key.clone(),
        });
        wake();
        tokio::spawn(async move {
            let prompt = crate::multirun::fuse_prompt(&answers);
            let request = crate::oneshot::OneshotRequest::new(directory.clone(), prompt)
                .with_model(Some(judge.clone()));
            let result = crate::oneshot::complete_once(&client, &request).await;
            if cancel.load(Ordering::SeqCst) {
                let _ = tx.send(BackendEvent::RunsFused {
                    request_id,
                    group_id,
                    cancelled: true,
                    session: None,
                    error: None,
                    judge: judge_key,
                    cost_note: note,
                });
                wake();
                return;
            }
            let mut error: Option<String> = None;
            let mut session: Option<Box<Session>> = None;
            match result {
                Ok(merged) => {
                    let title = crate::multirun::fused_title(&group_title);
                    match client
                        .create_session(&directory, Some(&title), None, Some(&judge), None)
                        .await
                    {
                        Ok(mut created) => {
                            let meta = crate::multirun::MultiRunMeta {
                                group: group_id.clone(),
                                role: "fused".into(),
                                index: 0,
                                total: answers.len(),
                                model: judge_key.clone(),
                                title: Some(group_title.clone()),
                                sources: answers
                                    .iter()
                                    .map(|answer| answer.session_id.clone())
                                    .collect(),
                                judge: Some(judge_key.clone()),
                                cost_note: Some(note.clone()),
                                merged: Some(merged),
                                ..crate::multirun::MultiRunMeta::default()
                            };
                            let metadata =
                                crate::multirun::with_meta(created.metadata.as_ref(), &meta);
                            created.metadata = Some(metadata.clone());
                            if let Err(failure) =
                                client.update_session_metadata(&created.id, metadata).await
                            {
                                error = Some(format!(
                                    "The fused session started, but its metadata could not be saved: {failure}"
                                ));
                            }
                            let boxed = Box::new(created);
                            let _ = tx.send(BackendEvent::SessionUpsert(boxed.clone()));
                            session = Some(boxed);
                        }
                        Err(failure) => {
                            error = Some(format!(
                                "The merged answer was produced, but the fused session could not be created: {failure}"
                            ));
                        }
                    }
                }
                Err(failure) => error = Some(failure),
            }
            let _ = tx.send(BackendEvent::RunsFused {
                request_id,
                group_id,
                cancelled: false,
                session,
                error,
                judge: judge_key,
                cost_note: note,
            });
            wake();
        });
    }

    /// Runs a blocking git task off the actor loop so refreshes never delay chat
    /// traffic, then forwards its events and wakes the UI once.
    fn spawn_git<F>(&self, task: F)
    where
        F: FnOnce() -> Vec<BackendEvent> + Send + 'static,
    {
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        tokio::spawn(async move {
            let events = match tokio::task::spawn_blocking(task).await {
                Ok(events) => events,
                Err(error) => vec![BackendEvent::Toast {
                    kind: ToastKind::Error,
                    message: format!("A native Git task failed: {error}"),
                }],
            };
            for event in events {
                let _ = tx.send(event);
            }
            wake();
        });
    }

    fn current_server_key(&self) -> String {
        self.connections
            .active_id()
            .map(str::to_string)
            .unwrap_or_else(|| crate::connections::LOCAL_SERVER_KEY.to_string())
    }

    fn remember_and_schedule_sessions(&mut self, sessions: &[Session]) {
        let server_key = self.current_server_key();
        for session in sessions {
            let meta = session_index_meta(session, &server_key);
            let changed = self.known_sessions.get(&meta.id) != Some(&meta);
            self.known_sessions.insert(meta.id.clone(), meta.clone());
            if changed {
                self.pending_search_sessions
                    .insert(meta.id.clone(), Some(meta));
            }
        }
        if !self.pending_search_sessions.is_empty() {
            self.arm_search_flush(Duration::from_millis(450));
        }
        self.remember_usage_sessions(sessions, &server_key);
    }

    /// Records session metadata for the usage roll-up and queues sessions
    /// whose metadata changed since the last time they were seen.
    fn remember_usage_sessions(&mut self, sessions: &[Session], server_key: &str) {
        let mut queued = false;
        for session in sessions {
            let project_key = if !session.project_id.trim().is_empty() {
                session.project_id.clone()
            } else {
                session
                    .location
                    .as_ref()
                    .map(|location| location.directory.clone())
                    .unwrap_or_default()
            };
            let meta = UsageSyncMeta {
                session_id: session.id.clone(),
                server_key: server_key.to_string(),
                project_key,
                updated_ms: session.time.updated.round() as i64,
                created_ms: session.time.created.round() as i64,
            };
            if self.known_usage.get(&meta.session_id) == Some(&meta) {
                continue;
            }
            self.known_usage
                .insert(meta.session_id.clone(), meta.clone());
            self.pending_usage
                .insert(meta.session_id.clone(), PendingUsage { meta, force: false });
            queued = true;
        }
        if queued {
            self.arm_usage_flush(USAGE_SYNC_DELAY);
        }
    }

    fn schedule_usage_all(&mut self, force: bool) {
        let metas: Vec<UsageSyncMeta> = self.known_usage.values().cloned().collect();
        if metas.is_empty() {
            return;
        }
        for meta in metas {
            self.pending_usage
                .insert(meta.session_id.clone(), PendingUsage { meta, force });
        }
        self.arm_usage_flush(USAGE_SYNC_DELAY);
    }

    fn schedule_usage_session(&mut self, session_id: &str, force: bool) {
        if let Some(meta) = self.known_usage.get(session_id).cloned() {
            self.pending_usage
                .insert(meta.session_id.clone(), PendingUsage { meta, force });
            self.arm_usage_flush(USAGE_SYNC_DELAY);
        }
    }

    fn arm_usage_flush(&mut self, delay: Duration) {
        let due = Instant::now() + delay;
        self.next_usage_flush = Some(match self.next_usage_flush {
            Some(current) => current.min(due),
            None => due,
        });
    }

    /// Starts one bounded background usage pass (at most [`USAGE_SYNC_BATCH`]
    /// sessions). More pending sessions re-arm the timer instead of running
    /// unbounded work in a single tick.
    fn flush_usage_sync(&mut self) {
        if self.pending_usage.is_empty() {
            return;
        }
        if self.usage_in_flight.swap(true, Ordering::SeqCst) {
            self.arm_usage_flush(USAGE_SYNC_BUSY_RETRY);
            return;
        }
        let mut batch: Vec<PendingUsage> = Vec::new();
        let mut ids: Vec<String> = self.pending_usage.keys().cloned().collect();
        ids.sort();
        for id in ids {
            if batch.len() >= USAGE_SYNC_BATCH {
                break;
            }
            if let Some(item) = self.pending_usage.remove(&id) {
                batch.push(item);
            }
        }
        if !self.pending_usage.is_empty() {
            self.arm_usage_flush(USAGE_SYNC_RETRY);
        }
        let Some(path) = usage_store_path() else {
            self.usage_in_flight.store(false, Ordering::SeqCst);
            return;
        };
        let client = self.client.clone();
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let in_flight = self.usage_in_flight.clone();
        tokio::spawn(async move {
            run_usage_pass(client, path, batch, tx, wake).await;
            in_flight.store(false, Ordering::SeqCst);
        });
    }

    fn schedule_search_removal(&mut self, session_id: &str) {
        self.pending_search_sessions.remove(session_id);
        self.pending_search_removals.insert(session_id.to_string());
        self.arm_search_flush(Duration::from_millis(200));
    }

    fn arm_search_flush(&mut self, delay: Duration) {
        let due = Instant::now() + delay;
        self.next_search_flush = Some(match self.next_search_flush {
            Some(current) => current.min(due),
            None => due,
        });
    }

    /// Starts a background pass covering every session RustChamber knows about
    /// (plus the server's session list when available).
    fn start_search_sync(&mut self) {
        let items: Vec<(String, Option<IndexedSession>)> = self
            .known_sessions
            .values()
            .cloned()
            .map(|meta| (meta.id.clone(), Some(meta)))
            .collect();
        self.spawn_index_task(
            self.client.clone(),
            self.current_server_key(),
            items,
            Vec::new(),
            false,
            true,
        );
    }

    fn flush_search_sync(&mut self) {
        let removals: Vec<String> = self.pending_search_removals.drain().collect();
        let items: Vec<(String, Option<IndexedSession>)> =
            self.pending_search_sessions.drain().collect();
        if items.is_empty() && removals.is_empty() {
            return;
        }
        self.spawn_index_task(
            self.client.clone(),
            self.current_server_key(),
            items,
            removals,
            false,
            false,
        );
    }

    fn spawn_index_task(
        &self,
        client: Option<Client>,
        server_key: String,
        items: Vec<(String, Option<IndexedSession>)>,
        removals: Vec<String>,
        clear_first: bool,
        discover_all: bool,
    ) {
        let Ok(path) = search_store_path() else {
            return;
        };
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let guard = SearchActivity::enter(self.search_active.clone());
        tokio::spawn(async move {
            let _guard = guard;
            let mut items = items;
            if discover_all && let Some(client) = client.as_ref() {
                let listed =
                    tokio::time::timeout(Duration::from_secs(8), client.list_sessions(200))
                        .await
                        .ok()
                        .and_then(Result::ok);
                if let Some(sessions) = listed {
                    let mut seen: HashSet<String> =
                        items.iter().map(|(id, _)| id.clone()).collect();
                    for session in &sessions {
                        if seen.insert(session.id.clone()) {
                            items.push((
                                session.id.clone(),
                                Some(session_index_meta(session, &server_key)),
                            ));
                        }
                    }
                }
            }
            run_index_pass(
                client,
                server_key,
                path,
                items,
                removals,
                clear_first,
                tx,
                wake,
            )
            .await;
        });
    }

    fn spawn_search_status_refresh(&self) {
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let active = self.search_active.load(Ordering::SeqCst) > 0;
        tokio::spawn(async move {
            let result =
                tokio::task::spawn_blocking(move || -> Result<SearchIndexStatus, String> {
                    let path = search_store_path()?;
                    let mut status = search::status_at(&path)?;
                    status.indexing = active;
                    Ok(status)
                })
                .await
                .unwrap_or_else(|error| Err(format!("index status task failed: {error}")));
            match result {
                Ok(status) => emit_index_event(&tx, &wake, BackendEvent::SearchStatus(status)),
                Err(error) => emit_index_event(
                    &tx,
                    &wake,
                    BackendEvent::Toast {
                        kind: ToastKind::Warning,
                        message: format!("Search index: {error}"),
                    },
                ),
            }
        });
    }

    fn is_remote_workspace(&self) -> bool {
        self.config.ssh.is_some()
            || self
                .connections
                .active_connection()
                .is_some_and(|connection| connection.is_ssh())
    }

    async fn handle_usage_action(&mut self, action: &Action) -> Option<Control> {
        match action {
            Action::UsageLoad => {
                spawn_usage_load(self.tx.clone(), self.wake.clone());
                Some(Control::Continue)
            }
            Action::UsageReset => {
                let tx = self.tx.clone();
                let wake = self.wake.clone();
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(
                        || -> Result<(Vec<UsageRow>, usize), String> {
                            let mut store = UsageStore::open_default()?;
                            store.reset()?;
                            let rows = store.rollup()?;
                            Ok((rows, store.project_count()))
                        },
                    )
                    .await
                    .unwrap_or_else(|error| Err(format!("usage reset task failed: {error}")));
                    match result {
                        Ok((rows, projects)) => emit_index_event(
                            &tx,
                            &wake,
                            BackendEvent::UsageLoaded {
                                rows,
                                projects,
                                error: None,
                            },
                        ),
                        Err(error) => emit_index_event(
                            &tx,
                            &wake,
                            BackendEvent::UsageLoaded {
                                rows: Vec::new(),
                                projects: 0,
                                error: Some(error),
                            },
                        ),
                    }
                });
                self.pending_usage.clear();
                self.schedule_usage_all(true);
                Some(Control::Continue)
            }
            Action::UsageSyncNow => {
                self.schedule_usage_all(true);
                spawn_usage_load(self.tx.clone(), self.wake.clone());
                Some(Control::Continue)
            }
            Action::QuotaLoad => {
                spawn_quota_cache_load(self.tx.clone(), self.wake.clone());
                Some(Control::Continue)
            }
            Action::QuotaRefresh { providers } => {
                let wanted: Vec<QuotaProvider> = providers
                    .iter()
                    .filter_map(|id| QuotaProvider::parse(id))
                    .collect();
                spawn_quota_refresh(wanted, self.tx.clone(), self.wake.clone());
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    async fn handle_search_action(&mut self, action: &Action) -> Option<Control> {
        match action {
            Action::SearchMessages {
                query,
                scope,
                request_id,
            } => {
                let query = query.clone();
                let scope = *scope;
                let request_id = *request_id;
                let search_query = query.clone();
                let tx = self.tx.clone();
                let wake = self.wake.clone();
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(
                        move || -> Result<Vec<search::SearchHit>, String> {
                            let path = search_store_path()?;
                            search::search_at(
                                &path,
                                &search_query,
                                scope,
                                search::default_search_limit(),
                            )
                        },
                    )
                    .await
                    .unwrap_or_else(|error| Err(format!("search task failed: {error}")));
                    match result {
                        Ok(hits) => emit_index_event(
                            &tx,
                            &wake,
                            BackendEvent::SearchResults {
                                request_id,
                                query,
                                scope,
                                hits,
                            },
                        ),
                        Err(error) => {
                            emit_index_event(
                                &tx,
                                &wake,
                                BackendEvent::SearchResults {
                                    request_id,
                                    query: query.clone(),
                                    scope,
                                    hits: Vec::new(),
                                },
                            );
                            emit_index_event(
                                &tx,
                                &wake,
                                BackendEvent::Toast {
                                    kind: ToastKind::Warning,
                                    message: format!("Message search: {error}"),
                                },
                            );
                        }
                    }
                });
                Some(Control::Continue)
            }
            Action::RefreshSearchStatus => {
                self.spawn_search_status_refresh();
                Some(Control::Continue)
            }
            Action::ReindexSearch => {
                self.pending_search_sessions.clear();
                self.pending_search_removals.clear();
                let items: Vec<(String, Option<IndexedSession>)> = self
                    .known_sessions
                    .values()
                    .cloned()
                    .map(|meta| (meta.id.clone(), Some(meta)))
                    .collect();
                self.spawn_index_task(
                    self.client.clone(),
                    self.current_server_key(),
                    items,
                    Vec::new(),
                    true,
                    true,
                );
                Some(Control::Continue)
            }
            Action::ClearSearchIndex => {
                self.pending_search_sessions.clear();
                self.pending_search_removals.clear();
                let tx = self.tx.clone();
                let wake = self.wake.clone();
                let guard = SearchActivity::enter(self.search_active.clone());
                tokio::spawn(async move {
                    let _guard = guard;
                    let result =
                        tokio::task::spawn_blocking(|| -> Result<SearchIndexStatus, String> {
                            let path = search_store_path()?;
                            search::clear_at(&path)
                        })
                        .await
                        .unwrap_or_else(|error| Err(format!("index clear task failed: {error}")));
                    match result {
                        Ok(mut status) => {
                            status.indexing = false;
                            emit_index_event(&tx, &wake, BackendEvent::SearchStatus(status));
                        }
                        Err(error) => emit_index_event(
                            &tx,
                            &wake,
                            BackendEvent::Toast {
                                kind: ToastKind::Error,
                                message: format!("Could not clear the search index: {error}"),
                            },
                        ),
                    }
                });
                Some(Control::Continue)
            }
            Action::SearchFileContents {
                root,
                query,
                include_hidden,
                include_ignored,
                request_id,
            } => {
                let request_id = *request_id;
                let query = query.clone();
                if self.is_remote_workspace() {
                    emit_index_event(
                        &self.tx,
                        &self.wake,
                        BackendEvent::FileContentSearch {
                            request_id,
                            query,
                            hits: Vec::new(),
                            done: true,
                            truncated: false,
                            error: Some(
                                "Content search is only available for local workspaces.".into(),
                            ),
                        },
                    );
                    return Some(Control::Continue);
                }
                let mut options =
                    files::ContentSearchOptions::new(PathBuf::from(root), query.clone());
                options.include_hidden = *include_hidden;
                options.include_ignored = *include_ignored;
                let tx = self.tx.clone();
                let wake = self.wake.clone();
                let progress_tx = self.tx.clone();
                let progress_wake = self.wake.clone();
                let progress_query = query.clone();
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        let mut emit = |hits: &[ContentHit], done: bool, truncated: bool| {
                            emit_index_event(
                                &progress_tx,
                                &progress_wake,
                                BackendEvent::FileContentSearch {
                                    request_id,
                                    query: progress_query.clone(),
                                    hits: hits.to_vec(),
                                    done,
                                    truncated,
                                    error: None,
                                },
                            );
                        };
                        files::search_contents(&options, &mut emit)
                    })
                    .await;
                    if let Err(error) = result {
                        emit_index_event(
                            &tx,
                            &wake,
                            BackendEvent::FileContentSearch {
                                request_id,
                                query,
                                hits: Vec::new(),
                                done: true,
                                truncated: false,
                                error: Some(format!("Content search could not run: {error}")),
                            },
                        );
                    }
                });
                Some(Control::Continue)
            }
            Action::FileTreeOp {
                workspace,
                op,
                request_id,
            } => {
                let request_id = *request_id;
                let workspace = workspace.clone();
                let op = op.clone();
                let tx = self.tx.clone();
                let wake = self.wake.clone();
                let ack_workspace = workspace.clone();
                if self.is_remote_workspace() {
                    emit_index_event(
                        &self.tx,
                        &self.wake,
                        BackendEvent::FileTreeApplied {
                            workspace: ack_workspace,
                            request_id,
                            message: String::new(),
                            path: None,
                            removed_prefix: None,
                            renamed_from: None,
                            refresh: Vec::new(),
                            error: Some(
                                "File changes are only available for local workspaces.".into(),
                            ),
                        },
                    );
                    return Some(Control::Continue);
                }
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        files::apply_file_op(Path::new(&workspace), &op)
                    })
                    .await;
                    let event = match result {
                        Ok(Ok(done)) => BackendEvent::FileTreeApplied {
                            workspace: ack_workspace,
                            request_id,
                            message: done.message,
                            path: done.path,
                            removed_prefix: done.removed_prefix,
                            renamed_from: done.renamed_from,
                            refresh: done.refresh,
                            error: None,
                        },
                        Ok(Err(error)) => BackendEvent::FileTreeApplied {
                            workspace: ack_workspace,
                            request_id,
                            message: String::new(),
                            path: None,
                            removed_prefix: None,
                            renamed_from: None,
                            refresh: Vec::new(),
                            error: Some(error),
                        },
                        Err(error) => BackendEvent::FileTreeApplied {
                            workspace: ack_workspace,
                            request_id,
                            message: String::new(),
                            path: None,
                            removed_prefix: None,
                            renamed_from: None,
                            refresh: Vec::new(),
                            error: Some(format!("The file operation could not finish: {error}")),
                        },
                    };
                    emit_index_event(&tx, &wake, event);
                });
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    async fn handle_extension_action(&mut self, action: &Action) -> Option<Control> {
        match action {
            Action::InstallExtension { path } => {
                if !self.policy.local_extensions_allowed() {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message:
                            "Installing folder or archive extensions is disabled by managed policy."
                                .into(),
                    });
                    return Some(Control::Continue);
                }
                let path = std::path::PathBuf::from(path);
                let result = if path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
                {
                    self.extensions.install_zip(&path)
                } else {
                    self.extensions.install_path(&path)
                };
                match result {
                    Ok(extension) => {
                        let name = extension.manifest.name.clone();
                        let id = extension.manifest.id.clone();
                        if !self.policy.extension_allowed(&id) {
                            let _ = self.extensions.remove(&id);
                            self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                            self.emit(BackendEvent::Toast {
                                kind: ToastKind::Error,
                                message: format!(
                                    "{name} ({id}) is not allowed by managed policy and was not installed."
                                ),
                            });
                            self.audit(
                                "user",
                                "extension",
                                format!(
                                    "Blocked install of extension {name} ({id}) by managed policy"
                                ),
                                "denied",
                                json!({"extension": id}),
                            );
                            return Some(Control::Continue);
                        }
                        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                        self.emit(BackendEvent::ExtensionInstalled {
                            extension_id: id.clone(),
                        });
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Success,
                            message: format!("Added {name}. Review its permissions to turn it on."),
                        });
                        self.audit(
                            "user",
                            "extension",
                            format!("Installed extension {name} ({id}) from a folder or archive"),
                            "installed",
                            json!({"extension": id, "version": extension.manifest.version}),
                        );
                        self.sync_extension_context();
                    }
                    Err(error) => {
                        self.audit(
                            "user",
                            "extension",
                            format!("Extension install failed: {error}"),
                            "failed",
                            json!({"source": "path"}),
                        );
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Error,
                            message: format!("Could not add the extension: {error}"),
                        });
                    }
                }
                Some(Control::Continue)
            }
            Action::InstallExtensionUrl { url } => {
                if !self.policy.local_extensions_allowed() {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message:
                            "Installing folder or archive extensions is disabled by managed policy."
                                .into(),
                    });
                    return Some(Control::Continue);
                }
                match self.install_extension_from_url(url).await {
                    Ok(extension) => {
                        let name = extension.manifest.name.clone();
                        let id = extension.manifest.id.clone();
                        if !self.policy.extension_allowed(&id) {
                            let _ = self.extensions.remove(&id);
                            self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                            self.emit(BackendEvent::Toast {
                                kind: ToastKind::Error,
                                message: format!(
                                    "{name} ({id}) is not allowed by managed policy and was not installed."
                                ),
                            });
                            self.audit(
                                "user",
                                "extension",
                                format!(
                                    "Blocked install of extension {name} ({id}) by managed policy"
                                ),
                                "denied",
                                json!({"extension": id}),
                            );
                            return Some(Control::Continue);
                        }
                        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                        self.emit(BackendEvent::ExtensionInstalled {
                            extension_id: id.clone(),
                        });
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Success,
                            message: format!("Added {name}. Review its permissions to turn it on."),
                        });
                        self.audit(
                            "user",
                            "extension",
                            format!("Installed extension {name} ({id}) from {}", audit_origin(url)),
                            "installed",
                            json!({"extension": id, "version": extension.manifest.version, "origin": audit_origin(url)}),
                        );
                        self.sync_extension_context();
                    }
                    Err(error) => {
                        self.audit(
                            "user",
                            "extension",
                            format!("Extension install failed: {error}"),
                            "failed",
                            json!({"origin": audit_origin(url)}),
                        );
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Error,
                            message: format!("Could not add the extension: {error}"),
                        });
                    }
                }
                Some(Control::Continue)
            }
            Action::ApproveExtension { id, grants } => {
                if !self.policy.extension_allowed(id) || !self.extensions.extension_permitted(id) {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: format!("{id} is not allowed by managed policy."),
                    });
                    return Some(Control::Continue);
                }
                match self.extensions.approve(id, grants.clone()) {
                    Ok(()) => {
                        let name = self.extension_name(id);
                        self.pending_capability
                            .retain(|(extension, _, _), _| extension != id);
                        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                        self.sync_extension_context();
                        self.refresh_extension_status();
                        self.audit(
                            "user",
                            "extension",
                            format!(
                                "Approved {name} permissions for every project: {}",
                                grants.join(", ")
                            ),
                            "approved",
                            json!({"extension": id, "grants": grants}),
                        );
                    }
                    Err(error) => self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: error,
                    }),
                }
                Some(Control::Continue)
            }
            Action::ApproveExtensionCapability {
                extension_id,
                capability,
                project,
                global,
            } => {
                let canonical = rchamber_trust::canonical_capability(capability);
                let capability = canonical.as_str();
                let project_scope = if *global {
                    String::new()
                } else {
                    self.resolve_project_scope(project)
                };
                let project_display = if *global {
                    String::new()
                } else {
                    self.project_display_for(&project_scope)
                };
                let scope_project =
                    (!*global && !project_scope.is_empty()).then_some(project_scope.as_str());
                match self.extensions.approve_capability(
                    extension_id,
                    capability,
                    scope_project,
                    *global,
                ) {
                    Ok(()) => {
                        if *global {
                            self.pending_capability
                                .retain(|(extension, granted, _), _| {
                                    !(extension == extension_id && granted == capability)
                                });
                        } else {
                            self.pending_capability.remove(&(
                                extension_id.clone(),
                                capability.to_string(),
                                project_scope.clone(),
                            ));
                        }
                        let name = self.extension_name(extension_id);
                        let label = rchamber_ext::capability_label(capability);
                        let scope = if *global {
                            "all projects".to_string()
                        } else {
                            format!("project {project_display}")
                        };
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Success,
                            message: format!("Allowed \"{label}\" for {name} in {scope}."),
                        });
                        self.audit(
                            "user",
                            "capability",
                            format!("Allowed \"{capability}\" for {name} in {scope}"),
                            "allowed",
                            json!({
                                "extension": extension_id,
                                "capability": capability,
                                "label": label,
                                "project": if *global || project_display.is_empty() { serde_json::Value::Null } else { json!(project_display) },
                                "project_id": if *global || project_scope.is_empty() { serde_json::Value::Null } else { json!(project_scope) },
                                "scope": if *global { "global" } else { "project" },
                            }),
                        );
                        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                        self.sync_extension_context();
                        self.refresh_extension_status();
                    }
                    Err(error) => self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: format!("Could not allow the capability: {error}"),
                    }),
                }
                Some(Control::Continue)
            }
            Action::DenyExtensionCapability {
                extension_id,
                capability,
                project,
            } => {
                let canonical = rchamber_trust::canonical_capability(capability);
                let capability = canonical.as_str();
                let project_scope = self.resolve_project_scope(project);
                let project_display = self.project_display_for(&project_scope);
                // Keep the pending key so repeated calls stay silently blocked
                // until the extension is approved, reloaded or re-enabled.
                let name = self.extension_name(extension_id);
                let label = rchamber_ext::capability_label(capability);
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Info,
                    message: format!("Not now: \"{label}\" stays blocked for {name}."),
                });
                self.audit(
                    "user",
                    "capability",
                    format!(
                        "Denied \"{capability}\" for {name} in {}",
                        if project_display.is_empty() {
                            "no project".to_string()
                        } else {
                            format!("project {project_display}")
                        }
                    ),
                    "denied",
                    json!({
                        "extension": extension_id,
                        "capability": capability,
                        "project": if project_display.is_empty() { serde_json::Value::Null } else { json!(project_display) },
                        "project_id": if project_scope.is_empty() { serde_json::Value::Null } else { json!(project_scope) },
                    }),
                );
                Some(Control::Continue)
            }
            Action::RevokeExtensionGrant {
                extension_id,
                capability,
                project,
            } => {
                let canonical = rchamber_trust::canonical_capability(capability);
                let capability = canonical.as_str();
                let project_scope = project
                    .as_deref()
                    .map(str::trim)
                    .filter(|project| !project.is_empty())
                    .map(|project| self.resolve_project_scope(project));
                let project_display = project_scope
                    .as_deref()
                    .map(|scope| self.project_display_for(scope));
                match self.extensions.revoke_capability(
                    extension_id,
                    capability,
                    project_scope.as_deref(),
                ) {
                    Ok(()) => {
                        let name = self.extension_name(extension_id);
                        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                        self.sync_extension_context();
                        self.refresh_extension_status();
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Info,
                            message: format!("Revoked \"{capability}\" from {name}."),
                        });
                        self.audit(
                            "user",
                            "capability",
                            format!(
                                "Revoked \"{capability}\" from {name} for {}",
                                project_display.as_deref().unwrap_or("all projects")
                            ),
                            "revoked",
                            json!({
                                "extension": extension_id,
                                "capability": capability,
                                "project": project_display,
                                "project_id": project_scope,
                            }),
                        );
                    }
                    Err(error) => self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: error,
                    }),
                }
                Some(Control::Continue)
            }
            Action::SetExtensionEnabled { id, enabled } => {
                if *enabled
                    && (!self.policy.extension_allowed(id)
                        || !self.extensions.extension_permitted(id))
                {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: format!("{id} is not allowed by managed policy."),
                    });
                    return Some(Control::Continue);
                }
                match self.extensions.set_enabled(id, *enabled) {
                    Ok(()) => {
                        if !*enabled {
                            self.pending_capability
                                .retain(|(extension, _, _), _| extension != id);
                        }
                        let name = self.extension_name(id);
                        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                        self.sync_extension_context();
                        self.refresh_extension_status();
                        self.audit(
                            "user",
                            "extension",
                            format!(
                                "{} extension {name} ({id})",
                                if *enabled { "Enabled" } else { "Disabled" }
                            ),
                            if *enabled { "enabled" } else { "disabled" },
                            json!({"extension": id}),
                        );
                    }
                    Err(error) => self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: error,
                    }),
                }
                Some(Control::Continue)
            }
            Action::RemoveExtension(id) => {
                let name = self.extension_name(id);
                match self.extensions.remove(id) {
                    Ok(()) => {
                        self.pending_capability
                            .retain(|(extension, _, _), _| extension != id);
                        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Info,
                            message: "Extension removed".into(),
                        });
                        self.audit(
                            "user",
                            "extension",
                            format!("Removed extension {name} ({id})"),
                            "removed",
                            json!({"extension": id}),
                        );
                        self.sync_extension_context();
                    }
                    Err(error) => self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: error,
                    }),
                }
                Some(Control::Continue)
            }
            Action::ReloadExtension(id) => {
                match self.extensions.reload(id) {
                    Ok(()) => {
                        self.pending_capability
                            .retain(|(extension, _, _), _| extension != id);
                        let name = self.extension_name(id);
                        self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                        self.sync_extension_context();
                        self.refresh_extension_status();
                        self.audit(
                            "user",
                            "extension",
                            format!("Reloaded extension {name} ({id})"),
                            "reloaded",
                            json!({"extension": id}),
                        );
                    }
                    Err(error) => self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: error,
                    }),
                }
                Some(Control::Continue)
            }
            Action::ExtensionCall {
                id,
                call_id,
                method,
                args,
            } => {
                self.sync_extension_context();
                if !self.extensions.call(id, call_id, method, args.clone()) {
                    self.emit(BackendEvent::ExtensionError {
                        call_id: call_id.clone(),
                        extension_id: id.clone(),
                        method: method.clone(),
                        message: "the extension is not running".into(),
                    });
                }
                Some(Control::Continue)
            }
            Action::ExtensionMentions { query } => {
                self.sync_extension_context();
                self.extensions.request_mentions(query);
                Some(Control::Continue)
            }
            Action::ExtensionBlock { name, args } => {
                self.sync_extension_context();
                let _ = self.extensions.request_block(name, args);
                Some(Control::Continue)
            }
            Action::ExtensionCommand { id, name, args } => {
                self.sync_extension_context();
                self.extensions.call(
                    id,
                    &format!("command:{name}"),
                    "command",
                    vec![json!(name), json!(args)],
                );
                Some(Control::Continue)
            }
            Action::ExtensionAction { id, action, item } => {
                self.sync_extension_context();
                self.extensions.call(
                    id,
                    &format!("action:{action}"),
                    "action",
                    vec![json!(action), item.clone()],
                );
                Some(Control::Continue)
            }
            Action::ExtensionStatusRefresh => {
                self.refresh_extension_status();
                Some(Control::Continue)
            }
            Action::SetExtensionAppearance { theme, locale } => {
                self.extension_theme = theme.clone();
                self.extension_locale = locale.clone();
                self.sync_extension_context();
                Some(Control::Continue)
            }
            Action::LoadExtensionStore { force } => {
                if *force || self.store.is_none() {
                    self.refresh_store(true).await;
                }
                Some(Control::Continue)
            }
            Action::InstallStoreExtension { id } => {
                if !self.policy.extension_allowed(id) {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: format!("Extension {id} is not allowed by managed policy."),
                    });
                    return Some(Control::Continue);
                }
                self.store_install(id, false).await;
                Some(Control::Continue)
            }
            Action::UpdateStoreExtension { id } => {
                if !self.policy.extension_allowed(id) {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: format!("Extension {id} is not allowed by managed policy."),
                    });
                    return Some(Control::Continue);
                }
                self.store_install(id, true).await;
                Some(Control::Continue)
            }
            _ => None,
        }
    }

    async fn refresh_store(&mut self, announce: bool) -> bool {
        self.emit(BackendEvent::ExtensionStoreLoading);
        match fetch_store_index().await {
            Ok(cache) => {
                let entries = cache.index.entries.clone();
                let index_url = cache.index_url.clone();
                self.store = Some(cache);
                self.emit(BackendEvent::ExtensionStore { entries, index_url });
                true
            }
            Err(message) => {
                self.emit(BackendEvent::ExtensionStoreError {
                    message: message.clone(),
                });
                if announce {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Error,
                        message: format!("Could not load the extension store: {message}"),
                    });
                }
                false
            }
        }
    }

    async fn store_install(&mut self, id: &str, update: bool) {
        if self.store.is_none() && !self.refresh_store(false).await {
            return;
        }
        let entry = self
            .store
            .as_ref()
            .and_then(|cache| cache.index.find(id))
            .cloned();
        let Some(entry) = entry else {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Error,
                message: format!("{} is no longer listed in the extension store.", id),
            });
            return;
        };
        let installed = self
            .extensions
            .catalog()
            .into_iter()
            .find(|extension| extension.manifest.id == id);
        match (update, installed) {
            (false, Some(_)) => {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Info,
                    message: format!("{} is already installed.", entry.name),
                });
                return;
            }
            (true, None) => {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Error,
                    message: format!("{} is not installed.", entry.name),
                });
                return;
            }
            (true, Some(extension)) if !extension.source.is_managed() => {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Info,
                    message: format!(
                        "{} is installed from a folder and updates from its files.",
                        entry.name
                    ),
                });
                return;
            }
            _ => {}
        }
        if !self.store_busy.insert(id.to_string()) {
            return;
        }
        self.emit(BackendEvent::ExtensionStoreBusy {
            id: id.to_string(),
            busy: true,
        });
        let result = self.perform_store_install(&entry, update).await;
        self.store_busy.remove(id);
        self.emit(BackendEvent::ExtensionStoreBusy {
            id: id.to_string(),
            busy: false,
        });
        match result {
            Ok(extension) => {
                self.emit(BackendEvent::Extensions(self.extensions.catalog()));
                self.sync_extension_context();
                self.audit(
                    "user",
                    "extension",
                    format!(
                        "{} extension {} ({}) to v{} from the store",
                        if update { "Updated" } else { "Installed" },
                        extension.manifest.name,
                        extension.manifest.id,
                        extension.manifest.version
                    ),
                    if update { "updated" } else { "installed" },
                    json!({
                        "extension": extension.manifest.id,
                        "version": extension.manifest.version,
                        "source": "store",
                    }),
                );
                if update {
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Success,
                        message: format!(
                            "Updated {} to v{}.",
                            extension.manifest.name, extension.manifest.version
                        ),
                    });
                    if extension.needs_approval() {
                        self.emit(BackendEvent::ExtensionInstalled {
                            extension_id: extension.manifest.id.clone(),
                        });
                    } else if extension.is_active()
                        && extension.manifest.contributes.panel.is_some()
                    {
                        self.extensions
                            .call(&extension.manifest.id, "panel", "panel", Vec::new());
                    }
                    self.refresh_extension_status();
                } else {
                    self.emit(BackendEvent::ExtensionInstalled {
                        extension_id: extension.manifest.id.clone(),
                    });
                    self.emit(BackendEvent::Toast {
                        kind: ToastKind::Success,
                        message: format!(
                            "Added {}. Review its permissions to turn it on.",
                            extension.manifest.name
                        ),
                    });
                }
            }
            Err(message) => {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Error,
                    message: format!("Could not install {}: {message}", entry.name),
                });
            }
        }
    }

    async fn perform_store_install(
        &mut self,
        entry: &rchamber_ext::StoreEntry,
        update: bool,
    ) -> Result<rchamber_ext::InstalledExtension, String> {
        let Some(cache) = self.store.as_ref() else {
            return Err("the extension store index is not loaded".into());
        };
        let index_url = cache.index_url.clone();
        let base = validate_store_url(&index_url)?;
        let download = entry
            .download_url(&index_url)
            .map_err(|error| error.to_string())?;
        if !same_origin(&base, &download) {
            return Err("the package is hosted on a different origin".into());
        }
        if download.scheme() == "http" && !is_loopback_url(&download) {
            return Err("the package download must use https".into());
        }
        let bytes = fetch_store_bytes(
            download.as_str(),
            STORE_ARCHIVE_MAX_BYTES,
            STORE_DOWNLOAD_TIMEOUT,
        )
        .await?;
        if entry.size > 0 && bytes.len() as u64 != entry.size {
            return Err("the archive size does not match the signed index".into());
        }
        if rchamber_ext::sha256_hex(&bytes) != entry.sha256 {
            return Err("the archive digest does not match the signed index".into());
        }
        let path = std::env::temp_dir().join(format!(
            "rchamber-store-{}-{}.zip",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ));
        tokio::fs::write(&path, &bytes)
            .await
            .map_err(|error| format!("could not stage the archive: {error}"))?;
        let result = if update {
            self.extensions
                .update_store_zip(&entry.id, &path, &index_url)
        } else {
            self.extensions.install_store_zip(&path, &index_url)
        };
        let _ = tokio::fs::remove_file(&path).await;
        let installed = result?;
        if installed.manifest.id != entry.id || installed.manifest.version != entry.version {
            if !update {
                let _ = self.extensions.remove(&entry.id);
            }
            return Err("the package manifest does not match the store listing".into());
        }
        Ok(installed)
    }

    fn watch_extensions(&mut self) {
        let results = self.extensions.watch_tick();
        if !results.is_empty() {
            self.emit(BackendEvent::Extensions(self.extensions.catalog()));
            for (id, result) in results {
                let name = self
                    .extensions
                    .catalog()
                    .into_iter()
                    .find(|extension| extension.manifest.id == id)
                    .map(|extension| extension.manifest.name)
                    .unwrap_or_else(|| id.clone());
                match result {
                    Ok(()) => {
                        self.audit(
                            "system",
                            "extension",
                            format!("Reloaded {name} ({id}) after a folder change"),
                            "reloaded",
                            json!({ "extension": id, "auto": true }),
                        );
                        let has_panel = self.extensions.catalog().into_iter().any(|extension| {
                            extension.manifest.id == id
                                && extension.is_active()
                                && extension.manifest.contributes.panel.is_some()
                        });
                        if has_panel {
                            self.extensions.call(&id, "panel", "panel", Vec::new());
                        }
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Info,
                            message: format!("Reloaded {name} after a folder change."),
                        });
                    }
                    Err(error) => {
                        self.audit(
                            "system",
                            "extension",
                            format!("Could not reload {name} ({id}): {error}"),
                            "failed",
                            json!({ "extension": id, "auto": true }),
                        );
                        self.emit(BackendEvent::Toast {
                            kind: ToastKind::Error,
                            message: format!("Could not reload {name}: {error}"),
                        });
                    }
                }
            }
            self.sync_extension_context();
            self.refresh_extension_status();
        }
        self.next_extension_watch = self
            .extensions
            .has_watchable()
            .then(|| Instant::now() + EXTENSION_WATCH_INTERVAL);
    }

    async fn install_extension_from_url(
        &mut self,
        url: &str,
    ) -> Result<rchamber_ext::InstalledExtension, String> {
        let parsed = url::Url::parse(url).map_err(|error| error.to_string())?;
        if parsed.scheme() != "https" {
            return Err("extension downloads must use https".into());
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        let mut response = client
            .get(url)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("the server answered {}", response.status()));
        }
        if response
            .content_length()
            .is_some_and(|length| length > 40 * 1024 * 1024)
        {
            return Err("the archive is larger than 40 MiB".into());
        }
        let path = std::env::temp_dir().join(format!(
            "rchamber-extension-{}-{}.zip",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ));
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
            .map_err(|error| error.to_string())?;
        let mut written = 0usize;
        while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
            written = written.saturating_add(chunk.len());
            if written > 40 * 1024 * 1024 {
                let _ = tokio::fs::remove_file(&path).await;
                return Err("the archive is larger than 40 MiB".into());
            }
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
                .await
                .map_err(|error| error.to_string())?;
        }
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(|error| error.to_string())?;
        drop(file);
        let result = self.extensions.install_zip(&path);
        let _ = tokio::fs::remove_file(&path).await;
        result
    }

    fn sync_extension_context(&mut self) {
        let session = self.active.as_ref().and_then(|id| {
            self.cached_sessions
                .values()
                .flatten()
                .find(|session| &session.id == id)
                .map(|session| SessionContext {
                    id: session.id.clone(),
                    title: session.title().to_string(),
                    directory: session.directory().map(str::to_string),
                })
        });
        self.extensions.set_context(HostContext {
            project: self.config.workspace.clone(),
            session,
            theme: self.extension_theme.clone(),
            locale: self.extension_locale.clone(),
            workspace: self.config.workspace.clone(),
        });
        self.extensions.ensure_workers();
    }

    fn refresh_extension_status(&mut self) {
        self.sync_extension_context();
        let statuses = self.extensions.status_extensions();
        let now = Instant::now();
        self.extension_status_due
            .retain(|id, _| statuses.iter().any(|(candidate, _, _)| candidate == id));
        for (id, method, interval) in &statuses {
            let due = self.extension_status_due.entry(id.clone()).or_insert(now);
            if now >= *due {
                self.extensions.call(id, "status", method, Vec::new());
                *due = now + Duration::from_millis(*interval);
            }
        }
        let next = self
            .extension_status_due
            .values()
            .min()
            .copied()
            .unwrap_or(now + Duration::from_secs(30));
        self.next_extension_status = Some(next.max(now + Duration::from_millis(250)));
    }

    async fn worker_event(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::HostCall {
                id,
                request_id,
                call,
                reply,
            } => {
                self.dispatch_host_call(id, call, ReplySink::Worker { reply, request_id })
                    .await;
            }
            WorkerEvent::Effect { id, effect } => {
                if self.extensions.is_active(&id) {
                    self.host_effect(&id, effect).await;
                }
            }
            other => {
                if let Some(event) = self.extensions.worker_event(other) {
                    self.emit(event);
                }
            }
        }
    }

    async fn extension_bridge(&mut self, message: BridgeMessage) {
        match message {
            BridgeMessage::Call {
                extension_id,
                call,
                reply,
            } => {
                self.dispatch_host_call(extension_id, call, ReplySink::Bridge(reply))
                    .await;
            }
            BridgeMessage::Effect {
                extension_id,
                effect,
            } => {
                if self.extensions.is_active(&extension_id) {
                    self.host_effect(&extension_id, effect).await;
                }
            }
        }
    }

    async fn dispatch_host_call(&mut self, extension_id: String, call: HostCall, reply: ReplySink) {
        if !self.extensions.is_active(&extension_id) {
            reply.send(Err("the extension is no longer active".into()));
            return;
        }
        if let Err(message) = self.gate_host_call(&extension_id, &call) {
            tracing::debug!(extension = %extension_id, %message, "host call denied pending capability approval");
            reply.send(Err(message));
            return;
        }
        if runs_off_loop(&call) {
            let env = self.host_env();
            tokio::spawn(async move {
                let result = tokio::time::timeout(HOST_CALL_TIMEOUT, env.call(call))
                    .await
                    .unwrap_or_else(|_| Err("the extension host did not answer in time".into()));
                reply.send(result);
            });
        } else {
            let result = tokio::time::timeout(HOST_CALL_TIMEOUT, self.host_call_inline(call))
                .await
                .unwrap_or_else(|_| Err("the extension host did not answer in time".into()));
            reply.send(result);
        }
    }

    async fn host_call_inline(&mut self, call: HostCall) -> Result<serde_json::Value, String> {
        match call {
            HostCall::ViewerSelection => Ok(self.viewer_selection.get()),
            HostCall::SessionOpen { id } => {
                self.emit(BackendEvent::ExtensionOpenSession(id));
                Ok(json!({}))
            }
            HostCall::Prompt { session, text } => {
                let Some(client) = self.client.clone() else {
                    return Err("not connected to OpenCode".into());
                };
                let Some(session) = session.or_else(|| self.active.clone()) else {
                    return Err("no session is open".into());
                };
                self.send_prompt(&client, &session, &text, &[], "steer", false)
                    .await;
                Ok(json!({}))
            }
            HostCall::Generate { .. } => {
                Err("text generation with the small model is not available in this build".into())
            }
            other => self.host_env().call(other).await,
        }
    }

    fn host_env(&self) -> HostEnv {
        HostEnv {
            client: self.client.clone(),
            workspace: self.config.workspace.clone(),
            tracked: self
                .tracked
                .iter()
                .map(|project| project.directory.clone())
                .collect(),
            tx: self.tx.clone(),
            wake: self.wake.clone(),
        }
    }

    async fn host_effect(&mut self, extension_id: &str, effect: rchamber_ext::HostEffect) {
        use rchamber_ext::HostEffect;
        // Defense in depth for anything received from a worker: bound sizes and
        // validate URLs before a capability prompt can even be shown.
        if let Err(reason) = validate_effect(&effect) {
            tracing::warn!(extension = %extension_id, %reason, "dropped invalid extension effect");
            let name = self.extension_name(extension_id);
            self.audit(
                "agent",
                "extension_effect",
                format!("{name}: dropped invalid effect"),
                "denied",
                json!({ "reason": reason }),
            );
            return;
        }
        if let Some((capability, action, details)) = host_effect_gate(&effect)
            && !self.gate_effect(extension_id, capability, &action, details)
        {
            return;
        }
        match effect {
            HostEffect::Toast { kind, message } => {
                let kind = match kind.as_str() {
                    "success" => ToastKind::Success,
                    "warning" => ToastKind::Warning,
                    "error" => ToastKind::Error,
                    _ => ToastKind::Info,
                };
                self.emit(BackendEvent::Toast { kind, message });
            }
            HostEffect::Compose { text, send } => {
                if send {
                    if let (Some(client), Some(session)) =
                        (self.client.clone(), self.active.clone())
                    {
                        self.send_prompt(&client, &session, &text, &[], "steer", false)
                            .await;
                    }
                } else {
                    self.emit(BackendEvent::ExtensionCompose { text, send: false });
                }
            }
            HostEffect::Prompt { text, send } => {
                if send {
                    if let (Some(client), Some(session)) =
                        (self.client.clone(), self.active.clone())
                    {
                        self.send_prompt(&client, &session, &text, &[], "steer", false)
                            .await;
                    }
                } else {
                    self.emit(BackendEvent::ExtensionCompose { text, send: false });
                }
            }
            HostEffect::Attach {
                provider_id,
                id,
                title,
                url,
            } => self.emit(BackendEvent::ExtensionAttach {
                provider_id,
                id,
                title,
                url,
            }),
            HostEffect::SetBadge { count } => {
                self.emit(BackendEvent::ExtensionBadge {
                    id: extension_id.to_string(),
                    count,
                });
            }
            HostEffect::Answer { text } => {
                if let (Some(client), Some(session)) = (self.client.clone(), self.active.clone()) {
                    self.send_prompt(&client, &session, &text, &[], "steer", false)
                        .await;
                }
            }
            HostEffect::OpenUrl { url } => {
                self.emit(BackendEvent::ExtensionOpenUrl(url));
            }
            HostEffect::Notify { title, body } => {
                self.emit(BackendEvent::Toast {
                    kind: ToastKind::Info,
                    message: format!("{title}: {body}"),
                });
            }
            HostEffect::Clipboard(text) => {
                self.emit(BackendEvent::ExtensionClipboard(text));
            }
            HostEffect::ContextAttachment {
                text,
                name,
                description,
            } => {
                self.emit(BackendEvent::ExtensionContextAttachment {
                    text,
                    name,
                    description,
                });
            }
        }
    }

    fn expand_snippets(&self, text: &str, client: &Client) -> String {
        if self.snippets.is_empty() {
            snippets::expand(text, client.directory())
        } else {
            snippets::expand_with(text, &self.snippets)
        }
    }

    fn write_prompt_context(&self, session_id: &str, context: &str) -> Option<std::path::PathBuf> {
        let base = directories::BaseDirs::new()
            .map(|base| base.config_dir().join("rustchamber").join("context"))
            .unwrap_or_else(|| std::env::temp_dir().join("rustchamber-context"));
        std::fs::create_dir_all(&base).ok()?;
        let safe: String = session_id
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
            .collect();
        let path = base.join(format!("{safe}.md"));
        std::fs::write(&path, context).ok()?;
        Some(path)
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_prompt(
        &mut self,
        client: &Client,
        session_id: &str,
        text: &str,
        files: &[rchamber_api::PromptFile],
        delivery: &str,
        goal_continuation: bool,
    ) {
        let expanded = self.expand_snippets(text, client);
        let active = self.extensions.active();
        let blocks: Vec<String> = active
            .iter()
            .flat_map(|extension| {
                extension.manifest.contributes.blocks.iter().map(|block| {
                    format!(
                        "{}({}): {}",
                        block.name,
                        block.args.join(", "),
                        block.description
                    )
                })
            })
            .collect();
        let instructions: Vec<String> = active
            .into_iter()
            .filter_map(|extension| {
                let text = extension.manifest.contributes.instructions.clone()?;
                Some(format!(
                    "From {}: {}",
                    sanitize_prompt_fragment(&extension.manifest.name),
                    sanitize_prompt_fragment(&text)
                ))
            })
            .collect();
        let mut context = String::new();
        if !blocks.is_empty() || !instructions.is_empty() {
            context.push_str(UI_BLOCK_GUIDANCE);
            if !blocks.is_empty() {
                context.push_str("\nExtension components:\n");
                context.push_str(&blocks.join("\n"));
            }
            if !instructions.is_empty() {
                context.push_str("\n\nExtension instructions:\n");
                context.push_str(&instructions.join("\n\n"));
            }
        }
        let mut files = files.to_vec();
        if !context.trim().is_empty()
            && let Some(path) = self.write_prompt_context(session_id, &context)
            && let Some(file) = PromptFile::from_path(
                &path,
                Some("RustChamber context".into()),
                "text/markdown",
                Some("Context for this turn.".into()),
            )
        {
            files.push(file);
        }
        let text = expanded.as_str();
        match client
            .prompt_full(session_id, text, &files, Some(delivery))
            .await
        {
            Ok(_) => {
                self.active = Some(session_id.to_string());
                self.emit(BackendEvent::PromptQueued {
                    session_id: session_id.to_string(),
                });
                // A queued prompt has not started its turn yet: leave an
                // armed goal armed so the running turn's end cannot trigger
                // the evaluator before the queued message is delivered.
                if goal_continuation || delivery != "queue" {
                    self.goal_prompt_sent(session_id, goal_continuation);
                }
                tokio::time::sleep(Duration::from_millis(140)).await;
                self.refresh_messages(client, session_id).await;
                self.refresh_inbox(client, session_id).await;
            }
            Err(err) => self.error("Could not send message", err),
        }
    }

    async fn activate(&mut self, client: Client, id: String) {
        match client.get_session(&id).await {
            Ok(session) => {
                if let Some(directory) = session.directory().map(str::to_string) {
                    let sessions = self.cached_sessions.entry(directory).or_default();
                    if let Some(existing) = sessions
                        .iter_mut()
                        .find(|existing| existing.id == session.id)
                    {
                        *existing = session.clone();
                    } else {
                        sessions.push(session.clone());
                    }
                }
                self.active = Some(id.clone());
                self.sync_extension_context();
                self.emit(BackendEvent::SessionActivated(Box::new(session)));
            }
            Err(err) => {
                self.error("Could not open session", err);
                return;
            }
        }
        let messages = client.messages_page(&id, 100);
        let permissions = client.pending_permissions(&id);
        let forms = client.pending_forms(&id);
        let diff = client.session_diff(&id);
        let (messages, permissions, forms, diff) =
            tokio::join!(messages, permissions, forms, diff);
        match messages {
            Ok(page) => {
                self.cursors
                    .insert(id.clone(), page.cursor.and_then(|c| c.next));
                self.emit(BackendEvent::Messages {
                    session_id: id.clone(),
                    messages: page.data,
                });
            }
            Err(err) => self.error("Could not load messages", err),
        }
        match permissions {
            Ok(requests) => self.emit(BackendEvent::Permissions {
                session_id: id.clone(),
                requests,
            }),
            Err(err) => self.error("Could not load permissions", err),
        }
        match forms {
            Ok(forms) => self.emit(BackendEvent::Forms {
                session_id: id.clone(),
                forms,
            }),
            Err(err) => self.error("Could not load questions", err),
        }
        match diff {
            Ok(files) => self.emit(BackendEvent::Diff {
                session_id: id.clone(),
                files,
            }),
            Err(err) => self.error("Could not load changes", err),
        }
        self.refresh_inbox(&client, &id).await;
    }

    async fn refresh_session(&mut self, client: &Client, id: &str) {
        match client.get_session(id).await {
            Ok(session) => self.emit(BackendEvent::SessionUpsert(Box::new(session))),
            Err(err) => self.error("Could not reload session", err),
        }
    }

    async fn set_session_metadata_flag(
        &mut self,
        client: &Client,
        id: &str,
        key: &str,
        value: bool,
    ) {
        let mut session = match client.get_session(id).await {
            Ok(session) => session,
            Err(err) => {
                self.error("Could not load session", err);
                return;
            }
        };
        let mut root = match session.metadata.take() {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        let openchamber = root
            .entry("openchamber")
            .or_insert_with(|| Value::Object(Map::new()));
        if !openchamber.is_object() {
            *openchamber = Value::Object(Map::new());
        }
        if let Some(openchamber) = openchamber.as_object_mut() {
            match key {
                "pinned" if value => {
                    openchamber.insert(
                        "pinned".into(),
                        serde_json::json!({ "at": crate::state::now_ms() }),
                    );
                }
                "pinned" => {
                    openchamber.remove("pinned");
                }
                "work" if value => {
                    openchamber.insert(
                        "work".into(),
                        serde_json::json!({
                            "state": "open",
                            "openedAt": crate::state::now_ms(),
                            "openedBy": "user",
                        }),
                    );
                }
                "work" => {
                    openchamber.insert(
                        "work".into(),
                        serde_json::json!({
                            "state": "done",
                            "doneAt": crate::state::now_ms(),
                        }),
                    );
                }
                _ => {
                    openchamber.insert(key.to_string(), Value::Bool(value));
                }
            }
        }
        let metadata = Value::Object(root);
        session.metadata = Some(metadata.clone());
        if let Err(err) = client.update_session_metadata(id, metadata).await {
            self.error("Could not update session", err);
            return;
        }
        match client.get_session(id).await {
            Ok(updated) => self.emit(BackendEvent::SessionMetadataUpdated(Box::new(updated))),
            Err(err) => {
                self.emit(BackendEvent::SessionMetadataUpdated(Box::new(session)));
                self.error("Could not reload session", err);
            }
        }
    }

    async fn reorder_inbox(&mut self, client: &Client, session_id: &str, inbox_ids: &[String]) {
        let current = match client.inbox(session_id).await {
            Ok(items) => items,
            Err(err) => {
                self.error("Could not load queue", err);
                return;
            }
        };
        if current.len() != inbox_ids.len() {
            self.error(
                "Could not reorder queue",
                ApiError::Other("the queue changed while reordering".into()),
            );
            self.refresh_inbox(client, session_id).await;
            return;
        }
        let mut by_id = HashMap::new();
        for item in current {
            let Some(id) = item.get("id").and_then(|value| value.as_str()) else {
                continue;
            };
            if item.get("type").and_then(|value| value.as_str()) != Some("user") {
                self.error(
                    "Could not reorder queue",
                    ApiError::Other("only user messages can be reordered".into()),
                );
                self.refresh_inbox(client, session_id).await;
                return;
            }
            by_id.insert(id.to_string(), item);
        }
        let mut payloads = Vec::new();
        for id in inbox_ids {
            let Some(item) = by_id.get(id) else {
                self.error(
                    "Could not reorder queue",
                    ApiError::Other("the queue changed while reordering".into()),
                );
                self.refresh_inbox(client, session_id).await;
                return;
            };
            let payload = item.get("payload");
            let text = payload
                .and_then(|payload| payload.get("text"))
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string();
            let files = payload
                .and_then(|payload| payload.get("files"))
                .cloned()
                .and_then(|value| {
                    serde_json::from_value::<Vec<rchamber_api::PromptFile>>(value).ok()
                })
                .unwrap_or_default();
            let delivery = item
                .get("delivery")
                .and_then(|value| value.as_str())
                .unwrap_or("queue")
                .to_string();
            payloads.push((text, files, delivery));
        }
        for id in inbox_ids {
            if let Err(err) = client.cancel_inbox(session_id, id).await {
                self.error("Could not reorder queue", err);
                self.refresh_inbox(client, session_id).await;
                return;
            }
        }
        for (text, files, delivery) in payloads {
            let expanded = self.expand_snippets(&text, client);
            if let Err(err) = client
                .prompt_full(session_id, &expanded, &files, Some(&delivery))
                .await
            {
                self.error("Could not restore reordered message", err);
                break;
            }
        }
        self.refresh_inbox(client, session_id).await;
    }

    async fn refresh_inbox(&mut self, client: &Client, session_id: &str) {
        match client.inbox(session_id).await {
            Ok(items) => self.emit(BackendEvent::Inbox {
                session_id: session_id.to_string(),
                items,
            }),
            Err(err) => self.error("Could not load queue", err),
        }
    }

    async fn event(&mut self, raw: RawEvent) {
        if matches!(
            raw.kind.as_str(),
            "provider.updated" | "model.updated" | "agent.updated"
        ) {
            if !self.pending_catalog {
                self.pending_catalog = true;
                self.arm_flush();
            }
            return;
        }
        if let Some(location) = &raw.location
            && !self
                .tracked
                .iter()
                .any(|project| paths_match(&project.directory, &location.directory))
        {
            return;
        }
        let event = live::read(&raw);
        match &event {
            LiveEvent::SessionDeleted { session_id } => self.drop_goal(session_id),
            LiveEvent::InboxDelivered { session_id } => self.on_inbox_delivered(session_id).await,
            LiveEvent::Execution {
                session_id,
                state,
                error,
            } => {
                let message = error.as_ref().map(|error| {
                    if error.message.trim().is_empty() {
                        error.kind.clone()
                    } else {
                        error.message.clone()
                    }
                });
                self.on_execution_event(session_id, state, message.as_deref())
                    .await;
            }
            LiveEvent::PermissionAsked(request) => {
                self.on_permission_asked(&request.session_id, &request.action)
                    .await;
            }
            _ => {}
        }
        match &event {
            LiveEvent::TransportConnected => {
                self.emit(BackendEvent::Connection(Connection::Ready));
                self.schedule_sessions();
                self.schedule_messages();
                // Re-queue any usage syncs that were dropped while offline;
                // already-synced sessions are skipped cheaply on a worker.
                self.schedule_usage_all(false);
            }
            LiveEvent::TransportDisconnected(reason) => {
                self.emit(BackendEvent::Connection(Connection::Reconnecting(
                    reason.clone(),
                )));
            }
            LiveEvent::SessionsDirty => {
                self.schedule_sessions();
            }
            LiveEvent::SessionDeleted { session_id } => {
                self.known_sessions.remove(session_id);
                // Usage roll-up rows are never removed for a deleted session.
                self.pending_usage.remove(session_id);
                self.known_usage.remove(session_id);
                self.schedule_search_removal(session_id);
                self.schedule_sessions();
            }
            LiveEvent::MessagesDirty { session_id } | LiveEvent::InboxDelivered { session_id } => {
                if self.active.as_deref() == Some(session_id.as_str()) {
                    self.schedule_messages();
                    self.schedule_inbox();
                }
            }
            LiveEvent::Execution {
                session_id, state, ..
            } if *state != ExecutionState::Started
                && self.active.as_deref() == Some(session_id.as_str()) =>
            {
                self.schedule_messages();
                self.schedule_inbox();
            }
            _ => {}
        }
        match &event {
            LiveEvent::Execution {
                session_id,
                state,
                error,
            } if *state != ExecutionState::Started => {
                let outcome = match state {
                    ExecutionState::Succeeded => "completed",
                    ExecutionState::Failed => "failed",
                    ExecutionState::Interrupted => "cancelled",
                    ExecutionState::Started => "started",
                };
                self.sync_extension_context();
                self.extensions.broadcast_event(
                    "turn.finished",
                    json!({
                        "session": session_id,
                        "directory": self.config.workspace,
                        "outcome": outcome,
                        "error": error.as_ref().map(|error| error.message.clone()),
                    }),
                );
            }
            LiveEvent::PermissionAsked(request) => {
                self.audit(
                    "agent",
                    "permission",
                    format!("Permission requested for {}", request.action),
                    "asked",
                    json!({
                        "request_id": request.id,
                        "action": request.action,
                        "resources": request.resources.len(),
                        "session": request.session_id,
                    }),
                );
                self.sync_extension_context();
                self.extensions.broadcast_event(
                    "permission.asked",
                    json!({
                        "session": request.session_id,
                        "directory": self.config.workspace,
                        "tool": request.action,
                        "title": request.message,
                    }),
                );
            }
            _ => {}
        }
        if let LiveEvent::Execution {
            session_id, state, ..
        } = &event
            && *state != ExecutionState::Started
        {
            // Turn end: re-index just this session after the flush settles.
            let meta = self.known_sessions.get(session_id).cloned();
            self.pending_search_sessions
                .insert(session_id.clone(), meta);
            self.arm_search_flush(Duration::from_millis(700));
            // Re-read this session for the usage roll-up once the turn settles.
            self.schedule_usage_session(session_id, true);
        }
        self.emit(BackendEvent::Live(event));
    }

    fn schedule_sessions(&mut self) {
        self.pending_sessions = true;
        self.arm_flush();
    }

    fn schedule_messages(&mut self) {
        self.pending_messages = true;
        self.arm_flush();
    }

    fn schedule_inbox(&mut self) {
        self.pending_inbox = true;
        self.arm_flush();
    }

    fn arm_flush(&mut self) {
        self.arm_flush_in(Duration::from_millis(350));
    }

    fn arm_flush_in(&mut self, delay: Duration) {
        let due = Instant::now() + delay;
        self.next_flush = Some(match self.next_flush {
            Some(current) => current.min(due),
            None => due,
        });
    }

    async fn flush(&mut self) {
        self.next_flush = None;
        if self.pending_sessions {
            self.pending_sessions = false;
            if let Some(client) = self.client.clone() {
                self.refresh_sessions(&client).await;
            }
        }
        if self.pending_messages {
            self.pending_messages = false;
            if let (Some(client), Some(active)) = (self.client.clone(), self.active.clone()) {
                self.refresh_messages(&client, &active).await;
            }
        }
        if self.pending_inbox {
            self.pending_inbox = false;
            if let (Some(client), Some(active)) = (self.client.clone(), self.active.clone()) {
                self.refresh_inbox(&client, &active).await;
            }
        }
        if self.pending_catalog {
            self.pending_catalog = false;
            if let Some(client) = self.client.clone() {
                self.refresh_catalog(&client).await;
            }
        }
        if self.pending_mcp {
            self.pending_mcp = false;
            if let Some(client) = self.client.clone() {
                self.mcp_attempts += 1;
                let settled = self.refresh_mcp(&client).await;
                if !settled && self.mcp_attempts < MCP_SETTLE_ATTEMPTS {
                    self.pending_mcp = true;
                    self.arm_flush_in(MCP_SETTLE_DELAY);
                }
            }
        }
    }

    async fn refresh_sessions(&mut self, client: &Client) {
        if self.config.ssh.is_some() {
            let request = client.clone();
            let result = with_retry(|| {
                let client = request.clone();
                async move { client.list_sessions(200).await }
            })
            .await;
            match result {
                Ok(sessions) => {
                    self.remember_and_schedule_sessions(&sessions);
                    self.emit(BackendEvent::Sessions(sessions));
                }
                Err(err) => {
                    let directory = self.ssh_directory.clone().unwrap_or_else(|| ".".into());
                    self.error(
                        "Could not refresh remote sessions",
                        remote_error(&directory, err),
                    )
                }
            }
            return;
        }
        if self.tracked.is_empty() {
            self.cached_sessions.clear();
            self.emit(BackendEvent::Sessions(Vec::new()));
            return;
        }
        let mut failures = 0usize;
        for project in self.tracked.clone() {
            let request = client.clone();
            let directory = project.directory.clone();
            let result = with_retry(|| {
                let client = request.clone();
                let directory = directory.clone();
                async move {
                    client
                        .list_sessions_directory(&directory, SESSIONS_PER_PROJECT)
                        .await
                }
            })
            .await;
            match result {
                Ok(page) => {
                    self.cached_sessions
                        .insert(project.directory.clone(), page.data);
                }
                Err(_) => failures += 1,
            }
        }
        let mut sessions = Vec::new();
        let mut seen = HashSet::new();
        for project in &self.tracked {
            let Some(cached) = self.cached_sessions.get(&project.directory) else {
                continue;
            };
            for session in cached {
                if session.time.created + 1_000.0 < project.since {
                    continue;
                }
                if seen.insert(session.id.clone()) {
                    sessions.push(session.clone());
                }
            }
        }
        if failures > 0 {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Warning,
                message: format!("Could not refresh {failures} project(s)"),
            });
        }
        self.remember_and_schedule_sessions(&sessions);
        self.emit(BackendEvent::Sessions(sessions));
    }

    async fn load_catalog(&mut self, client: &Client) {
        let deadline = Instant::now() + CATALOG_SETTLE_TIMEOUT;
        loop {
            let (models, providers, agents) = fetch_catalog(client).await;
            let has_models = matches!(&models, Ok(list) if !list.is_empty());
            let has_providers = matches!(&providers, Ok(list) if !list.is_empty());
            let has_agents = matches!(&agents, Ok(list) if !list.is_empty());
            if (has_models && has_providers && has_agents) || Instant::now() >= deadline {
                match models {
                    Ok(models) => {
                        self.models = models.clone();
                        self.emit(BackendEvent::Models(models));
                    }
                    Err(err) => self.error("Could not load models", err),
                }
                match providers {
                    Ok(providers) => self.emit(BackendEvent::Providers(providers)),
                    Err(err) => self.error("Could not load providers", err),
                }
                match agents {
                    Ok(agents) => self.emit(BackendEvent::Agents(agents)),
                    Err(err) => self.error("Could not load agents", err),
                }
                return;
            }
            // OpenCode 2 boots its per-directory provider and agent registries
            // lazily. The first catalog requests for a directory can come back
            // empty before the registry finishes loading, so poll until it
            // reports models, providers, and agents instead of leaving the
            // composer without models or the agent picker without Build/Plan.
            tokio::time::sleep(CATALOG_POLL_INTERVAL).await;
        }
    }

    async fn refresh_catalog(&mut self, client: &Client) {
        let (models, providers, agents) = fetch_catalog(client).await;
        match models {
            Ok(models) => {
                self.models = models.clone();
                self.emit(BackendEvent::Models(models));
            }
            Err(err) => self.error("Could not load models", err),
        }
        match providers {
            Ok(providers) => self.emit(BackendEvent::Providers(providers)),
            Err(err) => self.error("Could not load providers", err),
        }
        match agents {
            Ok(agents) => self.emit(BackendEvent::Agents(agents)),
            Err(err) => self.error("Could not load agents", err),
        }
    }

    async fn load_mcp(&mut self, client: &Client) {
        self.mcp_attempts = 0;
        if !self.refresh_mcp(client).await {
            self.pending_mcp = true;
            self.arm_flush_in(MCP_SETTLE_DELAY);
        }
    }

    async fn refresh_mcp(&mut self, client: &Client) -> bool {
        let result = with_retry(|| {
            let client = client.clone();
            async move { client.mcp_servers().await }
        })
        .await;
        match result {
            Ok(servers) => {
                let settled =
                    !servers.is_empty() && servers.iter().all(|server| server.is_connected());
                self.emit(BackendEvent::Mcp(servers));
                settled
            }
            Err(ApiError::Status { status: 404, .. }) => true,
            Err(err) => {
                tracing::warn!("Could not load MCP servers: {err}");
                false
            }
        }
    }

    async fn refresh_messages(&mut self, client: &Client, session_id: &str) {
        let result = with_retry(|| {
            let client = client.clone();
            let session_id = session_id.to_string();
            async move { client.messages_page(&session_id, 100).await }
        })
        .await;
        match result {
            Ok(page) => {
                self.cursors
                    .insert(session_id.to_string(), page.cursor.and_then(|c| c.next));
                self.emit(BackendEvent::Messages {
                    session_id: session_id.to_string(),
                    messages: page.data,
                });
            }
            Err(err) => self.error("Could not refresh messages", err),
        }
    }

    fn connection_policy_error(&self, kind: ConnectionKind) -> Option<&'static str> {
        match kind {
            ConnectionKind::Endpoint if !self.policy.network_allowed() => Some(
                "Remote server connections are disabled by managed policy (allow_network is false).",
            ),
            ConnectionKind::Ssh if !self.policy.network_allowed() => Some(
                "SSH server connections are disabled by managed policy (allow_network is false).",
            ),
            ConnectionKind::Ssh if !self.policy.ssh_allowed() => {
                Some("SSH server connections are disabled by managed policy (allow_ssh is false).")
            }
            _ => None,
        }
    }

    fn handle_save_connection(&mut self, draft: ConnectionDraft, activate: bool) -> Control {
        if let Some(reason) = self.connection_policy_error(draft.kind) {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Error,
                message: reason.to_string(),
            });
            return Control::Continue;
        }
        if let Err(message) = validate_connection_draft(&draft) {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Error,
                message,
            });
            return Control::Continue;
        }
        self.connections = ConnectionsStore::load();
        self.connection_secrets = ConnectionSecrets::load();
        if let Some(id) = draft.id.as_deref()
            && self.connections.find(id).is_none()
        {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Error,
                message: "That server connection no longer exists.".into(),
            });
            return Control::Continue;
        }
        let active = self.connections.active_id().map(str::to_string);
        let previous = draft
            .id
            .as_deref()
            .and_then(|id| self.connections.find(id).cloned());
        let id = self
            .connections
            .upsert(draft.clone(), crate::state::now_ms());
        let keychain = crate::vault::keychain_store();
        let outcome = apply_connection_save(
            &mut self.connections,
            &mut self.connection_secrets,
            keychain,
            previous.as_ref(),
            &id,
        );
        let report = &outcome.report;
        if !self.save_connections() {
            self.connections = ConnectionsStore::load();
            self.connection_secrets = ConnectionSecrets::load();
            self.emit_connections();
            return Control::Continue;
        }
        if !self.save_connection_secrets() {
            tracing::warn!(connection = %id, "connection saved but secret references were not");
        }
        if activate {
            self.connections
                .set_active(Some(id.clone()), crate::state::now_ms());
            self.save_connections();
        }
        self.emit_connections();
        let (saved_name, saved_kind) = self
            .connections
            .find(&id)
            .map(|connection| {
                (
                    connection.display_name(),
                    if connection.is_ssh() {
                        "ssh"
                    } else {
                        "endpoint"
                    },
                )
            })
            .unwrap_or_else(|| (draft.name.clone(), "endpoint"));
        let password_cleared = outcome.target_changed
            && self.connections.find(&id).is_some_and(|connection| {
                !connection.is_ssh()
                    && connection.password.is_none()
                    && self.connection_secrets.find(&id).is_none()
            });
        self.audit(
            "user",
            "connection",
            format!("Saved server connection \"{saved_name}\""),
            "saved",
            json!({
                "connection": id,
                "kind": saved_kind,
                "target_changed": outcome.target_changed,
                "invalidated_account": outcome.invalidated_account,
                "passwords_moved_to_keychain": report.migrated,
                "passwords_kept_inline": report.kept_inline,
            }),
        );
        if report.kept_inline > 0 {
            let reason = report
                .reason
                .clone()
                .unwrap_or_else(|| "the OS keychain is unavailable".into());
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Warning,
                message: format!(
                    "Server connection saved. The password stays in plaintext because {reason}."
                ),
            });
        } else if password_cleared {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Warning,
                message: "Server connection saved. The endpoint changed, so the saved password was cleared; enter it again.".into(),
            });
        } else {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Success,
                message: "Server connection saved.".into(),
            });
        }
        let editing_active = active.as_deref() == Some(id.as_str()) || activate;
        if editing_active && let Some(connection) = self.connections.find(&id).cloned() {
            self.use_connection(&connection);
            self.connections
                .set_active(Some(id), crate::state::now_ms());
            self.save_connections();
            self.emit_connections();
            return Control::Reconnect;
        }
        Control::Continue
    }

    async fn probe_draft(&self, draft: &ConnectionDraft) -> ProbeStatus {
        let value = draft.value.trim();
        if value.is_empty() {
            return ProbeStatus::Unreachable {
                reason: "Enter a server address.".into(),
            };
        }
        match draft.kind {
            ConnectionKind::Endpoint => {
                let password = draft
                    .password
                    .clone()
                    .filter(|password| !password.trim().is_empty())
                    .or_else(|| {
                        draft.id.as_deref().and_then(|id| {
                            self.connections.find(id).and_then(|connection| {
                                resolve_connection_password(
                                    connection,
                                    &self.connection_secrets,
                                    crate::vault::keychain_store(),
                                )
                            })
                        })
                    })
                    .filter(|password| !password.trim().is_empty());
                rchamber_api::probe(value, password.as_deref(), Duration::from_secs(6)).await
            }
            ConnectionKind::Ssh => {
                if let Err(error) = rchamber_api::parse_target(value) {
                    return ProbeStatus::Unreachable {
                        reason: error.to_string(),
                    };
                }
                let directory = if draft.remote_directory.trim().is_empty() {
                    ".".to_string()
                } else {
                    draft.remote_directory.trim().to_string()
                };
                let started = Instant::now();
                match rchamber_api::ssh::launch(rchamber_api::SshLaunchOptions {
                    target: value.to_string(),
                    directory: Some(directory),
                })
                .await
                {
                    Ok(handle) => {
                        let version = handle.info.version.clone();
                        let latency_ms =
                            started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                        drop(handle);
                        ProbeStatus::for_version(&version, latency_ms)
                    }
                    Err(error) => ProbeStatus::Unreachable {
                        reason: error.to_string(),
                    },
                }
            }
        }
    }

    fn use_connection(&mut self, connection: &SavedConnection) {
        match connection.kind {
            ConnectionKind::Ssh => {
                self.config.ssh = Some(connection.ssh.clone());
                self.config.endpoint = None;
                self.config.password = None;
                self.ssh_directory = Some(if connection.remote_directory.trim().is_empty() {
                    ".".to_string()
                } else {
                    connection.remote_directory.clone()
                });
            }
            ConnectionKind::Endpoint => {
                self.config.ssh = None;
                self.config.endpoint = Some(connection.endpoint.clone());
                self.config.password = resolve_connection_password(
                    connection,
                    &self.connection_secrets,
                    crate::vault::keychain_store(),
                );
                self.ssh_directory = None;
            }
        }
    }

    fn emit_connections(&self) {
        self.emit(BackendEvent::Connections {
            connections: self.connections.catalog(),
            active: self.connections.active_id().map(str::to_string),
        });
    }

    fn save_connections(&self) -> bool {
        if !self.connections.save() {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Error,
                message: "Could not save server connections.".into(),
            });
            return false;
        }
        true
    }

    fn save_connection_secrets(&self) -> bool {
        if !self.connection_secrets.save() {
            self.emit(BackendEvent::Toast {
                kind: ToastKind::Error,
                message: "Could not save connection secret references.".into(),
            });
            return false;
        }
        true
    }

    /// Append one audit record when audit logging is enabled. Failures are
    /// logged and never stop the action that triggered them.
    fn audit(
        &self,
        actor: &str,
        kind: &str,
        summary: impl Into<String>,
        decision: &str,
        details: serde_json::Value,
    ) {
        if !self.audit_enabled {
            return;
        }
        let Some(log) = &self.audit else {
            return;
        };
        let summary = redact_text(&summary.into());
        let entry = AuditEntry::new(kind, actor, summary, decision)
            .project(self.active_project_path.clone().unwrap_or_default())
            .session(self.active.clone().unwrap_or_default())
            .details(details);
        if let Err(error) = log.append(entry) {
            tracing::warn!(%error, "could not append audit record");
        }
    }

    fn extension_name(&self, id: &str) -> String {
        self.extensions.extension_name(id)
    }

    fn project_label(&self) -> String {
        match &self.active_project_path {
            Some(project) => project.clone(),
            None => "no project open".to_string(),
        }
    }

    /// Update the active project scope key (full project id) and the directory
    /// shown to the user. Switching projects also updates extension gating.
    fn set_active_project_context(&mut self, id: Option<String>, directory: Option<String>) {
        let changed = apply_active_project(
            &mut self.active_project,
            &mut self.active_project_path,
            &mut self.extensions,
            id,
            directory,
        );
        if changed {
            self.sync_extension_context();
            self.emit_project_trust();
        }
    }

    /// Map an approval/denial `project` argument back to the grant scope key.
    /// Accepts either the scope key (full project id) or the display directory
    /// of the active project, so older UI code sending the prompt's displayed
    /// path still targets the right policy bucket.
    fn resolve_project_scope(&self, project: &str) -> String {
        resolve_project_scope_for(
            self.active_project.as_deref(),
            self.active_project_path.as_deref(),
            project,
        )
    }

    fn project_display_for(&self, scope_key: &str) -> String {
        project_display_for_scope(
            self.active_project.as_deref(),
            self.active_project_path.as_deref(),
            scope_key,
        )
    }

    /// Ask the user for one capability the extension needs in the active
    /// project. Repeated calls while a prompt is already pending reuse it.
    fn request_capability(&mut self, extension_id: &str, capability: &str) -> u64 {
        let capability = rchamber_trust::canonical_capability(capability);
        let capability = capability.as_str();
        let project_scope = self.active_project.clone().unwrap_or_default();
        let project_display = self.active_project_path.clone().unwrap_or_default();
        let key = (
            extension_id.to_string(),
            capability.to_string(),
            project_scope.clone(),
        );
        if let Some(request_id) = self.pending_capability.get(&key) {
            return *request_id;
        }
        let request_id = self.next_capability_request;
        self.next_capability_request = self.next_capability_request.wrapping_add(1).max(1);
        self.pending_capability.insert(key, request_id);
        let name = self.extension_name(extension_id);
        let label = rchamber_ext::capability_label(capability);
        self.audit(
            "agent",
            "capability_request",
            format!(
                "{name} asked for permission to {} in {}",
                label.to_lowercase(),
                self.project_label()
            ),
            "prompted",
            json!({
                "extension": extension_id,
                "capability": capability,
                "label": label,
                "project": if project_display.is_empty() { serde_json::Value::Null } else { json!(project_display) },
                "project_id": if project_scope.is_empty() { serde_json::Value::Null } else { json!(project_scope) },
                "request_id": request_id,
            }),
        );
        self.emit(BackendEvent::CapabilityRequest {
            extension_id: extension_id.to_string(),
            capability: capability.to_string(),
            project: project_display,
            project_id: project_scope,
            request_id,
        });
        request_id
    }

    /// Enforce project-aware capability policy for a host call before it runs.
    fn gate_host_call(&mut self, extension_id: &str, call: &HostCall) -> Result<(), String> {
        validate_host_call(call)?;
        let Some((capability, summary, details, audited)) = host_call_gate(call)? else {
            return Ok(());
        };
        if self.extensions.capability(extension_id, &capability) {
            if audited {
                let name = self.extension_name(extension_id);
                self.audit(
                    "agent",
                    "host_call",
                    format!("{name}: {summary}"),
                    "allowed",
                    details,
                );
            }
            return Ok(());
        }
        self.request_capability(extension_id, &capability);
        Err(format!(
            "capability \"{capability}\" is not approved for this project yet"
        ))
    }

    /// Enforce project-aware capability policy for an extension effect.
    fn gate_effect(
        &mut self,
        extension_id: &str,
        capability: &str,
        action: &str,
        details: serde_json::Value,
    ) -> bool {
        if self.extensions.capability(extension_id, capability) {
            let name = self.extension_name(extension_id);
            self.audit(
                "agent",
                "extension_effect",
                format!("{name}: {action}"),
                "allowed",
                details,
            );
            return true;
        }
        self.request_capability(extension_id, capability);
        false
    }

    fn emit(&self, event: BackendEvent) {
        tracing::debug!(target: "rchamber::event", kind = event_kind(&event), "emit");
        let _ = self.tx.send(event);
        (self.wake)();
    }

    fn error(&self, context: &str, error: ApiError) {
        let message = format!("{context}: {error}");
        tracing::warn!("{message}");
        self.emit(BackendEvent::Toast {
            kind: ToastKind::Error,
            message,
        });
    }
}

async fn draft_commit_message(
    client: &Client,
    workspace: &str,
    model: rchamber_api::models::ModelRef,
) -> Result<(crate::commit_message::CommitDraft, bool), String> {
    let Some(root) = rchamber_git::discover(Path::new(workspace)) else {
        return Err("This workspace is not a Git repository.".into());
    };
    let diff = tokio::task::spawn_blocking(move || {
        rchamber_git::staged_diff_bounded(&root, crate::commit_message::MAX_STAGED_DIFF_BYTES)
    })
    .await
    .map_err(|error| format!("Could not read the staged diff: {error}"))?
    .map_err(|error| error.to_string())?;
    if diff.text.trim().is_empty() {
        return Err("There are no staged changes to describe.".into());
    }
    let prompt =
        crate::commit_message::build_commit_prompt(&diff.text, diff.truncated, &diff.files);
    let request = crate::oneshot::OneshotRequest::new(workspace, prompt)
        .with_model(Some(model))
        .with_timeout(Duration::from_secs(45));
    let reply = crate::oneshot::complete_once(client, &request).await?;
    let draft = crate::commit_message::parse_commit_draft(&reply)?;
    Ok((draft, diff.truncated))
}

fn github_token() -> Result<String, String> {
    crate::github::load_pat(crate::vault::keychain_store())?
        .ok_or_else(|| "No GitHub token is saved. Add one in Settings ΓåÆ Git.".to_string())
}

async fn github_with_token<F, Fut, T>(call: F) -> Result<T, String>
where
    F: FnOnce(crate::github::GitHubClient<crate::github::ReqwestTransport>) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let token = github_token()?;
    let client = crate::github::GitHubClient::new(crate::github::ReqwestTransport::new(), token);
    call(client).await
}

fn github_repo_for(
    workspace: &str,
) -> Result<(PathBuf, crate::github::GitHubRepo, String), String> {
    let root = rchamber_git::discover(Path::new(workspace))
        .ok_or_else(|| "This workspace is not a Git repository.".to_string())?;
    let remotes = rchamber_git::remotes(&root).map_err(|error| error.to_string())?;
    let chosen = remotes
        .iter()
        .find(|remote| {
            remote.name == "origin" && crate::github::parse_github_remote(&remote.url).is_some()
        })
        .or_else(|| {
            remotes
                .iter()
                .find(|remote| crate::github::parse_github_remote(&remote.url).is_some())
        });
    let Some(remote) = chosen else {
        return Err(
            "Pull requests are only available for GitHub remotes. Add a GitHub remote (for example https://github.com/owner/repo.git) to use this card."
                .into(),
        );
    };
    let repo = crate::github::parse_github_remote(&remote.url)
        .ok_or_else(|| "The GitHub remote URL could not be read.".to_string())?;
    Ok((root, repo, remote.name.clone()))
}

async fn refresh_github_pr(
    workspace: &str,
    branch: &str,
) -> Result<Option<crate::github::PullStatus>, String> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err("Check out a branch to look up its pull request.".into());
    }
    let (_, repo, _) = github_repo_for(workspace)?;
    let token = github_token()?;
    let client = crate::github::GitHubClient::new(crate::github::ReqwestTransport::new(), token);
    client
        .pull_for_branch(&repo, branch)
        .await
        .map_err(|error| error.message)
}

async fn create_github_pr(
    workspace: &str,
    branch: &str,
    title: String,
    body: String,
    base: String,
    draft: bool,
    push_first: bool,
) -> Result<crate::github::PullStatus, String> {
    let (root, repo, remote) = github_repo_for(workspace)?;
    let request = crate::github::CreatePullRequest {
        title,
        body,
        head: branch.to_string(),
        base,
        draft,
    };
    request.validate()?;
    if push_first {
        let root_for_push = root.clone();
        let remote_for_push = remote.clone();
        let branch_for_push = branch.to_string();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let repo_key = root_for_push.to_string_lossy().to_string();
            let journal = rchamber_git::JournalStore::open_default().map_err(|error| {
                format!("Could not record the push in the Git journal: {error}")
            })?;
            let id = journal
                .begin(&repo_key, Some(&remote_for_push), &branch_for_push, "push")
                .map_err(|error| {
                    format!("Could not record the push in the Git journal: {error}")
                })?;
            let outcome = rchamber_git::push_remote_branch(
                &root_for_push,
                &remote_for_push,
                &branch_for_push,
                true,
            );
            match &outcome {
                Ok(()) => {
                    let _ = journal.finish(
                        id,
                        rchamber_git::JournalStatus::Ok,
                        Some("Pushed before creating the pull request"),
                    );
                }
                Err(error) => {
                    let _ = journal.finish(
                        id,
                        rchamber_git::JournalStatus::Failed,
                        Some(&error.to_string()),
                    );
                }
            }
            outcome.map_err(|error| format!("Could not push {branch_for_push}: {error}"))
        })
        .await
        .map_err(|error| format!("The push could not run: {error}"))??;
    }
    let token = github_token()?;
    let client = crate::github::GitHubClient::new(crate::github::ReqwestTransport::new(), token);
    client
        .create_pull(&repo, &request)
        .await
        .map_err(|error| error.message)
}

fn worktree_list_event(repo: &str, request_id: u64) -> BackendEvent {
    let result = (|| -> Result<crate::worktree::WorktreeListing, String> {
        let root = rchamber_git::discover(Path::new(repo)).ok_or_else(|| {
            "Worktrees are only available in local Git repositories on this machine.".to_string()
        })?;
        let checkouts = rchamber_git::list(&root).map_err(|error| error.to_string())?;
        let branches = rchamber_git::local_branches(&root).map_err(|error| error.to_string())?;
        let status = rchamber_git::status(&root).map_err(|error| error.to_string())?;
        let head_sha = rchamber_git::head_sha(&root).ok();
        Ok(crate::worktree::WorktreeListing {
            root: root.to_string_lossy().to_string(),
            checkouts,
            branches,
            current_branch: status.branch,
            head_sha,
        })
    })();
    BackendEvent::WorktreesLoaded {
        repo: repo.to_string(),
        request_id,
        result,
    }
}

fn worktree_create(
    repo: &str,
    name: &str,
    root: Option<&str>,
    branch: &str,
    existing_branch: bool,
    base: Option<&str>,
    move_from: Option<&str>,
) -> Result<crate::worktree::WorktreeCreatedInfo, String> {
    if let Some(source) = move_from.map(str::trim).filter(|source| !source.is_empty()) {
        let summary =
            rchamber_git::dirty_summary(Path::new(source)).map_err(|error| error.to_string())?;
        if summary.is_dirty() {
            return Err(format!(
                "This repository has {} uncommitted change{}. Commit or stash them before moving a session into a worktree.",
                summary.count,
                if summary.count == 1 { "" } else { "s" }
            ));
        }
    }
    let root_path = root.map(PathBuf::from);
    let plan = rchamber_git::plan_add(
        Path::new(repo),
        name,
        branch,
        existing_branch,
        base,
        root_path.as_deref(),
        &[],
    )?;
    let path = plan.path.clone();
    rchamber_git::add(Path::new(repo), &plan).map_err(|error| error.to_string())?;
    let head = rchamber_git::head_sha(&path).ok();
    Ok(crate::worktree::WorktreeCreatedInfo {
        path: path.to_string_lossy().to_string(),
        branch: plan.branch,
        head,
    })
}

fn worktree_archive(
    repo: &str,
    path: &str,
    force: bool,
) -> Result<crate::worktree::WorktreeArchiveInfo, String> {
    let target = Path::new(path);
    let summary = if target.exists() {
        rchamber_git::dirty_summary(target).ok()
    } else {
        None
    };
    let head_sha = if target.exists() {
        rchamber_git::head_sha(target).ok()
    } else {
        None
    };
    let dirty_count = summary.as_ref().map(|summary| summary.count).unwrap_or(0);
    rchamber_git::remove(Path::new(repo), target, force)?;
    Ok(crate::worktree::WorktreeArchiveInfo {
        path: path.to_string(),
        head_sha,
        dirty_count,
        removed: true,
    })
}

fn worktree_check(path: &str) -> Result<crate::worktree::WorktreeCheckInfo, String> {
    let target = Path::new(path);
    if !target.exists() {
        return Err("The worktree folder no longer exists on disk.".into());
    }
    let summary = rchamber_git::dirty_summary(target).map_err(|error| error.to_string())?;
    Ok(crate::worktree::WorktreeCheckInfo {
        dirty: summary.is_dirty(),
        count: summary.count,
        branch: summary.branch,
        head: rchamber_git::head_sha(target).ok(),
    })
}

fn git_load_events(workspace: &str, request_id: u64) -> Vec<BackendEvent> {
    match rchamber_git::discover(Path::new(workspace)) {
        None => vec![BackendEvent::GitLoaded {
            workspace: workspace.to_string(),
            request_id,
            root: None,
            snapshot: Ok(rchamber_git::GitSnapshot {
                status: rchamber_git::Status::default(),
                unstaged: rchamber_git::DiffResult::default(),
                staged: rchamber_git::DiffResult::default(),
            }),
        }],
        Some(root) => match rchamber_git::load_snapshot(&root) {
            Ok(snapshot) => vec![BackendEvent::GitLoaded {
                workspace: workspace.to_string(),
                request_id,
                root: Some(root.to_string_lossy().to_string()),
                snapshot: Ok(snapshot),
            }],
            Err(error) => vec![BackendEvent::GitLoaded {
                workspace: workspace.to_string(),
                request_id,
                root: None,
                snapshot: Err(error.to_string()),
            }],
        },
    }
}

fn native_diffs_to_sources<'a>(
    diffs: impl Iterator<Item = &'a rchamber_git::NativeFileDiff>,
) -> Vec<walkthrough::SourceFile> {
    diffs
        .map(|diff| walkthrough::SourceFile {
            path: diff.file.clone(),
            patch: diff.patch.clone(),
            binary: diff.binary,
        })
        .collect()
}

/// Reads the native diff for a working-tree or branch walkthrough scope.
fn walkthrough_native_sources(
    workspace: &str,
    source: &walkthrough::WalkthroughSource,
) -> Result<Vec<walkthrough::SourceFile>, walkthrough::WalkthroughError> {
    let unavailable = |message: String, remedy: &str| walkthrough::WalkthroughError::Unavailable {
        message,
        remedy: remedy.to_string(),
    };
    let root = rchamber_git::discover(Path::new(workspace)).ok_or_else(|| {
        unavailable(
            "No local Git repository was found for this workspace.".into(),
            "Working-tree and branch walkthroughs need a local Git checkout. Use the Last turn scope for server diffs, or open a local project.",
        )
    })?;
    match source {
        walkthrough::WalkthroughSource::WorkingTree => {
            let snapshot = rchamber_git::load_snapshot(&root).map_err(|error| {
                unavailable(
                    format!("The working tree diff could not be read: {error}"),
                    "Check the Git panel for errors, then try again.",
                )
            })?;
            Ok(native_diffs_to_sources(
                snapshot
                    .staged
                    .files
                    .iter()
                    .chain(snapshot.unstaged.files.iter()),
            ))
        }
        walkthrough::WalkthroughSource::Branch { base } => {
            let diff = rchamber_git::branch_diff(&root, base).map_err(|error| {
                unavailable(
                    format!("The branch diff could not be read: {error}"),
                    "Pick a valid base branch in the Changes view, then try again.",
                )
            })?;
            Ok(native_diffs_to_sources(diff.files.iter()))
        }
        walkthrough::WalkthroughSource::Session { .. } => Ok(Vec::new()),
    }
}

/// Runs one explicit walkthrough generation off the backend actor loop.
async fn run_walkthrough_generate(
    client: Option<Client>,
    workspace: String,
    source: walkthrough::WalkthroughSource,
    model: rchamber_api::models::ModelRef,
    language: String,
    cancel: Arc<AtomicBool>,
) -> Result<walkthrough::WalkthroughPayload, walkthrough::WalkthroughError> {
    let cancelled = |cancel: &Arc<AtomicBool>| cancel.load(Ordering::SeqCst);
    if cancelled(&cancel) {
        return Err(walkthrough::WalkthroughError::Cancelled);
    }
    let files = match &source {
        walkthrough::WalkthroughSource::Session { session_id, paths } => {
            let Some(client) = client.as_ref() else {
                return Err(walkthrough::WalkthroughError::Unavailable {
                    message: "RustChamber is not connected to a server.".into(),
                    remedy: "Reconnect to the server, then generate again.".into(),
                });
            };
            let diffs = client.session_diff(session_id).await.map_err(|error| {
                walkthrough::WalkthroughError::Unavailable {
                    message: format!("The session diff could not be read: {error}"),
                    remedy: "Reload the Changes view, then try again.".into(),
                }
            })?;
            diffs
                .into_iter()
                .filter(|file| paths.is_empty() || paths.iter().any(|path| path == &file.file))
                .map(|file| walkthrough::SourceFile {
                    path: file.file,
                    patch: file.patch,
                    binary: false,
                })
                .collect::<Vec<_>>()
        }
        other => {
            let workspace = workspace.clone();
            let other = other.clone();
            tokio::task::spawn_blocking(move || walkthrough_native_sources(&workspace, &other))
                .await
                .unwrap_or_else(|error| {
                    Err(walkthrough::WalkthroughError::Unavailable {
                        message: format!("The diff task failed: {error}"),
                        remedy: "Try again.".into(),
                    })
                })?
        }
    };
    if cancelled(&cancel) {
        return Err(walkthrough::WalkthroughError::Cancelled);
    }
    let prompt = walkthrough::build_prompt(&files, &language)?;
    let content_hash = walkthrough::content_hash(&files);
    let target = source.target();
    let model_key = model.key();
    let Some(client) = client else {
        return Err(walkthrough::WalkthroughError::Unavailable {
            message: "RustChamber is not connected to a server, so it cannot call a model.".into(),
            remedy: "Reconnect to the server, then generate again.".into(),
        });
    };
    let request = crate::oneshot::OneshotRequest::new(workspace, prompt.text.clone())
        .with_model(Some(model))
        .with_timeout(walkthrough::DEFAULT_TIMEOUT);
    let reply = crate::oneshot::complete_once(&client, &request)
        .await
        .map_err(walkthrough::WalkthroughError::Model)?;
    if cancelled(&cancel) {
        return Err(walkthrough::WalkthroughError::Cancelled);
    }
    let parsed = walkthrough::parse_reply(&reply, &prompt.index)
        .map_err(walkthrough::WalkthroughError::InvalidOutput)?;
    let entry = walkthrough::StoredWalkthrough {
        version: walkthrough::WALKTHROUGH_VERSION,
        target: target.clone(),
        model: model_key.clone(),
        language: language.clone(),
        content_hash: content_hash.clone(),
        generated_at: crate::now_ms() as i64,
        walkthrough: parsed,
    };
    walkthrough::save_cached(&entry).map_err(walkthrough::WalkthroughError::Store)?;
    Ok(walkthrough::WalkthroughPayload {
        entry: Some(entry),
        generated: true,
        target,
        model: model_key,
        language,
        content_hash,
    })
}

fn resolve_action_path(root: &Path, path: &str) -> Result<String, rchamber_git::GitError> {
    // Canonical containment, symlink/junction rejection and absolute-to-relative
    // conversion are shared with the git crate's mutating file operations.
    rchamber_git::resolve_repo_path(root, path)
}

fn git_apply_events(
    workspace: &str,
    request_id: u64,
    file: &str,
    operation: GitAppliedOp,
    run: impl FnOnce(&Path) -> Result<(), rchamber_git::GitError>,
) -> Vec<BackendEvent> {
    let root = rchamber_git::discover(Path::new(workspace));
    let outcome = match root.as_deref() {
        Some(root) => run(root).map_err(|error| error.to_string()),
        None => Err("This workspace is not a Git repository".to_string()),
    };
    let snapshot = root
        .as_deref()
        .and_then(|root| rchamber_git::load_snapshot(root).ok());
    let reload_failed = outcome.is_ok() && snapshot.is_none();
    let mut events = vec![BackendEvent::GitApplied {
        workspace: workspace.to_string(),
        request_id,
        file: file.to_string(),
        operation,
        error: outcome.err(),
        snapshot,
    }];
    if reload_failed {
        events.push(BackendEvent::Toast {
            kind: ToastKind::Warning,
            message: "The change was applied, but the changes list could not be reloaded.".into(),
        });
    }
    events
}

fn git_file_events(
    workspace: &str,
    request_id: u64,
    paths: &[String],
    operation: GitFileOp,
) -> Vec<BackendEvent> {
    let label = if paths.len() == 1 {
        paths[0].clone()
    } else {
        format!("{} files", paths.len())
    };
    git_apply_events(
        workspace,
        request_id,
        &label,
        GitAppliedOp::File(operation),
        |root| {
            for path in paths {
                // Server diffs can carry absolute worktree paths; convert them
                // back to repository-relative form and reject anything outside.
                let target = resolve_action_path(root, path)?;
                match operation {
                    GitFileOp::Stage => rchamber_git::stage(root, &target)?,
                    GitFileOp::Unstage => rchamber_git::unstage(root, &target)?,
                    GitFileOp::Discard => rchamber_git::discard(root, &target, false)?,
                }
            }
            Ok(())
        },
    )
}

fn git_branch_events(workspace: &str, request_id: u64, base: Option<&str>) -> Vec<BackendEvent> {
    let Some(root) = rchamber_git::discover(Path::new(workspace)) else {
        return vec![BackendEvent::GitBranchLoaded {
            workspace: workspace.to_string(),
            request_id,
            upstream: None,
            merge_base: None,
            branches: Vec::new(),
            base: None,
            label: None,
            files: Vec::new(),
            truncated: false,
            error: Some(
                "Branch comparison is only available in local Git repositories on this machine."
                    .into(),
            ),
        }];
    };
    let info = match rchamber_git::branch_base_info(&root) {
        Ok(info) => info,
        Err(error) => {
            return vec![BackendEvent::GitBranchLoaded {
                workspace: workspace.to_string(),
                request_id,
                upstream: None,
                merge_base: None,
                branches: Vec::new(),
                base: None,
                label: None,
                files: Vec::new(),
                truncated: false,
                error: Some(error.to_string()),
            }];
        }
    };
    let requested = base.map(str::trim).filter(|value| !value.is_empty());
    let (effective, label) = match requested {
        Some(picked) => (Some(picked.to_string()), Some(picked.to_string())),
        None => match (&info.merge_base, &info.upstream) {
            (Some(merge_base), upstream) => (
                Some(merge_base.clone()),
                Some(upstream.clone().unwrap_or_else(|| merge_base.clone())),
            ),
            (None, Some(upstream)) => (Some(upstream.clone()), Some(upstream.clone())),
            (None, None) => (None, None),
        },
    };
    let mut files = Vec::new();
    let mut truncated = false;
    let mut error = None;
    if let Some(effective) = effective.as_deref() {
        match rchamber_git::branch_diff(&root, effective) {
            Ok(diff) => {
                files = diff.files;
                truncated = diff.truncated;
            }
            Err(failure) => error = Some(failure.to_string()),
        }
    }
    vec![BackendEvent::GitBranchLoaded {
        workspace: workspace.to_string(),
        request_id,
        upstream: info.upstream,
        merge_base: info.merge_base,
        branches: info.branches,
        base: effective,
        label,
        files,
        truncated,
        error,
    }]
}

fn git_blob_events(workspace: &str, request_id: u64, spec: &str) -> Vec<BackendEvent> {
    let result = match rchamber_git::discover(Path::new(workspace)) {
        Some(root) => rchamber_git::blob(&root, spec).map_err(|error| error.to_string()),
        None => Err("This workspace is not a Git repository".to_string()),
    };
    vec![BackendEvent::GitBlobLoaded {
        workspace: workspace.to_string(),
        request_id,
        spec: spec.to_string(),
        result,
    }]
}

fn preview_text(message: &Message) -> String {
    let text = match message {
        Message::User(message) => message.text.clone(),
        Message::Assistant(message) => message
            .content
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text.text.trim()),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 240 {
        format!("{}â€¦", text.chars().take(240).collect::<String>())
    } else {
        text
    }
}

fn mark_work_open(session: &mut Session) {
    let mut root = match session.metadata.take() {
        Some(Value::Object(metadata)) => metadata,
        _ => Map::new(),
    };
    let openchamber = root
        .entry("openchamber")
        .or_insert_with(|| Value::Object(Map::new()));
    if !openchamber.is_object() {
        *openchamber = Value::Object(Map::new());
    }
    if let Some(openchamber) = openchamber.as_object_mut() {
        openchamber.insert(
            "work".into(),
            serde_json::json!({
                "state": "open",
                "openedAt": crate::state::now_ms(),
                "openedBy": "auto",
            }),
        );
    }
    session.metadata = Some(Value::Object(root));
}

async fn fetch_catalog(
    client: &Client,
) -> (
    Result<Vec<Model>, ApiError>,
    Result<Vec<Provider>, ApiError>,
    Result<Vec<Agent>, ApiError>,
) {
    let models = with_retry(|| {
        let client = client.clone();
        async move { client.models().await }
    });
    let providers = with_retry(|| {
        let client = client.clone();
        async move { client.providers().await }
    });
    let agents = with_retry(|| {
        let client = client.clone();
        async move { client.agents().await }
    });
    let (models, providers, agents) = tokio::join!(models, providers, agents);
    (models, providers, agents)
}

async fn with_retry<T, F, Fut>(mut call: F) -> Result<T, ApiError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, ApiError>>,
{
    let mut attempt = 0u32;
    loop {
        match call().await {
            Ok(value) => return Ok(value),
            Err(error) if error.is_retryable() && attempt < 24 => {
                attempt += 1;
                let delay = Duration::from_millis((150u64 << attempt.min(4)).min(2_000));
                tokio::time::sleep(delay).await;
            }
            Err(error) => return Err(error),
        }
    }
}

async fn view_session(client: &Client, id: &str) -> Result<Option<f64>, ApiError> {
    let session = client.get_session(id).await?;
    let Some(idle) = session.time.idle else {
        return Ok(None);
    };
    client.view_session(id, idle).await?;
    Ok(Some(idle))
}

enum ReplySink {
    Bridge(std::sync::mpsc::Sender<Result<serde_json::Value, String>>),
    Worker {
        reply: UnboundedSender<WorkerRequest>,
        request_id: u64,
    },
}

impl ReplySink {
    fn send(self, result: Result<serde_json::Value, String>) {
        match self {
            ReplySink::Bridge(sender) => {
                let _ = sender.send(result);
            }
            ReplySink::Worker { reply, request_id } => {
                let _ = reply.send(WorkerRequest::Reply { request_id, result });
            }
        }
    }
}

fn runs_off_loop(call: &HostCall) -> bool {
    !matches!(
        call,
        HostCall::SessionOpen { .. }
            | HostCall::Prompt { .. }
            | HostCall::Generate { .. }
            | HostCall::ViewerSelection
    )
}

/// Latest viewer selection published by the UI. The backend owns it so
/// extension host calls read it on the actor loop and workspace changes clear
/// it in one place.
#[derive(Default)]
struct ViewerSnapshot(Option<serde_json::Value>);

impl ViewerSnapshot {
    fn set(&mut self, value: Option<serde_json::Value>) {
        self.0 = value;
    }

    fn clear(&mut self) {
        self.0 = None;
    }

    /// Snapshot value, or JSON null when nothing is selected.
    fn get(&self) -> serde_json::Value {
        self.0.clone().unwrap_or(serde_json::Value::Null)
    }
}

#[derive(Clone)]
struct HostEnv {
    client: Option<Client>,
    workspace: Option<String>,
    tracked: Vec<String>,
    tx: UnboundedSender<BackendEvent>,
    wake: Wake,
}

impl HostEnv {
    fn emit(&self, event: BackendEvent) {
        tracing::debug!(target: "rchamber::event", kind = event_kind(&event), "emit");
        let _ = self.tx.send(event);
        (self.wake)();
    }

    fn extension_path(&self, value: &str) -> Result<std::path::PathBuf, String> {
        let base = self
            .workspace
            .clone()
            .ok_or_else(|| "no project is open".to_string())?;
        confine_extension_path(std::path::Path::new(&base), value)
    }

    async fn call(&self, call: HostCall) -> Result<serde_json::Value, String> {
        match call {
            HostCall::Http {
                method,
                url,
                headers,
                body,
            } => {
                if rchamber_trust::canonical_origin(&url).is_none() {
                    return Err(
                        "the URL must be an absolute http(s) URL without credentials, backslashes or control characters"
                            .into(),
                    );
                }
                if headers.len() > 64
                    || headers
                        .iter()
                        .any(|(name, value)| name.len() > 256 || value.len() > 8192)
                {
                    return Err("the request headers are too large".into());
                }
                if body
                    .as_ref()
                    .is_some_and(|body| body.len() > 2 * 1024 * 1024)
                {
                    return Err("the request body is larger than 2 MiB".into());
                }
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(20))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|error| error.to_string())?;
                let method = reqwest::Method::from_bytes(method.as_bytes())
                    .map_err(|error| error.to_string())?;
                let mut request = client.request(method, &url);
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                if let Some(body) = body {
                    request = request.body(body);
                }
                let mut response = request.send().await.map_err(|error| error.to_string())?;
                let status = response.status().as_u16();
                if response
                    .content_length()
                    .is_some_and(|length| length > 2 * 1024 * 1024)
                {
                    return Err("the response is larger than 2 MiB".into());
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
                    bytes.extend_from_slice(&chunk);
                    if bytes.len() > 2 * 1024 * 1024 {
                        return Err("the response is larger than 2 MiB".into());
                    }
                }
                Ok(json!({
                    "status": status,
                    "body": String::from_utf8_lossy(&bytes),
                }))
            }
            HostCall::ReadFile { path } => {
                let path = self.extension_path(&path)?;
                let mut file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                let mut bytes = Vec::new();
                tokio::io::AsyncReadExt::read_to_end(
                    &mut tokio::io::AsyncReadExt::take(&mut file, 2 * 1024 * 1024 + 1),
                    &mut bytes,
                )
                .await
                .map_err(|error| error.to_string())?;
                if bytes.len() > 2 * 1024 * 1024 {
                    return Err("the file is larger than 2 MiB".into());
                }
                Ok(json!({
                    "content": String::from_utf8_lossy(&bytes),
                    "path": path.to_string_lossy(),
                }))
            }
            HostCall::WriteFile { path, content } => {
                let path = self.extension_path(&path)?;
                if content.len() > 1024 * 1024 {
                    return Err("the content is larger than 1 MiB".into());
                }
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent)
                        .await
                        .map_err(|error| error.to_string())?;
                }
                tokio::fs::write(&path, content)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(json!({ "path": path.to_string_lossy() }))
            }
            HostCall::ListDir { path } => {
                let path = self.extension_path(&path)?;
                let mut entries = Vec::new();
                let mut reader = tokio::fs::read_dir(&path)
                    .await
                    .map_err(|error| error.to_string())?;
                while let Some(entry) = reader
                    .next_entry()
                    .await
                    .map_err(|error| error.to_string())?
                {
                    if entries.len() >= 500 {
                        break;
                    }
                    let kind = entry.file_type().await.ok().map(|kind| {
                        if kind.is_dir() {
                            "directory"
                        } else if kind.is_file() {
                            "file"
                        } else {
                            "other"
                        }
                    });
                    entries.push(json!({
                        "name": entry.file_name().to_string_lossy(),
                        "kind": kind.unwrap_or("other"),
                    }));
                }
                Ok(serde_json::Value::Array(entries))
            }
            HostCall::Stat { path } => {
                let path = self.extension_path(&path)?;
                match tokio::fs::metadata(&path).await {
                    Ok(metadata) => Ok(json!({
                        "kind": if metadata.is_dir() { "directory" } else if metadata.is_file() { "file" } else { "other" },
                        "size": metadata.len(),
                    })),
                    Err(_) => Ok(json!({ "kind": "missing" })),
                }
            }
            HostCall::SessionsList => {
                let Some(client) = self.client.clone() else {
                    return Err("not connected to OpenCode".into());
                };
                let sessions = client
                    .list_sessions(200)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(serde_json::Value::Array(
                    sessions
                        .into_iter()
                        .map(|session| {
                            json!({
                                "id": session.id,
                                "title": session.title(),
                                "directory": session.directory(),
                            })
                        })
                        .collect(),
                ))
            }
            HostCall::SessionStart { project, title } => {
                let Some(client) = self.client.clone() else {
                    return Err("not connected to OpenCode".into());
                };
                let directory = project
                    .or_else(|| self.workspace.clone())
                    .ok_or_else(|| "no project is open".to_string())?;
                if !self.tracked.is_empty()
                    && !self
                        .tracked
                        .iter()
                        .any(|tracked| paths_match(tracked, &directory))
                {
                    return Err("the project is not tracked by RustChamber".into());
                }
                let session = client
                    .create_session(&directory, title.as_deref(), None, None, None)
                    .await
                    .map_err(|error| error.to_string())?;
                self.emit(BackendEvent::SessionUpsert(Box::new(session.clone())));
                Ok(json!({
                    "id": session.id,
                    "title": session.title(),
                }))
            }
            HostCall::Exec { command, args, cwd } => {
                let cwd = match cwd {
                    Some(cwd) => self.extension_path(&cwd)?,
                    None => std::path::PathBuf::from(
                        self.workspace
                            .clone()
                            .ok_or_else(|| "no project is open".to_string())?,
                    ),
                };
                let mut process = tokio::process::Command::new(&command);
                process
                    .args(&args)
                    .current_dir(&cwd)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .kill_on_drop(true);
                #[cfg(windows)]
                process.creation_flags(CREATE_NO_WINDOW);
                let mut child = process.spawn().map_err(|error| error.to_string())?;
                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                let run = async {
                    let read = |pipe: Option<tokio::process::ChildStdout>, limit: usize| async move {
                        let Some(mut pipe) = pipe else {
                            return Ok::<Vec<u8>, String>(Vec::new());
                        };
                        let mut bytes = Vec::new();
                        tokio::io::AsyncReadExt::read_to_end(
                            &mut tokio::io::AsyncReadExt::take(&mut pipe, limit as u64 + 1),
                            &mut bytes,
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                        Ok(bytes)
                    };
                    let err_read = async {
                        let Some(mut pipe) = stderr else {
                            return Ok::<Vec<u8>, String>(Vec::new());
                        };
                        let mut bytes = Vec::new();
                        tokio::io::AsyncReadExt::read_to_end(
                            &mut tokio::io::AsyncReadExt::take(&mut pipe, 64 * 1024 + 1),
                            &mut bytes,
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                        Ok(bytes)
                    };
                    let (stdout, stderr, status) =
                        tokio::join!(read(stdout, 256 * 1024), err_read, child.wait());
                    Ok::<_, String>((stdout?, stderr?, status.map_err(|e| e.to_string())?))
                };
                let (stdout, stderr, status) = tokio::time::timeout(Duration::from_secs(20), run)
                    .await
                    .map_err(|_| "the command timed out".to_string())?
                    .map_err(|error: String| error)?;
                let mut stdout = String::from_utf8_lossy(&stdout).to_string();
                let mut stderr = String::from_utf8_lossy(&stderr).to_string();
                if stdout.len() > 256 * 1024 {
                    stdout.truncate(256 * 1024);
                    stdout.push_str("\nâ€¦ truncated");
                }
                if stderr.len() > 64 * 1024 {
                    stderr.truncate(64 * 1024);
                    stderr.push_str("\nâ€¦ truncated");
                }
                Ok(json!({
                    "status": status.code(),
                    "stdout": stdout,
                    "stderr": stderr,
                }))
            }
            HostCall::SessionOpen { .. }
            | HostCall::Prompt { .. }
            | HostCall::Generate { .. }
            | HostCall::ViewerSelection => Err("this call runs on the backend loop".into()),
        }
    }
}

fn validate_connection_draft(draft: &ConnectionDraft) -> Result<(), String> {
    let value = draft.value.trim();
    if value.is_empty() {
        return Err("Enter a host or an endpoint URL.".into());
    }
    match draft.kind {
        ConnectionKind::Endpoint => rchamber_api::ClientConfig::new(value)
            .map(|_| ())
            .map_err(|error| format!("Check the endpoint URL: {error}.")),
        ConnectionKind::Ssh => rchamber_api::parse_target(value)
            .map(|_| ())
            .map_err(|error| error.to_string()),
    }
}

fn remote_error(directory: &str, error: ApiError) -> ApiError {
    let ApiError::Status { message, .. } = &error else {
        return error;
    };
    if message.contains("LocationNotFoundError") || message.contains("Location not found") {
        return ApiError::Other(format!(
            "Remote folder `{directory}` is not a registered OpenCode project on this server. Add it on the remote host or edit the SSH connection to use an existing folder."
        ));
    }
    error
}

fn validate_store_url(raw: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(raw.trim()).map_err(|error| format!("invalid store URL: {error}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the store URL must not contain credentials".into());
    }
    let allowed = match url.scheme() {
        "https" => true,
        "http" => is_loopback_url(&url),
        _ => false,
    };
    if !allowed {
        return Err("the store URL must use https (http is only allowed on loopback)".into());
    }
    Ok(url)
}

fn is_loopback_url(url: &url::Url) -> bool {
    if url
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("localhost"))
    {
        return true;
    }
    url.host()
        .and_then(|host| match host {
            url::Host::Ipv4(address) => Some(std::net::IpAddr::V4(address)),
            url::Host::Ipv6(address) => Some(std::net::IpAddr::V6(address)),
            url::Host::Domain(_) => None,
        })
        .is_some_and(|address| address.is_loopback())
}

fn same_origin(a: &url::Url, b: &url::Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn store_endpoint() -> Result<(url::Url, String), String> {
    let raw = std::env::var(STORE_URL_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| rchamber_ext::DEFAULT_STORE_URL.to_string());
    let url = validate_store_url(&raw)?;
    let key = std::env::var(STORE_KEY_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            rchamber_ext::trusted_public_key(rchamber_ext::DEFAULT_KEY_ID).map(str::to_string)
        })
        .ok_or_else(|| "no trusted extension store key is configured".to_string())?;
    Ok((url, key))
}

async fn fetch_store_bytes(url: &str, limit: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("rchamber/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| format!("could not reach the extension store: {error}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "the extension store answered HTTP {}",
            status.as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err("the extension store response is too large".into());
    }
    let mut bytes = Vec::new();
    let mut response = response;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("could not read the extension store response: {error}"))?
    {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err("the extension store response is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn fetch_store_index() -> Result<StoreCache, String> {
    let (index_url, key) = store_endpoint()?;
    let mut signature_url = index_url.clone();
    signature_url.set_path(&format!("{}.sig", index_url.path()));
    signature_url.set_query(None);
    signature_url.set_fragment(None);
    let (index_bytes, signature_bytes) = tokio::join!(
        fetch_store_bytes(
            index_url.as_str(),
            STORE_INDEX_MAX_BYTES,
            STORE_HTTP_TIMEOUT
        ),
        fetch_store_bytes(
            signature_url.as_str(),
            STORE_SIGNATURE_MAX_BYTES,
            STORE_HTTP_TIMEOUT
        )
    );
    let index_bytes = index_bytes?;
    let signature = String::from_utf8(signature_bytes?)
        .map_err(|_| "the extension store signature is not UTF-8".to_string())?;
    let index = rchamber_ext::verify_index(&index_bytes, signature.trim(), &key)
        .map_err(|error| format!("the extension store index was rejected: {error}"))?;
    for entry in &index.entries {
        let download = entry
            .download_url(index_url.as_str())
            .map_err(|error| error.to_string())?;
        if !same_origin(&index_url, &download)
            || (download.scheme() == "http" && !is_loopback_url(&download))
        {
            return Err(format!(
                "extension {} points to an untrusted download URL",
                entry.id
            ));
        }
    }
    Ok(StoreCache {
        index_url: index_url.to_string(),
        index,
    })
}

/// Canonical scheme + host (+ port) of a URL for audit details, without
/// credentials, path, query or fragment. Invalid URLs never echo raw text.
/// Trim and drop an empty active-project value.
fn normalize_active_project(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Resolve the active-project scope key (full project id, used for per-project
/// grants) and display directory (canonical path shown in prompts and audit).
/// Older callers that only provide one value use it for both.
fn active_project_context(
    id: Option<&str>,
    directory: Option<&str>,
) -> (Option<String>, Option<String>) {
    let directory = normalize_active_project(directory);
    let id = normalize_active_project(id).or_else(|| directory.clone());
    let display = directory.or_else(|| id.clone());
    (id, display)
}

/// Update scope, display and extension gating together. Returns true when the
/// grant scope key changed (so callers refresh extension context).
fn apply_active_project(
    scope: &mut Option<String>,
    display: &mut Option<String>,
    extensions: &mut ExtensionHost,
    id: Option<String>,
    directory: Option<String>,
) -> bool {
    let (id, new_display) = active_project_context(id.as_deref(), directory.as_deref());
    let changed = id != *scope;
    *scope = id.clone();
    *display = new_display;
    extensions.set_active_project(id);
    changed
}

/// Map an approval/denial/revoke `project` argument back to the grant scope
/// key. Accepts the scope key (full project id) or the active project's
/// display directory, so older UI code sending the prompt's displayed path
/// still targets the right policy bucket.
fn resolve_project_scope_for(
    active_id: Option<&str>,
    active_dir: Option<&str>,
    project: &str,
) -> String {
    let trimmed = project.trim();
    if trimmed.is_empty() {
        return active_id.unwrap_or_default().to_string();
    }
    if active_id == Some(trimmed) {
        return trimmed.to_string();
    }
    if active_dir == Some(trimmed)
        && let Some(active) = active_id
    {
        return active.to_string();
    }
    trimmed.to_string()
}

/// Human-readable project scope for prompts and audit details.
fn project_display_for_scope(
    active_id: Option<&str>,
    active_dir: Option<&str>,
    scope_key: &str,
) -> String {
    if active_id == Some(scope_key) {
        active_dir.unwrap_or(scope_key).to_string()
    } else {
        scope_key.to_string()
    }
}

fn audit_origin(raw: &str) -> String {
    rchamber_trust::canonical_origin(raw).unwrap_or_else(|| "[invalid-url]".to_string())
}

fn check_effect_len(what: &str, value: &str, max: usize) -> Result<(), String> {
    if value.len() > max {
        Err(format!("{what} is larger than {max} bytes"))
    } else {
        Ok(())
    }
}

fn check_http_url(url: &str) -> Result<(), String> {
    if url.len() > 8 * 1024 {
        return Err("URL is larger than 8 KiB".into());
    }
    if rchamber_trust::canonical_origin(url).is_none() {
        return Err(
            "URL must be an absolute http(s) URL without credentials or backslashes".into(),
        );
    }
    Ok(())
}

/// URLs the host may open: absolute http(s) without credentials/tricks, or a
/// simple `mailto:` link (the scheme the extension API exposes).
fn check_open_url(url: &str) -> Result<(), String> {
    if url.len() > 8 * 1024 {
        return Err("URL is larger than 8 KiB".into());
    }
    let lower = url.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("mailto:") {
        if rest.is_empty()
            || url.chars().any(|character| {
                character.is_control() || character.is_whitespace() || character == '\\'
            })
        {
            return Err("mailto link is malformed".into());
        }
        return Ok(());
    }
    check_http_url(url)
}

/// Upper bounds for arguments received from an extension worker. The worker is
/// a separate process; the parent validates every call again before gating or
/// executing it.
fn validate_host_call(call: &HostCall) -> Result<(), String> {
    match call {
        HostCall::Http {
            method,
            url,
            headers,
            body,
        } => {
            check_effect_len("HTTP method", method, 32)?;
            check_http_url(url)?;
            if headers.len() > 64 {
                return Err("HTTP request has more than 64 headers".into());
            }
            for (name, value) in headers {
                check_effect_len("header name", name, 256)?;
                check_effect_len("header value", value, 8192)?;
            }
            if let Some(body) = body {
                check_effect_len("request body", body, 2 * 1024 * 1024)?;
            }
            Ok(())
        }
        HostCall::ReadFile { path } | HostCall::ListDir { path } | HostCall::Stat { path } => {
            check_effect_len("path", path, 4096)
        }
        HostCall::WriteFile { path, content } => {
            check_effect_len("path", path, 4096)?;
            check_effect_len("file content", content, 1024 * 1024)
        }
        HostCall::SessionsList | HostCall::ViewerSelection => Ok(()),
        HostCall::SessionStart { project, title } => {
            if let Some(project) = project {
                check_effect_len("project", project, 4096)?;
            }
            if let Some(title) = title {
                check_effect_len("session title", title, 256)?;
            }
            Ok(())
        }
        HostCall::SessionOpen { id } => check_effect_len("session id", id, 256),
        HostCall::Prompt { session, text } => {
            if let Some(session) = session {
                check_effect_len("session id", session, 256)?;
            }
            check_effect_len("prompt text", text, 256 * 1024)
        }
        HostCall::Generate { prompt, system } => {
            check_effect_len("prompt", prompt, 256 * 1024)?;
            if let Some(system) = system {
                check_effect_len("system prompt", system, 256 * 1024)?;
            }
            Ok(())
        }
        HostCall::Exec { command, args, cwd } => {
            check_effect_len("command", command, 4096)?;
            if args.len() > 256 {
                return Err("command has more than 256 arguments".into());
            }
            let mut total = 0usize;
            for arg in args {
                check_effect_len("argument", arg, 64 * 1024)?;
                total = total.saturating_add(arg.len());
            }
            if total > 1024 * 1024 {
                return Err("command arguments exceed 1 MiB".into());
            }
            if let Some(cwd) = cwd {
                check_effect_len("working directory", cwd, 4096)?;
            }
            Ok(())
        }
    }
}

fn validate_effect(effect: &rchamber_ext::HostEffect) -> Result<(), String> {
    use rchamber_ext::HostEffect;
    match effect {
        HostEffect::Toast { message, .. } => check_effect_len("toast message", message, 8 * 1024),
        HostEffect::Compose { text, .. }
        | HostEffect::Prompt { text, .. }
        | HostEffect::Answer { text } => check_effect_len("text", text, 256 * 1024),
        HostEffect::Attach {
            provider_id,
            id,
            title,
            url,
        } => {
            check_effect_len("provider", provider_id, 256)?;
            check_effect_len("item id", id, 256)?;
            check_effect_len("title", title, 512)?;
            if let Some(url) = url {
                check_http_url(url)?;
            }
            Ok(())
        }
        HostEffect::OpenUrl { url } => check_open_url(url),
        HostEffect::Notify { title, body } => {
            check_effect_len("title", title, 256)?;
            check_effect_len("body", body, 4096)
        }
        HostEffect::Clipboard(text) => check_effect_len("clipboard text", text, 1024 * 1024),
        HostEffect::ContextAttachment {
            text,
            name,
            description,
        } => {
            check_effect_len("attachment text", text, 48 * 1024)?;
            if let Some(name) = name {
                check_effect_len("attachment name", name, 256)?;
            }
            if let Some(description) = description {
                check_effect_len("attachment description", description, 512)?;
            }
            Ok(())
        }
        HostEffect::SetBadge { .. } => Ok(()),
    }
}

/// Required capability, audit summary and audit details for one effect.
/// `None` means the effect needs no capability.
fn host_effect_gate(
    effect: &rchamber_ext::HostEffect,
) -> Option<(&'static str, String, serde_json::Value)> {
    use rchamber_ext::HostEffect;
    match effect {
        HostEffect::Compose { send: true, .. } => Some((
            "prompt",
            "compose extension text to a session".to_string(),
            json!({ "effect": "compose" }),
        )),
        HostEffect::Compose { send: false, .. } => None,
        HostEffect::Prompt { .. } => Some((
            "prompt",
            "send a prompt to a session".to_string(),
            json!({ "effect": "prompt" }),
        )),
        HostEffect::Attach {
            provider_id, id, ..
        } => Some((
            "prompt",
            "attach a provider item".to_string(),
            json!({ "effect": "attach", "provider": provider_id, "item": id }),
        )),
        HostEffect::SetBadge { .. } | HostEffect::Toast { .. } => None,
        HostEffect::Answer { .. } => Some((
            "prompt",
            "send an answer to a session".to_string(),
            json!({ "effect": "answer" }),
        )),
        HostEffect::OpenUrl { url } => {
            let origin = audit_origin(url);
            Some((
                "prompt",
                format!("open {origin}"),
                json!({ "effect": "open_url", "origin": origin }),
            ))
        }
        HostEffect::Notify { .. } => Some((
            "notifications",
            "show a notification".to_string(),
            json!({ "effect": "notify" }),
        )),
        HostEffect::Clipboard(_) => Some((
            "clipboard",
            "copy text to the clipboard".to_string(),
            json!({ "effect": "clipboard" }),
        )),
        HostEffect::ContextAttachment { text, name, .. } => Some((
            "viewer",
            format!(
                "attach context to chat ({} characters)",
                text.chars().count()
            ),
            json!({
                "effect": "context_attachment",
                "characters": text.chars().count(),
                "name": name,
            }),
        )),
    }
}

/// Required capability, audit summary, audit details and whether an allowed
/// call is audited for one host call. `None` means the call needs no
/// capability. Session open/prompt/generate calls are also gated here.
fn host_call_gate(
    call: &HostCall,
) -> Result<Option<(String, String, serde_json::Value, bool)>, String> {
    let invalid_url = || {
        "the URL must be an absolute http(s) URL without credentials, backslashes or control characters"
            .to_string()
    };
    match call {
        HostCall::ViewerSelection => Ok(Some((
            "viewer".into(),
            "read the viewer selection".into(),
            json!({ "transport": "viewer", "operation": "selection" }),
            false,
        ))),
        HostCall::Http { method, url, .. } => {
            let origin = rchamber_trust::canonical_origin(url).ok_or_else(invalid_url)?;
            let capability = format!("network:{origin}");
            Ok(Some((
                capability,
                format!("HTTP {method} {origin}"),
                json!({ "transport": "http", "method": method, "origin": origin }),
                true,
            )))
        }
        HostCall::ReadFile { path } => Ok(Some((
            "files".into(),
            format!("read file {path}"),
            json!({ "transport": "files", "operation": "read", "path": redact_text(path) }),
            false,
        ))),
        HostCall::WriteFile { path, .. } => Ok(Some((
            "files".into(),
            format!("write file {path}"),
            json!({ "transport": "files", "operation": "write", "path": redact_text(path) }),
            true,
        ))),
        HostCall::ListDir { path } => Ok(Some((
            "files".into(),
            format!("list folder {path}"),
            json!({ "transport": "files", "operation": "list", "path": redact_text(path) }),
            false,
        ))),
        HostCall::Stat { path } => Ok(Some((
            "files".into(),
            format!("inspect {path}"),
            json!({ "transport": "files", "operation": "stat", "path": redact_text(path) }),
            false,
        ))),
        HostCall::SessionsList => Ok(Some((
            "sessions".into(),
            "list sessions".into(),
            json!({ "transport": "sessions", "operation": "list" }),
            false,
        ))),
        HostCall::SessionStart { .. } => Ok(Some((
            "sessions".into(),
            "start a session".into(),
            json!({ "transport": "sessions", "operation": "start" }),
            false,
        ))),
        HostCall::SessionOpen { id } => Ok(Some((
            "sessions".into(),
            format!("open session {id}"),
            json!({ "transport": "sessions", "operation": "open", "session": id }),
            false,
        ))),
        HostCall::Prompt { text, .. } => Ok(Some((
            "prompt".into(),
            format!("send a prompt ({} characters)", text.chars().count()),
            json!({
                "transport": "prompt",
                "operation": "prompt",
                "characters": text.chars().count(),
            }),
            true,
        ))),
        HostCall::Generate { .. } => Ok(Some((
            "model".into(),
            "generate text".into(),
            json!({ "transport": "prompt", "operation": "generate" }),
            true,
        ))),
        HostCall::Exec { command, args, .. } => {
            let mut argv = Vec::with_capacity(args.len() + 1);
            argv.push(command.clone());
            argv.extend(args.iter().cloned());
            let summary = redact_command(&argv);
            Ok(Some((
                "exec".into(),
                format!("run command {summary}"),
                json!({ "transport": "exec", "command": summary }),
                true,
            )))
        }
    }
}

fn event_kind(event: &BackendEvent) -> &'static str {
    match event {
        BackendEvent::Connection(_) => "connection",
        BackendEvent::BootOutcome(_) => "boot-outcome",
        BackendEvent::ProbeResult { .. } => "probe-result",
        BackendEvent::BinaryValidated { .. } => "binary-validated",
        BackendEvent::Server(_) => "server",
        BackendEvent::Sessions(_) => "sessions",
        BackendEvent::SessionUpsert(_) => "session-upsert",
        BackendEvent::SessionActivated(_) => "session-activated",
        BackendEvent::SessionRemoved(_) => "session-removed",
        BackendEvent::Messages { .. } => "messages",
        BackendEvent::OlderMessages { .. } => "older-messages",
        BackendEvent::Live(_) => "live",
        BackendEvent::Models(_) => "models",
        BackendEvent::Providers(_) => "providers",
        BackendEvent::Agents(_) => "agents",
        BackendEvent::Commands(_) => "commands",
        BackendEvent::Projects { .. } => "projects",
        BackendEvent::SessionMetadataUpdated(_) => "session-metadata-updated",
        BackendEvent::SessionViewed { .. } => "session-viewed",
        BackendEvent::SessionPreview { .. } => "session-preview",
        BackendEvent::Permissions { .. } => "permissions",
        BackendEvent::Forms { .. } => "forms",
        BackendEvent::Diff { .. } => "diff",
        BackendEvent::ContextUsage { .. } => "context-usage",
        BackendEvent::Vcs(_) => "vcs",
        BackendEvent::Files { .. } => "files",
        BackendEvent::FileContents { .. } => "file-contents",
        BackendEvent::FileSearch { .. } => "file-search",
        BackendEvent::Skills(_) => "skills",
        BackendEvent::Mcp(_) => "mcp",
        BackendEvent::Snippets(_) => "snippets",
        BackendEvent::Inbox { .. } => "inbox",
        BackendEvent::Toast { .. } => "toast",
        BackendEvent::PromptQueued { .. } => "prompt-queued",
        BackendEvent::WorkspaceChanged(_) => "workspace-changed",
        BackendEvent::Connections { .. } => "connections",
        BackendEvent::Extensions(_) => "extensions",
        BackendEvent::ExtensionInstalled { .. } => "extension-installed",
        BackendEvent::ExtensionResult { .. } => "extension-result",
        BackendEvent::ExtensionBlock { .. } => "extension-block",
        BackendEvent::ExtensionMentions { .. } => "extension-mentions",
        BackendEvent::ExtensionError { .. } => "extension-error",
        BackendEvent::ExtensionLog { .. } => "extension-log",
        BackendEvent::ExtensionCompose { .. } => "extension-compose",
        BackendEvent::ExtensionAttach { .. } => "extension-attach",
        BackendEvent::ExtensionBadge { .. } => "extension-badge",
        BackendEvent::ExtensionOpenSession(_) => "extension-open-session",
        BackendEvent::ExtensionClipboard(_) => "extension-clipboard",
        BackendEvent::ExtensionContextAttachment { .. } => "extension-context-attachment",
        BackendEvent::ExtensionOpenUrl(_) => "extension-open-url",
        BackendEvent::ExtensionStoreLoading => "extension-store-loading",
        BackendEvent::ExtensionStore { .. } => "extension-store",
        BackendEvent::ExtensionStoreError { .. } => "extension-store-error",
        BackendEvent::ExtensionStoreBusy { .. } => "extension-store-busy",
        BackendEvent::CapabilityRequest { .. } => "capability-request",
        BackendEvent::GitLoaded { .. } => "git-loaded",
        BackendEvent::GitApplied { .. } => "git-applied",
        BackendEvent::GitBlobLoaded { .. } => "git-blob-loaded",
        BackendEvent::CommitMessageDrafted { .. } => "commit-message-drafted",
        BackendEvent::GitHubConnectionTested { .. } => "github-connection-tested",
        BackendEvent::GitHubPrLoaded { .. } => "github-pr-loaded",
        BackendEvent::GitHubPrCreated { .. } => "github-pr-created",
        BackendEvent::SearchResults { .. } => "search-results",
        BackendEvent::SearchStatus(_) => "search-status",
        BackendEvent::FileContentSearch { .. } => "file-content-search",
        BackendEvent::FileTreeApplied { .. } => "file-tree-applied",
        BackendEvent::GitBranchLoaded { .. } => "git-branch-loaded",
        BackendEvent::WorktreesLoaded { .. } => "worktrees-loaded",
        BackendEvent::WorktreeCreated { .. } => "worktree-created",
        BackendEvent::WorktreeArchived { .. } => "worktree-archived",
        BackendEvent::WorktreeRestored { .. } => "worktree-restored",
        BackendEvent::WorktreeChecked { .. } => "worktree-checked",
        BackendEvent::MultiRunLaunchDone { .. } => "multirun-launch-done",
        BackendEvent::RunsFuseStarted { .. } => "runs-fuse-started",
        BackendEvent::RunsFused { .. } => "runs-fused",
        BackendEvent::SessionAnswerLoaded { .. } => "session-answer-loaded",
        BackendEvent::WalkthroughLoaded { .. } => "walkthrough-loaded",
        BackendEvent::ScheduledTasks { .. } => "scheduled-tasks",
        BackendEvent::Goals(_) => "goals",
        BackendEvent::UsageLoaded { .. } => "usage-loaded",
        BackendEvent::QuotaLoaded { .. } => "quota-loaded",
        BackendEvent::ProjectTrust { .. } => "project-trust",
        BackendEvent::McpConfigResult { .. } => "mcp-config-result",
    }
}

/// Builds a compact user/assistant transcript for the goal evaluator.
fn eval_transcript(messages: &[Message]) -> String {
    let mut out = String::new();
    for message in messages {
        match message {
            Message::User(user) => {
                let text = user.text.trim();
                if !text.is_empty() {
                    out.push_str("User: ");
                    out.push_str(text);
                    out.push_str("\n\n");
                }
            }
            Message::Assistant(assistant) => {
                let text = rchamber_api::models::text_from_parts(&assistant.content);
                let text = text.trim();
                if !text.is_empty() {
                    out.push_str("Assistant: ");
                    out.push_str(text);
                    out.push_str("\n\n");
                }
            }
            _ => {}
        }
    }
    out
}

/// Returns the reference when it names an enabled catalog model.
fn resolve_enabled(
    reference: &rchamber_api::models::ModelRef,
    enabled: &[&Model],
) -> Option<rchamber_api::models::ModelRef> {
    enabled
        .iter()
        .find(|model| model.provider_id == reference.provider_id && model.id == reference.id)
        .map(|_| reference.clone())
}

/// Runs one evaluator request. Never called unless a goal was armed by the
/// user or a scheduled task with "Run as goal".
async fn run_goal_evaluation(
    client: &Client,
    session_id: &str,
    goal: &Goal,
    epoch: u64,
    models: &[Model],
    housekeeping: Option<&rchamber_api::models::ModelRef>,
) -> GoalEvalResult {
    let mut result = GoalEvalResult {
        session_id: session_id.to_string(),
        epoch,
        verdict: goals::EvalVerdict::Error("The evaluator did not run.".into()),
        used_tokens: goal.used_tokens,
        model_label: None,
    };
    let session = match client.get_session(session_id).await {
        Ok(session) => session,
        Err(error) => {
            result.verdict =
                goals::EvalVerdict::Error(format!("Could not read the session: {error}"));
            return result;
        }
    };
    let used = session.tokens.total().round().max(0.0) as u64;
    result.used_tokens = used;
    let messages = match client.list_messages(session_id, 40).await {
        Ok(messages) => messages,
        Err(error) => {
            result.verdict =
                goals::EvalVerdict::Error(format!("Could not read the transcript: {error}"));
            return result;
        }
    };
    let transcript = eval_transcript(&messages);
    let enabled: Vec<&Model> = models.iter().filter(|model| model.enabled).collect();
    let chosen = goal
        .eval_model
        .as_ref()
        .and_then(|reference| resolve_enabled(reference, &enabled))
        .or_else(|| housekeeping.and_then(|reference| resolve_enabled(reference, &enabled)))
        .or_else(|| {
            session
                .model
                .as_ref()
                .and_then(|reference| resolve_enabled(reference, &enabled))
        })
        .or_else(|| {
            enabled.first().map(|model| rchamber_api::models::ModelRef {
                id: model.id.clone(),
                provider_id: model.provider_id.clone(),
                variant: model.variants.last().map(|variant| variant.id.clone()),
            })
        });
    let Some(model) = chosen else {
        result.verdict = goals::EvalVerdict::Error(
            "No model is enabled for the goal evaluator. Enable a model or pick an evaluator model."
                .into(),
        );
        return result;
    };
    result.model_label = Some(model.key());
    let directory = session
        .directory()
        .map(str::to_string)
        .unwrap_or_else(|| ".".to_string());
    let prompt = goals::evaluation_prompt(
        &goal.objective,
        &transcript,
        goal.turns,
        used,
        goal.token_budget,
    );
    let request = crate::oneshot::OneshotRequest::new(directory, prompt)
        .with_model(Some(model))
        .with_timeout(Duration::from_secs(90));
    result.verdict = match crate::oneshot::complete_once(client, &request).await {
        Ok(reply) => goals::parse_evaluation(&reply),
        Err(error) => goals::EvalVerdict::Error(error),
    };
    result
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.extensions.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_ext::HostEffect;

    #[test]
    fn confines_extension_paths_to_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        assert!(confine_extension_path(base, "a.txt").is_ok());
        assert!(confine_extension_path(base, "../a.txt").is_err());
        assert!(confine_extension_path(base, "/etc/hosts").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("payload");
        std::os::unix::fs::symlink("/tmp/definitely-missing-rchamber-target", &link).unwrap();
        assert!(confine_extension_path(dir.path(), "payload").is_err());
    }

    #[test]
    fn store_urls_require_https_except_loopback() {
        assert!(validate_store_url("https://rustchamber.dev/extensions/index.json").is_ok());
        assert!(validate_store_url("http://127.0.0.1:8787/extensions/index.json").is_ok());
        assert!(validate_store_url("http://localhost:8787/extensions/index.json").is_ok());
        assert!(validate_store_url("http://rustchamber.dev/extensions/index.json").is_err());
        assert!(validate_store_url("https://user:pass@rustchamber.dev/index.json").is_err());
        assert!(validate_store_url("file:///tmp/index.json").is_err());
    }

    fn git_cmd(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    #[test]
    fn git_load_events_report_non_repositories_as_empty_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().to_string_lossy().to_string();
        let events = git_load_events(&workspace, 4);
        assert_eq!(events.len(), 1);
        match &events[0] {
            BackendEvent::GitLoaded {
                workspace: event_workspace,
                request_id,
                root,
                snapshot: Ok(snapshot),
            } => {
                assert_eq!(event_workspace, &workspace);
                assert_eq!(*request_id, 4);
                assert!(root.is_none());
                assert!(snapshot.unstaged.files.is_empty());
                assert!(snapshot.staged.files.is_empty());
            }
            _ => panic!("expected an empty GitLoaded event"),
        }
    }

    #[test]
    fn walkthrough_sources_and_cancellation_are_honest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let outside = root.to_string_lossy().to_string();
        let missing =
            walkthrough_native_sources(&outside, &walkthrough::WalkthroughSource::WorkingTree);
        assert!(matches!(
            missing,
            Err(walkthrough::WalkthroughError::Unavailable { .. })
        ));

        git_cmd(root, &["init", "-q"]);
        git_cmd(root, &["config", "user.email", "test@example.com"]);
        git_cmd(root, &["config", "user.name", "Test"]);
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        git_cmd(root, &["add", "-A"]);
        git_cmd(root, &["commit", "-qm", "init"]);
        std::fs::write(root.join("a.txt"), "one\nthree\n").unwrap();

        let files =
            walkthrough_native_sources(&outside, &walkthrough::WalkthroughSource::WorkingTree)
                .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "a.txt");
        let prompt = walkthrough::build_prompt(&files, "en").unwrap();
        assert!(prompt.text.contains("Hunk id: a.txt#"));
        assert_eq!(prompt.index.hunks.len(), 1);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let model = rchamber_api::models::ModelRef {
            id: "m".into(),
            provider_id: "p".into(),
            variant: None,
        };
        // Cancelled before any model call: no session, no cost, no panic.
        let cancel = Arc::new(AtomicBool::new(true));
        let result = runtime.block_on(run_walkthrough_generate(
            None,
            outside.clone(),
            walkthrough::WalkthroughSource::WorkingTree,
            model.clone(),
            "en".into(),
            cancel,
        ));
        assert_eq!(
            result.unwrap_err(),
            walkthrough::WalkthroughError::Cancelled
        );

        // Without a server connection the blocked state says so clearly.
        let cancel = Arc::new(AtomicBool::new(false));
        let result = runtime.block_on(run_walkthrough_generate(
            None,
            outside,
            walkthrough::WalkthroughSource::WorkingTree,
            model,
            "en".into(),
            cancel,
        ));
        match result {
            Err(walkthrough::WalkthroughError::Unavailable { message, remedy }) => {
                assert!(message.contains("not connected"), "{message}");
                assert!(!remedy.is_empty());
            }
            other => panic!("expected unavailable, got {other:?}"),
        }
    }

    #[test]
    fn git_branch_events_detect_bases_and_explain_unavailable_workspaces() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git_cmd(root, &["init", "-q"]);
        git_cmd(root, &["config", "user.email", "test@example.com"]);
        git_cmd(root, &["config", "user.name", "Test"]);
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        git_cmd(root, &["add", "-A"]);
        git_cmd(root, &["commit", "-qm", "init"]);
        let main_branch = git_cmd(root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .trim()
            .to_string();
        git_cmd(root, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(root.join("b.txt"), "two\n").unwrap();
        git_cmd(root, &["add", "-A"]);
        git_cmd(root, &["commit", "-qm", "feature"]);
        let workspace = root.to_string_lossy().to_string();

        // Without an upstream the backend returns the local branch list and no
        // base so the UI can offer the base picker.
        let events = git_branch_events(&workspace, 7, None);
        assert_eq!(events.len(), 1);
        match &events[0] {
            BackendEvent::GitBranchLoaded {
                request_id,
                upstream,
                base,
                label,
                branches,
                files,
                error,
                ..
            } => {
                assert_eq!(*request_id, 7);
                assert!(upstream.is_none());
                assert!(base.is_none());
                assert!(label.is_none());
                assert!(error.is_none());
                assert!(branches.contains(&main_branch));
                assert!(branches.contains(&"feature".to_string()));
                assert!(files.is_empty());
            }
            _ => panic!("expected GitBranchLoaded"),
        }

        // Picking a local branch loads the three-dot diff against it.
        let events = git_branch_events(&workspace, 8, Some(&main_branch));
        match &events[0] {
            BackendEvent::GitBranchLoaded {
                request_id,
                base,
                label,
                files,
                error,
                ..
            } => {
                assert_eq!(*request_id, 8);
                assert_eq!(base.as_deref(), Some(main_branch.as_str()));
                assert_eq!(label.as_deref(), Some(main_branch.as_str()));
                assert!(error.is_none());
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].file, "b.txt");
                assert_eq!(files[0].additions, 1);
            }
            _ => panic!("expected GitBranchLoaded"),
        }

        // A non-repository workspace gets an honest, actionable message.
        let outside = tempfile::tempdir().unwrap();
        let outside_path = outside.path().to_string_lossy().to_string();
        let events = git_branch_events(&outside_path, 9, None);
        match &events[0] {
            BackendEvent::GitBranchLoaded { error, files, .. } => {
                let message = error.as_deref().expect("honest error");
                assert!(message.contains("local Git repositories"), "{message}");
                assert!(files.is_empty());
            }
            _ => panic!("expected GitBranchLoaded"),
        }
    }

    #[test]
    fn file_action_paths_resolve_inside_the_repository_only() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("src").join("lib.rs");
        std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
        std::fs::write(&inside, "fn main() {}\n").unwrap();
        assert_eq!(
            resolve_action_path(dir.path(), &inside.to_string_lossy()).unwrap(),
            "src/lib.rs"
        );
        assert_eq!(
            resolve_action_path(dir.path(), "src/lib.rs").unwrap(),
            "src/lib.rs"
        );
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret.txt");
        std::fs::write(&outside_file, "secret").unwrap();
        assert!(resolve_action_path(dir.path(), &outside_file.to_string_lossy()).is_err());
        assert!(resolve_action_path(dir.path(), "../escape.txt").is_err());
        assert!(resolve_action_path(dir.path(), "src/../../escape.txt").is_err());
    }

    #[test]
    fn git_events_apply_hunks_unstage_and_read_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git_cmd(root, &["init", "-q"]);
        git_cmd(root, &["config", "user.email", "test@example.com"]);
        git_cmd(root, &["config", "user.name", "Test"]);
        git_cmd(root, &["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        git_cmd(root, &["add", "-A"]);
        git_cmd(root, &["commit", "-qm", "init"]);
        std::fs::write(root.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        let workspace = root.to_string_lossy().to_string();

        let events = git_load_events(&workspace, 1);
        let snapshot = match &events[0] {
            BackendEvent::GitLoaded {
                root: Some(event_root),
                snapshot: Ok(snapshot),
                ..
            } => {
                assert_eq!(event_root, &workspace);
                snapshot.clone()
            }
            _ => panic!("expected a repository snapshot"),
        };
        let mut current = snapshot;
        let file = current.unstaged.files.first().expect("modified file");
        let parsed = rchamber_git::parse_file_patch(&file.patch).unwrap();
        let patch = rchamber_git::select_hunk_patch(&parsed, 0, false).unwrap();

        let events = git_apply_events(
            &workspace,
            2,
            "a.txt",
            GitAppliedOp::Hunk { reverse: false },
            |root| rchamber_git::apply_cached(root, &patch, false),
        );
        match &events[0] {
            BackendEvent::GitApplied {
                request_id,
                file,
                error,
                snapshot: Some(snapshot),
                ..
            } => {
                assert_eq!(*request_id, 2);
                assert_eq!(file, "a.txt");
                assert!(error.is_none());
                assert_eq!(snapshot.staged.files.len(), 1);
                assert!(snapshot.unstaged.files.is_empty());
            }
            _ => panic!("expected a successful GitApplied event"),
        }

        let events = git_file_events(&workspace, 3, &["a.txt".to_string()], GitFileOp::Unstage);
        match &events[0] {
            BackendEvent::GitApplied {
                error,
                snapshot: Some(snapshot),
                ..
            } => {
                assert!(error.is_none());
                assert!(snapshot.staged.files.is_empty());
                assert_eq!(snapshot.unstaged.files.len(), 1);
                current = snapshot.clone();
            }
            _ => panic!("expected an unstage result"),
        }

        // A stale patch fails cleanly and reports the error without a bogus toast.
        let parsed = rchamber_git::parse_file_patch(&current.unstaged.files[0].patch).unwrap();
        let stale = rchamber_git::select_hunk_patch(&parsed, 0, false).unwrap();
        git_cmd(root, &["add", "a.txt"]);
        let events = git_apply_events(
            &workspace,
            4,
            "a.txt",
            GitAppliedOp::Patch { reverse: false },
            |root| rchamber_git::apply_cached(root, &stale, false),
        );
        match &events[0] {
            BackendEvent::GitApplied { error, .. } => {
                assert!(
                    error
                        .as_deref()
                        .is_some_and(|message| message.contains("patch"))
                );
            }
            _ => panic!("expected a GitApplied error"),
        }

        let events = git_blob_events(&workspace, 5, "HEAD:a.txt");
        match &events[0] {
            BackendEvent::GitBlobLoaded { spec, result, .. } => {
                assert_eq!(spec, "HEAD:a.txt");
                assert_eq!(result.as_deref().unwrap(), b"one\ntwo\nthree\n");
            }
            _ => panic!("expected a blob result"),
        }
        let events = git_blob_events(&workspace, 6, "WORKTREE:a.txt");
        match &events[0] {
            BackendEvent::GitBlobLoaded { result, .. } => {
                assert_eq!(result.as_deref().unwrap(), b"one\nTWO\nthree\n");
            }
            _ => panic!("expected a blob result"),
        }
    }

    #[test]
    fn same_origin_compares_scheme_host_and_port() {
        let base = url::Url::parse("https://rustchamber.dev/extensions/index.json").unwrap();
        let package = url::Url::parse("https://rustchamber.dev/extensions/packages/a.zip").unwrap();
        let other = url::Url::parse("https://cdn.example.com/extensions/packages/a.zip").unwrap();
        assert!(same_origin(&base, &package));
        assert!(!same_origin(&base, &other));
        let port =
            url::Url::parse("https://rustchamber.dev:8443/extensions/packages/a.zip").unwrap();
        assert!(!same_origin(&base, &port));
    }

    #[test]
    fn audit_origin_uses_canonical_url_parsing_and_hides_credentials() {
        assert_eq!(
            audit_origin("https://alice:secret@api.example.com:8443/v1/run?token=abc#frag"),
            "[invalid-url]"
        );
        assert_eq!(
            audit_origin("http://127.0.0.1:4100/path"),
            "http://127.0.0.1:4100"
        );
        assert_eq!(
            audit_origin("HTTPS://API.Example.COM:443/"),
            "https://api.example.com"
        );
        // Backslash tricks and credentials are not echoed raw.
        assert_eq!(
            audit_origin("https://evil.com\\@api.example.com/"),
            "[invalid-url]"
        );
        assert_eq!(
            audit_origin("https://user:pass@api.example.com/"),
            "[invalid-url]"
        );
    }

    #[test]
    fn http_gate_rejects_backslash_and_credential_urls_and_uses_canonical_origin() {
        for url in [
            "https://evil.com\\@api.example.com/",
            "https://alice:secret@api.example.com/v1",
            "https://user@api.example.com/",
            "https://api.example.com:443@evil.com/",
            "https:///missing-host",
            "http:api.example.com",
            "https://api.example.com\n/",
            "javascript:alert(1)",
        ] {
            let error = host_call_gate(&HostCall::Http {
                method: "GET".into(),
                url: url.into(),
                headers: Vec::new(),
                body: None,
            })
            .unwrap_err();
            assert!(error.contains("absolute http(s) URL"), "{url}: {error}");
        }

        let (capability, summary, details, audited) = host_call_gate(&HostCall::Http {
            method: "POST".into(),
            url: "HTTPS://API.Example.COM:443/v1/run?token=abc".into(),
            headers: vec![("authorization".into(), "Bearer topsecret".into())],
            body: Some("password=hunter2".into()),
        })
        .unwrap()
        .unwrap();
        assert_eq!(capability, "network:https://api.example.com");
        assert!(audited);
        assert!(summary.contains("POST https://api.example.com"));
        let text = details.to_string();
        for secret in ["token=abc", "topsecret", "hunter2"] {
            assert!(!summary.contains(secret), "summary leaked {secret}");
            assert!(!text.contains(secret), "details leaked {secret}");
        }
    }

    #[test]
    fn host_call_gate_maps_capabilities_and_never_keeps_secrets_in_audit_fields() {
        let (capability, summary, details, audited) = host_call_gate(&HostCall::Exec {
            command: "git".into(),
            args: vec!["push".into(), "--token".into(), "ghp_supersecret".into()],
            cwd: None,
        })
        .unwrap()
        .unwrap();
        assert_eq!(capability, "exec");
        assert!(audited);
        let text = details.to_string();
        assert!(!summary.contains("ghp_supersecret"));
        assert!(!text.contains("ghp_supersecret"));
        assert!(!text.contains("push"));
        assert!(text.contains("[redacted]"));

        let (capability, _, details, audited) = host_call_gate(&HostCall::WriteFile {
            path: "src/main.rs".into(),
            content: "private file body".into(),
        })
        .unwrap()
        .unwrap();
        assert_eq!(capability, "files");
        assert!(audited);
        assert!(!details.to_string().contains("private file body"));

        let (capability, _, details, audited) = host_call_gate(&HostCall::Prompt {
            session: None,
            text: "do not log my prompt".into(),
        })
        .unwrap()
        .unwrap();
        assert_eq!(capability, "prompt");
        assert!(audited);
        assert!(!details.to_string().contains("do not log my prompt"));

        let (capability, _, _, audited) = host_call_gate(&HostCall::ReadFile {
            path: "README.md".into(),
        })
        .unwrap()
        .unwrap();
        assert_eq!(capability, "files");
        assert!(!audited);

        let (capability, _, _, _) = host_call_gate(&HostCall::Generate {
            prompt: "private".into(),
            system: None,
        })
        .unwrap()
        .unwrap();
        assert_eq!(capability, "model");

        let (capability, _, _, _) = host_call_gate(&HostCall::SessionsList).unwrap().unwrap();
        assert_eq!(capability, "sessions");
    }

    #[test]
    fn active_project_context_keeps_grant_id_separate_from_display_path_and_syncs_extensions() {
        let dir = tempfile::tempdir().unwrap();
        let mut extensions = ExtensionHost::in_process(dir.path());
        let mut scope = None;
        let mut display = None;

        // Workspace switch: full project id scopes grants, canonical path displays.
        assert!(apply_active_project(
            &mut scope,
            &mut display,
            &mut extensions,
            Some("dir:local:/work/demo".into()),
            Some(" /work/demo ".into()),
        ));
        assert_eq!(scope.as_deref(), Some("dir:local:/work/demo"));
        assert_eq!(display.as_deref(), Some("/work/demo"));
        assert_eq!(extensions.active_project(), Some("dir:local:/work/demo"));

        // Legacy single-value caller fills both.
        assert!(apply_active_project(
            &mut scope,
            &mut display,
            &mut extensions,
            Some("/work/legacy".into()),
            None,
        ));
        assert_eq!(scope.as_deref(), Some("/work/legacy"));
        assert_eq!(display.as_deref(), Some("/work/legacy"));
        assert_eq!(extensions.active_project(), Some("/work/legacy"));

        // Display-only change keeps the same scope key (no context refresh).
        assert!(apply_active_project(
            &mut scope,
            &mut display,
            &mut extensions,
            Some("dir:local:/work/legacy".into()),
            Some("/work/legacy".into()),
        ));
        assert!(!apply_active_project(
            &mut scope,
            &mut display,
            &mut extensions,
            Some("dir:local:/work/legacy".into()),
            Some("/work/legacy".into()),
        ));

        // Clearing the workspace clears scope, display and extension gating.
        assert!(apply_active_project(
            &mut scope,
            &mut display,
            &mut extensions,
            None,
            Some("  ".into()),
        ));
        assert!(scope.is_none());
        assert!(display.is_none());
        assert!(extensions.active_project().is_none());
    }

    #[test]
    fn project_scope_resolution_accepts_full_id_and_display_directory() {
        let id = Some("dir:local:/work/demo");
        let dir = Some("/work/demo");
        assert_eq!(
            resolve_project_scope_for(id, dir, "dir:local:/work/demo"),
            "dir:local:/work/demo"
        );
        // Older UI sends the prompt's display directory: still targets the id.
        assert_eq!(
            resolve_project_scope_for(id, dir, " /work/demo "),
            "dir:local:/work/demo"
        );
        // Empty project falls back to the active scope key.
        assert_eq!(
            resolve_project_scope_for(id, dir, "  "),
            "dir:local:/work/demo"
        );
        // Unrelated project is kept verbatim (revoke of an inactive project).
        assert_eq!(
            resolve_project_scope_for(id, dir, "dir:local:/work/other"),
            "dir:local:/work/other"
        );
        assert_eq!(
            project_display_for_scope(id, dir, "dir:local:/work/demo"),
            "/work/demo"
        );
        assert_eq!(
            project_display_for_scope(id, dir, "dir:local:/work/other"),
            "dir:local:/work/other"
        );
    }

    #[test]
    fn worker_effects_and_host_calls_are_bounded_and_urls_validated_in_parent() {
        use rchamber_ext::HostEffect;
        assert!(
            validate_effect(&HostEffect::OpenUrl {
                url: "https://example.com/path?x=1".into()
            })
            .is_ok()
        );
        assert!(
            validate_effect(&HostEffect::OpenUrl {
                url: "mailto:support@example.com?subject=Hello%20world".into()
            })
            .is_ok()
        );
        assert!(
            validate_effect(&HostEffect::OpenUrl {
                url: "mailto:".into()
            })
            .is_err()
        );
        assert!(
            validate_effect(&HostEffect::OpenUrl {
                url: "mailto:a b".into()
            })
            .is_err()
        );
        assert!(
            validate_effect(&HostEffect::OpenUrl {
                url: "https://user:secret@example.com/".into()
            })
            .is_err()
        );
        assert!(
            validate_effect(&HostEffect::OpenUrl {
                url: "javascript:alert(1)".into()
            })
            .is_err()
        );
        assert!(
            validate_effect(&HostEffect::Toast {
                kind: "info".into(),
                message: "x".repeat(8 * 1024 + 1),
            })
            .is_err()
        );
        assert!(validate_effect(&HostEffect::Clipboard("x".repeat(1024 * 1024 + 1))).is_err());
        assert!(
            validate_effect(&HostEffect::Attach {
                provider_id: "p".into(),
                id: "i".into(),
                title: "t".into(),
                url: Some("https://example.com".into()),
            })
            .is_ok()
        );
        assert!(
            validate_effect(&HostEffect::Attach {
                provider_id: "p".into(),
                id: "i".into(),
                title: "t".into(),
                url: Some("https://example.com\\@evil.com/".into()),
            })
            .is_err()
        );
        assert!(
            validate_effect(&HostEffect::Prompt {
                text: "x".repeat(256 * 1024 + 1),
                send: false,
            })
            .is_err()
        );

        assert!(
            validate_host_call(&HostCall::WriteFile {
                path: "a.txt".into(),
                content: "x".repeat(1024 * 1024 + 1),
            })
            .is_err()
        );
        assert!(
            validate_host_call(&HostCall::Http {
                method: "GET".into(),
                url: "https://evil.com\\@api.example.com/".into(),
                headers: Vec::new(),
                body: None,
            })
            .is_err()
        );
        assert!(
            validate_host_call(&HostCall::Http {
                method: "POST".into(),
                url: "https://api.example.com/v1".into(),
                headers: vec![("authorization".into(), "x".repeat(8193))],
                body: None,
            })
            .is_err()
        );
        assert!(
            validate_host_call(&HostCall::Exec {
                command: "git".into(),
                args: vec!["x".repeat(64 * 1024 + 1)],
                cwd: None,
            })
            .is_err()
        );
        assert!(
            validate_host_call(&HostCall::Exec {
                command: "git".into(),
                args: vec!["x".repeat(64 * 1024); 17],
                cwd: None,
            })
            .is_err()
        );
        assert!(
            validate_host_call(&HostCall::Prompt {
                session: None,
                text: "x".repeat(256 * 1024 + 1),
            })
            .is_err()
        );
        assert!(
            validate_host_call(&HostCall::Generate {
                prompt: "ok".into(),
                system: Some("x".repeat(256 * 1024 + 1)),
            })
            .is_err()
        );
        assert!(
            validate_host_call(&HostCall::ReadFile {
                path: "x".repeat(4097),
            })
            .is_err()
        );
        assert!(
            validate_host_call(&HostCall::ReadFile {
                path: "src/main.rs".into(),
            })
            .is_ok()
        );
    }

    #[test]
    fn viewer_selection_and_context_attachment_gates_use_the_viewer_capability() {
        // Reading the snapshot runs inline on the actor loop, where it lives.
        assert!(!runs_off_loop(&HostCall::ViewerSelection));
        let (capability, summary, details, audited) =
            host_call_gate(&HostCall::ViewerSelection).unwrap().unwrap();
        assert_eq!(capability, "viewer");
        assert_eq!(summary, "read the viewer selection");
        assert_eq!(details["transport"], "viewer");
        assert_eq!(details["operation"], "selection");
        assert!(!audited);

        let (capability, summary, details) = host_effect_gate(&HostEffect::ContextAttachment {
            text: "SQLite Â· data.db Â· private selected rows".into(),
            name: Some("notes rows 1-1.csv".into()),
            description: Some("SQLite Â· data.db".into()),
        })
        .unwrap();
        assert_eq!(capability, "viewer");
        assert!(summary.contains("characters"), "{summary}");
        assert_eq!(details["effect"], "context_attachment");
        assert_eq!(details["name"], "notes rows 1-1.csv");
        assert!(!details.to_string().contains("private selected rows"));
        assert!(!summary.contains("private selected rows"));

        // Unrelated effects keep their existing capability gates.
        assert!(
            host_effect_gate(&HostEffect::Toast {
                kind: "info".into(),
                message: "hi".into(),
            })
            .is_none()
        );
        assert!(
            host_effect_gate(&HostEffect::Clipboard("x".into()))
                .is_some_and(|(capability, _, _)| capability == "clipboard")
        );
    }

    #[test]
    fn viewer_snapshot_stores_replaces_and_clears() {
        let mut snapshot = ViewerSnapshot::default();
        assert_eq!(snapshot.get(), Value::Null);
        let table = json!({ "kind": "table", "source": "sqlite", "rowStart": 2 });
        snapshot.set(Some(table.clone()));
        assert_eq!(snapshot.get(), table);
        snapshot.set(None);
        assert_eq!(snapshot.get(), Value::Null);
        snapshot.set(Some(table));
        snapshot.clear();
        assert_eq!(snapshot.get(), Value::Null);
    }
}

#[cfg(test)]
mod worktree_backend_tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn repo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "test@example.com"]);
        git(&root, &["config", "user.name", "Test"]);
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "init"]);
        git(&root, &["branch", "-M", "main"]);
        (dir, root)
    }

    #[test]
    fn worktree_events_create_list_check_archive_and_restore() {
        let (_dir, root) = repo();
        let root_text = root.to_string_lossy().to_string();
        let listing = match worktree_list_event(&root_text, 1) {
            BackendEvent::WorktreesLoaded {
                request_id,
                result: Ok(listing),
                ..
            } => {
                assert_eq!(request_id, 1);
                listing
            }
            other => panic!("expected WorktreesLoaded, got {other:?}"),
        };
        assert_eq!(listing.checkouts.len(), 1);
        assert!(listing.branches.contains(&"main".to_string()));

        let created = worktree_create(
            &root_text,
            "feature",
            None,
            "wt/feature",
            false,
            Some("main"),
            None,
        )
        .expect("create worktree");
        assert!(Path::new(&created.path).is_dir());
        assert_eq!(created.branch, "wt/feature");

        // Moving a session from a dirty repository explains why it is refused.
        std::fs::write(root.join("dirty.txt"), "x\n").unwrap();
        let error = worktree_create(
            &root_text,
            "moved",
            None,
            "wt/moved",
            false,
            None,
            Some(&root_text),
        )
        .unwrap_err();
        assert!(error.contains("uncommitted change"), "{error}");
        assert!(!rchamber_git::default_root(&root).join("moved").exists());
        std::fs::remove_file(root.join("dirty.txt")).unwrap();

        let checked = worktree_check(&created.path).expect("check");
        assert!(!checked.dirty);
        assert_eq!(checked.branch.as_deref(), Some("wt/feature"));
        let head = checked.head.clone().expect("head");

        // Dirty worktrees refuse a non-forced archive with an inline reason.
        std::fs::write(Path::new(&created.path).join("wip.txt"), "wip\n").unwrap();
        let error = worktree_archive(&root_text, &created.path, false).unwrap_err();
        assert!(error.contains("uncommitted change"), "{error}");
        let archived = worktree_archive(&root_text, &created.path, true).expect("force archive");
        assert_eq!(archived.dirty_count, 1);
        assert_eq!(archived.head_sha.as_deref(), Some(head.as_str()));
        assert!(!Path::new(&created.path).exists());

        // Restore recreates the checkout from the archived branch/commit.
        let restored = rchamber_git::restore(
            Path::new(&root_text),
            Path::new(&created.path),
            "wt/feature",
            Some(&head),
        )
        .expect("restore");
        assert!(Path::new(&restored.path).is_dir());
    }

    #[test]
    fn worktree_listing_explains_non_repository_folders() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().to_string_lossy().to_string();
        match worktree_list_event(&plain, 2) {
            BackendEvent::WorktreesLoaded {
                request_id: 2,
                result: Err(error),
                ..
            } => assert!(error.contains("local Git repositories"), "{error}"),
            other => panic!("expected error event, got {other:?}"),
        }
    }
}
