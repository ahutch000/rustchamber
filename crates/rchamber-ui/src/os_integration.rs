//! Deep desktop integration: status and summon queue, tray/menu-bar status,
//! close-to-tray, the global summon shortcut, desktop notifications, and the
//! local single-instance wake path.
//!
//! Windows and macOS register a tray icon and a global hotkey. Linux skips both
//! and uses `rchamber --summon` from the compositor instead; notifications work
//! on all three platforms through `notify-rust`.

use std::collections::HashSet;
use std::path::PathBuf;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportCommand, ViewportId};
use rchamber_app::{Action, Connection};

use crate::app::RustChamber;
use crate::persist::{NotificationSettings, NotificationTemplates, Settings};

const NOTIFY_TITLE_MAX: usize = 80;
const NOTIFY_BODY_MAX: usize = 240;
const NOTIFY_APP_NAME: &str = "RustChamber";
const NOTIFY_THROTTLE_MS: f64 = 3_000.0;
const NOTIFY_TIMEOUT_MS: u32 = 8_000;
const TRAY_TITLE_MAX: usize = 48;
const TRAY_TOOLTIP_MAX: usize = 120;
const HOTKEY_MAX_CHARS: usize = 64;

static PENDING_LINKS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LAUNCH_WORKSPACE: Mutex<Option<String>> = Mutex::new(None);
static REPAINT_CTX: Mutex<Option<egui::Context>> = Mutex::new(None);
static WAKE_REQUESTED: AtomicBool = AtomicBool::new(false);
static SUMMON_ATTENTION: AtomicBool = AtomicBool::new(false);
static NEW_SESSION_REQUESTED: AtomicBool = AtomicBool::new(false);
static QUICK_CHAT_OPEN: AtomicBool = AtomicBool::new(false);
static NEXT_SESSION_REQUESTED: AtomicBool = AtomicBool::new(false);
static QUAKE_TOGGLE: AtomicBool = AtomicBool::new(false);
static QUIT_BYPASS: AtomicBool = AtomicBool::new(false);
static PERMISSION_ACTIONS: Mutex<Vec<PermissionReply>> = Mutex::new(Vec::new());
static NOTIFY_ERROR: Mutex<Option<String>> = Mutex::new(None);
static NOTIFY_SENDER: OnceLock<mpsc::Sender<NotifyCommand>> = OnceLock::new();
#[cfg(any(target_os = "windows", target_os = "macos"))]
static ACTIVE_HOTKEY_ID: AtomicU32 = AtomicU32::new(0);
#[cfg(any(target_os = "windows", target_os = "macos"))]
static ACTIVE_QUAKE_HOTKEY_ID: AtomicU32 = AtomicU32::new(0);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

// ---------------------------------------------------------------------------
// Launch inputs shared with the binary
// ---------------------------------------------------------------------------

/// Directory that holds settings and the single-instance file.
///
/// `RCHAMBER_CONFIG_DIR` overrides the platform config directory for tests and
/// portable runs.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RCHAMBER_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    directories::BaseDirs::new().map(|base| base.config_dir().join("rustchamber"))
}

/// Folder passed with `--workspace`; read when `RustChamber::new` resolves the
/// initial workspace.
pub fn launch_workspace() -> Option<String> {
    lock(&LAUNCH_WORKSPACE).clone()
}

pub fn set_launch_workspace(directory: String) {
    if !directory.trim().is_empty() {
        *lock(&LAUNCH_WORKSPACE) = Some(directory);
    }
}

/// Queue a deep link for `handle_deep_links` to pick up on the next frame.
pub fn enqueue_link(link: String) {
    lock(&PENDING_LINKS).push(link);
}

/// Take every queued deep link. Called once per frame by `handle_deep_links`.
pub fn drain_links() -> Vec<String> {
    std::mem::take(&mut *lock(&PENDING_LINKS))
}

fn repaint_ctx() -> Option<egui::Context> {
    lock(&REPAINT_CTX).clone()
}

fn send_root(ctx: &egui::Context, command: ViewportCommand) {
    ctx.send_viewport_cmd_to(ViewportId::ROOT, command);
}

/// Restore, unminimize, and focus the main window.
///
/// Safe to call from a background thread (instance listener, hotkey, tray, or
/// notification callback). eframe 0.37 still applies externally queued viewport
/// commands while the window is hidden, so this also brings a close-to-tray
/// window back without needing a UI pass first.
fn show_and_focus(ctx: &egui::Context) {
    send_root(ctx, ViewportCommand::Visible(true));
    send_root(ctx, ViewportCommand::Minimized(false));
    send_root(ctx, ViewportCommand::Focus);
    ctx.request_repaint();
    // The command pass may only run logic while hidden; nudge one full pass.
    ctx.request_repaint_after(Duration::from_millis(120));
}

fn wake_ui(show: bool, attention: bool) {
    WAKE_REQUESTED.store(true, Ordering::SeqCst);
    if attention {
        SUMMON_ATTENTION.store(true, Ordering::SeqCst);
    }
    let Some(ctx) = repaint_ctx() else {
        return;
    };
    if show {
        show_and_focus(&ctx);
    } else {
        ctx.request_repaint();
    }
}

/// Focus (or restore) the running window. Used by the single-instance bridge.
pub fn request_wake() {
    wake_ui(true, false);
}

/// Show and focus the window, asking for user attention if it is still
/// unfocused. Used by `rchamber --summon`, the global shortcut, and
/// notification clicks.
pub fn request_summon() {
    wake_ui(true, true);
}

/// Open (or focus) the Quick Chat viewport in the running app. Used by the
/// tray menu, `rchamber --quick-chat`, and the Linux compositor command.
pub fn request_quick_chat() {
    QUICK_CHAT_OPEN.store(true, Ordering::SeqCst);
    wake_ui(false, false);
}

/// Toggle the drop-down (Quake-style) window. Used by the second global
/// shortcut, the tray-free Linux command `rchamber --quake`, and tests.
pub fn request_quake_toggle() {
    QUAKE_TOGGLE.store(true, Ordering::SeqCst);
    wake_ui(false, false);
}

fn request_quit(ctx: &egui::Context) {
    QUIT_BYPASS.store(true, Ordering::SeqCst);
    send_root(ctx, ViewportCommand::Close);
    ctx.request_repaint();
    ctx.request_repaint_after(Duration::from_millis(120));
}

pub fn tray_supported() -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
}

pub fn hotkey_supported() -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
}

// ---------------------------------------------------------------------------
// Status and tray presentation (pure)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connected,
    Connecting,
    Reconnecting,
    #[default]
    Disconnected,
    Failed,
}

impl ConnectionStatus {
    pub fn from_connection(connection: &Connection) -> Self {
        match connection {
            Connection::Ready => Self::Connected,
            Connection::Connecting => Self::Connecting,
            Connection::Reconnecting(_) => Self::Reconnecting,
            Connection::Failed(_) => Self::Failed,
            Connection::Disconnected => Self::Disconnected,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::Connecting => "Connecting…",
            Self::Reconnecting => "Reconnecting…",
            Self::Disconnected => "Disconnected",
            Self::Failed => "Connection failed",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionStatus {
    pub connection: ConnectionStatus,
    /// Title of the session open in the window, if any.
    pub session_title: Option<String>,
    pub busy: bool,
    /// True when any session has a waiting permission request.
    pub permission_pending: bool,
    /// Waiting requests on the active session.
    pub active_pending_count: usize,
    /// Waiting requests across every session.
    pub pending_count: usize,
    /// Distinct sessions with at least one waiting request.
    pub pending_sessions: usize,
    /// Title of a waiting session when no request belongs to the active one.
    pub pending_title: Option<String>,
}

impl SessionStatus {
    /// Status where every pending request belongs to the active session.
    pub fn from_parts(
        connection: &Connection,
        title: Option<&str>,
        busy: bool,
        pending_count: usize,
    ) -> Self {
        Self {
            connection: ConnectionStatus::from_connection(connection),
            session_title: title.map(str::to_string),
            busy,
            permission_pending: pending_count > 0,
            active_pending_count: pending_count,
            pending_count,
            pending_sessions: usize::from(pending_count > 0),
            pending_title: None,
        }
    }

    /// Status assembled from the model-wide permission snapshot.
    pub fn from_snapshot(
        connection: ConnectionStatus,
        title: Option<&str>,
        busy: bool,
        active_pending_count: usize,
        pending_count: usize,
        pending_sessions: usize,
        pending_title: Option<&str>,
    ) -> Self {
        Self {
            connection,
            session_title: title.map(str::to_string),
            busy,
            permission_pending: pending_count > 0,
            active_pending_count,
            pending_count,
            pending_sessions: if pending_count > 0 {
                pending_sessions.max(1)
            } else {
                0
            },
            pending_title: pending_title.map(str::to_string),
        }
    }

    pub fn needs_attention(&self) -> bool {
        self.permission_pending || self.connection == ConnectionStatus::Failed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayPresentation {
    pub connection_line: String,
    pub activity_line: String,
    pub tooltip: String,
    /// Short text shown next to the macOS menu-bar icon. `None` hides it.
    pub title: Option<String>,
    pub needs_attention: bool,
    pub busy: bool,
}

pub fn tray_presentation(status: &SessionStatus) -> TrayPresentation {
    let connection_line = status.connection.label().to_string();
    let title = status
        .session_title
        .as_deref()
        .map(|value| sanitize_title(value, TRAY_TITLE_MAX));
    let pending_title = status
        .pending_title
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(|value| sanitize_title(value, TRAY_TITLE_MAX));
    let activity_line = if status.permission_pending {
        if status.active_pending_count > 0 {
            let count = status.active_pending_count;
            let noun = if count == 1 {
                "Needs permission".to_string()
            } else {
                format!("Needs permission ({count})")
            };
            let others = status.pending_sessions.saturating_sub(1);
            let suffix = match others {
                0 => String::new(),
                1 => " (+1 other session)".to_string(),
                other => format!(" (+{other} other sessions)"),
            };
            match &title {
                Some(title) => format!("{noun} — {title}{suffix}"),
                None => format!("{noun}{suffix}"),
            }
        } else {
            let sessions = status.pending_sessions.max(1);
            let noun = if sessions == 1 {
                "Needs permission".to_string()
            } else {
                format!("Needs permission ({sessions} sessions)")
            };
            let context = if status.session_title.is_some() && sessions == 1 {
                " (another session)"
            } else {
                ""
            };
            match &pending_title {
                Some(title) => format!("{noun} — {title}{context}"),
                None => format!("{noun}{context}"),
            }
        }
    } else if status.busy {
        match &title {
            Some(title) => format!("Working — {title}"),
            None => "Working".to_string(),
        }
    } else {
        match &title {
            Some(title) => format!("Idle — {title}"),
            None => "No active session".to_string(),
        }
    };
    let tooltip = truncate_chars(
        &format!("RustChamber — {activity_line} · {connection_line}"),
        TRAY_TOOLTIP_MAX,
    );
    let title = if status.permission_pending {
        Some("!".to_string())
    } else if status.busy {
        Some("•".to_string())
    } else {
        None
    };
    TrayPresentation {
        connection_line,
        activity_line,
        tooltip,
        title,
        needs_attention: status.needs_attention(),
        busy: status.busy,
    }
}

// ---------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------

fn push_space(buffer: &mut String) {
    if !buffer.is_empty() && !buffer.ends_with(' ') {
        buffer.push(' ');
    }
}

/// Collapse control characters and whitespace to single spaces and cap the
/// result. Used for notification bodies, tooltips, and menu lines so prompt
/// text can never inject layout or newlines into OS surfaces.
pub fn sanitize_title(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::new();
    for character in raw.chars() {
        if character.is_control() || character.is_whitespace() {
            push_space(&mut cleaned);
        } else {
            cleaned.push(character);
        }
    }
    let trimmed = cleaned.trim();
    let title = if trimmed.is_empty() {
        "Untitled session"
    } else {
        trimmed
    };
    truncate_chars(title, max_chars)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// Notification policy (pure)
// ---------------------------------------------------------------------------

/// A permission request waiting on any session, resolved with its session
/// title for notification copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingPermission {
    pub session_id: String,
    pub request_id: String,
    pub title: String,
}

#[derive(Clone, Copy, Debug)]
pub struct ActiveSessionState<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub busy: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PolicyInput<'a> {
    pub now_ms: f64,
    pub enabled: bool,
    pub focused: bool,
    pub minimized: bool,
    pub connection: ConnectionStatus,
    pub active: Option<ActiveSessionState<'a>>,
    /// The active session reported an error that has not cleared yet.
    pub active_error: bool,
    /// Pending permissions across every session in the model.
    pub pending: &'a [PendingPermission],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationEvent {
    TurnFinished {
        session_id: String,
        title: String,
    },
    PermissionRequested {
        session_id: String,
        title: String,
        request_id: String,
    },
    /// The active turn ended with an error.
    SessionError {
        session_id: String,
        title: String,
    },
    ConnectionFailed,
}

/// Whether the user's per-event toggles allow this event to notify.
pub fn notification_event_enabled(
    event: &NotificationEvent,
    settings: &NotificationSettings,
) -> bool {
    match event {
        NotificationEvent::TurnFinished { .. } => settings.turns,
        NotificationEvent::PermissionRequested { .. } => settings.permissions,
        NotificationEvent::SessionError { .. } => settings.errors,
        NotificationEvent::ConnectionFailed => settings.connection,
    }
}

/// Stateful policy over model snapshots. The first snapshot is a baseline and
/// never notifies. Permission notifications cover every session (not only the
/// active one) and are urgent: they bypass the throttle and fire even while the
/// window is focused, once per `(session, request id)`. Finished-turn and
/// connection notifications are suppressed while the window is focused and
/// unminimized and are throttled to one per window. Evaluation is idempotent:
/// repeating the same snapshot emits nothing, so an extra pass never
/// double-notifies.
#[derive(Default)]
pub struct NotificationPolicy {
    initialized: bool,
    prev_busy: bool,
    prev_error: bool,
    prev_session: Option<String>,
    prev_connection: ConnectionStatus,
    known_permissions: HashSet<(String, String)>,
    last_sent_ms: Option<f64>,
}

impl NotificationPolicy {
    pub fn evaluate(&mut self, input: &PolicyInput<'_>) -> Vec<NotificationEvent> {
        let current_ids: HashSet<(String, String)> = input
            .pending
            .iter()
            .map(|pending| (pending.session_id.clone(), pending.request_id.clone()))
            .collect();
        // Resolved permissions stop counting as notified so a new request
        // notifies again.
        self.known_permissions
            .retain(|key| current_ids.contains(key));

        let busy = input.active.is_some_and(|active| active.busy);
        let session_id = input.active.map(|active| active.id.to_string());
        if !self.initialized {
            self.initialized = true;
            self.prev_busy = busy;
            self.prev_error = input.active_error;
            self.prev_session = session_id;
            self.prev_connection = input.connection;
            self.known_permissions = current_ids;
            return Vec::new();
        }

        let mut events = Vec::new();
        for pending in input.pending {
            let key = (pending.session_id.clone(), pending.request_id.clone());
            if self.known_permissions.insert(key) && input.enabled {
                events.push(NotificationEvent::PermissionRequested {
                    session_id: pending.session_id.clone(),
                    title: pending.title.clone(),
                    request_id: pending.request_id.clone(),
                });
            }
        }
        if !events.is_empty() {
            self.last_sent_ms = Some(input.now_ms);
        }

        let window_attentive = input.focused && !input.minimized;
        let throttle_ok =
            |last: Option<f64>, now: f64| last.is_none_or(|last| now - last >= NOTIFY_THROTTLE_MS);
        if input.enabled && !window_attentive && throttle_ok(self.last_sent_ms, input.now_ms) {
            let same_session = self.prev_session == session_id;
            let error_transition = input.active_error
                && !self.prev_error
                && same_session
                && input.connection == ConnectionStatus::Connected;
            if self.prev_busy
                && !busy
                && same_session
                && input.connection == ConnectionStatus::Connected
                && !error_transition
                && let Some(active) = input.active
            {
                events.push(NotificationEvent::TurnFinished {
                    session_id: active.id.to_string(),
                    title: active.title.to_string(),
                });
                self.last_sent_ms = Some(input.now_ms);
            }
            if error_transition
                && let Some(active) = input.active
                && throttle_ok(self.last_sent_ms, input.now_ms)
            {
                events.push(NotificationEvent::SessionError {
                    session_id: active.id.to_string(),
                    title: active.title.to_string(),
                });
                self.last_sent_ms = Some(input.now_ms);
            }
            if self.prev_connection != ConnectionStatus::Failed
                && input.connection == ConnectionStatus::Failed
                && throttle_ok(self.last_sent_ms, input.now_ms)
            {
                events.push(NotificationEvent::ConnectionFailed);
                self.last_sent_ms = Some(input.now_ms);
            }
        }

        self.prev_busy = busy;
        self.prev_error = input.active_error;
        self.prev_session = session_id;
        self.prev_connection = input.connection;
        events
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationTarget {
    Session {
        session_id: String,
    },
    Permission {
        session_id: String,
        request_id: String,
    },
    App,
    Test,
}

const ACTIONS_PERMISSION: [(&str, &str); 3] = [
    ("allow-once", "Allow once"),
    ("deny", "Deny"),
    ("open", "Open"),
];
const ACTIONS_SESSION: [(&str, &str); 1] = [("open", "Open")];
const ACTIONS_NONE: [(&str, &str); 0] = [];

impl NotificationTarget {
    fn actions(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Permission { .. } => &ACTIONS_PERMISSION,
            Self::Session { .. } | Self::App => &ACTIONS_SESSION,
            Self::Test => &ACTIONS_NONE,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationSpec {
    pub key: String,
    pub summary: String,
    pub body: String,
    pub target: NotificationTarget,
    pub permission: bool,
}

/// Build a notification from a policy event. Bodies carry only the sanitized
/// session title and fixed product text; message content and previews never
/// leave the app through notifications.
pub fn notification_spec(event: &NotificationEvent) -> NotificationSpec {
    match event {
        NotificationEvent::TurnFinished { session_id, title } => {
            let title = sanitize_title(title, NOTIFY_TITLE_MAX);
            NotificationSpec {
                key: format!("finished:{session_id}"),
                summary: "Agent finished".to_string(),
                body: format!("{title} finished working. Open RustChamber to review the result."),
                target: NotificationTarget::Session {
                    session_id: session_id.clone(),
                },
                permission: false,
            }
        }
        NotificationEvent::PermissionRequested {
            session_id,
            title,
            request_id,
        } => {
            let title = sanitize_title(title, NOTIFY_TITLE_MAX);
            NotificationSpec {
                key: format!("permission:{session_id}:{request_id}"),
                summary: "Permission needed".to_string(),
                body: format!("{title} is waiting for your approval."),
                target: NotificationTarget::Permission {
                    session_id: session_id.clone(),
                    request_id: request_id.clone(),
                },
                permission: true,
            }
        }
        NotificationEvent::SessionError { session_id, title } => {
            let title = sanitize_title(title, NOTIFY_TITLE_MAX);
            NotificationSpec {
                key: format!("error:{session_id}"),
                summary: "Agent error".to_string(),
                body: format!("{title} reported an error. Open RustChamber to see what happened."),
                target: NotificationTarget::Session {
                    session_id: session_id.clone(),
                },
                permission: false,
            }
        }
        NotificationEvent::ConnectionFailed => NotificationSpec {
            key: "connection-failed".to_string(),
            summary: "Connection lost".to_string(),
            body: "RustChamber lost its connection to the OpenCode server. Open RustChamber to reconnect."
                .to_string(),
            target: NotificationTarget::App,
            permission: false,
        },
    }
}

/// Collapses control characters and whitespace to single spaces and caps the
/// result. Empty input stays empty (unlike [`sanitize_title`]).
fn sanitize_free_text(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::new();
    for character in raw.chars() {
        if character.is_control() || character.is_whitespace() {
            push_space(&mut cleaned);
        } else {
            cleaned.push(character);
        }
    }
    truncate_chars(cleaned.trim(), max_chars)
}

/// Replaces only `{session}`, `{project}`, and `{app}` in a notification
/// template. Every other `{...}` placeholder is left untouched; message text
/// is never available to templates. The substituted values are provided by
/// the caller already sanitized.
pub fn render_notification_template(template: &str, session: &str, project: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            let name = &after[..close];
            let replacement = match name {
                "session" => Some(session),
                "project" => Some(project),
                "app" => Some(NOTIFY_APP_NAME),
                _ => None,
            };
            if let Some(value) = replacement {
                out.push_str(value);
            } else {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
            rest = &after[close + 1..];
        } else {
            out.push('{');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Builds a notification spec honoring the user's custom title/body templates.
/// Defaults match [`notification_spec`] exactly when templates are empty.
pub fn notification_spec_with(
    event: &NotificationEvent,
    templates: &NotificationTemplates,
    project: &str,
) -> NotificationSpec {
    let mut spec = notification_spec(event);
    let title_value = match event {
        NotificationEvent::TurnFinished { title, .. }
        | NotificationEvent::PermissionRequested { title, .. }
        | NotificationEvent::SessionError { title, .. } => sanitize_title(title, NOTIFY_TITLE_MAX),
        NotificationEvent::ConnectionFailed => String::new(),
    };
    let session_value = title_value;
    let project_value = sanitize_free_text(project, 60);
    if !templates.title.trim().is_empty() {
        let rendered = sanitize_free_text(
            &render_notification_template(templates.title.trim(), &session_value, &project_value),
            NOTIFY_TITLE_MAX,
        );
        if !rendered.is_empty() {
            spec.summary = rendered;
        }
    }
    if !templates.body.trim().is_empty() {
        let rendered = sanitize_free_text(
            &render_notification_template(templates.body.trim(), &session_value, &project_value),
            NOTIFY_BODY_MAX,
        );
        if !rendered.is_empty() {
            spec.body = rendered;
        }
    }
    spec
}

pub fn test_notification(templates: &NotificationTemplates) -> NotificationSpec {
    let mut spec = NotificationSpec {
        key: "test".to_string(),
        summary: "RustChamber notifications are on".to_string(),
        body: "RustChamber can alert you when an agent finishes, needs permission, or loses its server connection."
            .to_string(),
        target: NotificationTarget::Test,
        permission: false,
    };
    if !templates.title.trim().is_empty() {
        let rendered = sanitize_free_text(
            &render_notification_template(
                templates.title.trim(),
                "Example session",
                "Example project",
            ),
            NOTIFY_TITLE_MAX,
        );
        if !rendered.is_empty() {
            spec.summary = rendered;
        }
    }
    if !templates.body.trim().is_empty() {
        let rendered = sanitize_free_text(
            &render_notification_template(
                templates.body.trim(),
                "Example session",
                "Example project",
            ),
            NOTIFY_BODY_MAX,
        );
        if !rendered.is_empty() {
            spec.body = rendered;
        }
    }
    spec
}

// ---------------------------------------------------------------------------
// Notification worker
// ---------------------------------------------------------------------------

enum NotifyCommand {
    Show(NotificationSpec),
}

fn notify_sender() -> &'static mpsc::Sender<NotifyCommand> {
    NOTIFY_SENDER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<NotifyCommand>();
        let spawned = std::thread::Builder::new()
            .name("rchamber-notify".into())
            .spawn(move || notify_loop(receiver));
        if let Err(error) = spawned {
            set_notify_error(Some(format!(
                "Could not start the notification worker: {error}"
            )));
        }
        sender
    })
}

fn notify_loop(receiver: mpsc::Receiver<NotifyCommand>) {
    for NotifyCommand::Show(spec) in receiver {
        let spawned = std::thread::Builder::new()
            .name("rchamber-notify-show".into())
            .spawn(move || deliver_notification(spec));
        if let Err(error) = spawned {
            set_notify_error(Some(format!("Could not start a notification: {error}")));
        }
    }
}

fn deliver_notification(spec: NotificationSpec) {
    tracing::debug!(key = %spec.key, permission = spec.permission, "showing desktop notification");
    let mut notification = notify_rust::Notification::new();
    notification
        .appname("RustChamber")
        .summary(&spec.summary)
        .body(&spec.body);
    for (identifier, label) in spec.target.actions() {
        notification.action(identifier, label);
    }
    let timeout = if spec.permission {
        notify_rust::Timeout::Never
    } else {
        notify_rust::Timeout::Milliseconds(NOTIFY_TIMEOUT_MS)
    };
    notification.timeout(timeout);
    match notification.show() {
        Ok(handle) => {
            set_notify_error(None);
            if !spec.target.actions().is_empty() {
                // Blocks this delivery thread only; the worker keeps dispatching.
                handle.wait_for_action(|action| handle_notification_action(&spec.target, action));
            }
        }
        Err(error) => set_notify_error(Some(format!(
            "Desktop notifications could not be shown: {error}"
        ))),
    }
}

fn set_notify_error(error: Option<String>) {
    let mut slot = lock(&NOTIFY_ERROR);
    if *slot != error {
        if let Some(error) = &error {
            tracing::debug!(%error, "notification status changed");
        }
        *slot = error;
    }
}

/// Last notification failure, if any. Shown on the Desktop Integration page.
pub fn last_notification_error() -> Option<String> {
    lock(&NOTIFY_ERROR).clone()
}

fn handle_notification_action(target: &NotificationTarget, action: &str) {
    match target {
        NotificationTarget::Permission {
            session_id,
            request_id,
        } => match action {
            "allow-once" => {
                lock(&PERMISSION_ACTIONS).push(PermissionReply {
                    session_id: session_id.clone(),
                    request_id: request_id.clone(),
                    decision: "once",
                });
                wake_ui(false, false);
            }
            "deny" => {
                lock(&PERMISSION_ACTIONS).push(PermissionReply {
                    session_id: session_id.clone(),
                    request_id: request_id.clone(),
                    decision: "reject",
                });
                wake_ui(false, false);
            }
            "open" | "default" => open_session_link(session_id),
            _ => {}
        },
        NotificationTarget::Session { session_id } => match action {
            "open" | "default" => open_session_link(session_id),
            _ => {}
        },
        NotificationTarget::App => match action {
            "open" | "default" => request_summon(),
            _ => {}
        },
        NotificationTarget::Test => {}
    }
}

fn open_session_link(session_id: &str) {
    let link = format!("rchamber://session/{session_id}");
    if rchamber_ext::parse_session_link(&link).is_some() {
        enqueue_link(link);
    }
    request_summon();
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PermissionReply {
    session_id: String,
    request_id: String,
    decision: &'static str,
}

/// Decisions a desktop notification may send. "always" is deliberately absent:
/// persistent permission changes stay inside the app.
const NOTIFICATION_PERMISSION_DECISIONS: [&str; 2] = ["once", "reject"];

/// Turn a queued notification action into a backend reply only if the decision
/// is one of the two safe values and the request is still pending for that
/// exact session in the model-wide map.
fn permission_reply_action(
    pending: &std::collections::BTreeMap<String, rchamber_app::PendingPermission>,
    reply: &PermissionReply,
) -> Option<Action> {
    if !NOTIFICATION_PERMISSION_DECISIONS.contains(&reply.decision) {
        return None;
    }
    let permission = pending.get(&reply.request_id)?;
    if permission.session_id != reply.session_id {
        return None;
    }
    Some(Action::ReplyPermission {
        session_id: permission.session_id.clone(),
        request_id: permission.request_id.clone(),
        decision: reply.decision.to_string(),
        message: None,
    })
}

/// Close-to-tray only intercepts a real close request while the tray owns an
/// icon and the user did not pick Quit.
fn should_cancel_close(
    close_requested: bool,
    close_to_tray: bool,
    tray_active: bool,
    quit_bypass: bool,
) -> bool {
    close_requested && close_to_tray && tray_active && !quit_bypass
}

// ---------------------------------------------------------------------------
// Summon chord validation (pure)
// ---------------------------------------------------------------------------

/// Validate and canonicalize a summon shortcut.
///
/// Accepts modifiers (Ctrl/Control, Alt/Option, Shift, Cmd/Super/Meta/Win)
/// followed by one key: a letter, digit, F1–F24, or a named navigation/edit
/// key. At least one of Ctrl, Alt, or Cmd is required so the shortcut cannot
/// swallow normal typing, and shortcuts reserved by the host OS are rejected.
pub fn validate_summon_chord(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Enter a shortcut such as Ctrl+Alt+K.".to_string());
    }
    if trimmed.chars().count() > HOTKEY_MAX_CHARS {
        return Err("Shortcut is too long.".to_string());
    }
    let tokens: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    if tokens.iter().any(|token| token.is_empty()) {
        return Err(
            "Shortcut has an empty key or modifier. Use a form like Ctrl+Alt+K.".to_string(),
        );
    }
    let (mut ctrl, mut alt, mut shift, mut meta) = (false, false, false, false);
    let mut key: Option<String> = None;
    for token in tokens {
        let lower = token.to_ascii_lowercase();
        if key.is_some() {
            if is_modifier(&lower) {
                return Err("Put modifiers before the key, for example Ctrl+Alt+K.".to_string());
            }
            return Err("Use exactly one non-modifier key in the shortcut.".to_string());
        }
        match lower.as_str() {
            "ctrl" | "control" => {
                if ctrl {
                    return Err("Modifier is listed twice.".to_string());
                }
                ctrl = true;
            }
            "alt" | "option" | "opt" => {
                if alt {
                    return Err("Modifier is listed twice.".to_string());
                }
                alt = true;
            }
            "shift" => {
                if shift {
                    return Err("Modifier is listed twice.".to_string());
                }
                shift = true;
            }
            "super" | "cmd" | "command" | "meta" | "win" | "windows" => {
                if meta {
                    return Err("Modifier is listed twice.".to_string());
                }
                meta = true;
            }
            _ => {
                let Some(canonical) = canonical_key(token) else {
                    return Err(format!(
                        "Unsupported key \"{token}\". Use a letter, digit, F1–F24, arrows, Space, Enter, Tab, or a navigation key."
                    ));
                };
                key = Some(canonical);
            }
        }
    }
    let Some(key) = key else {
        return Err("Add a key to the shortcut, for example Ctrl+Alt+K.".to_string());
    };
    if !(ctrl || alt || meta) {
        return Err(
            "Add Ctrl, Alt or Cmd so the shortcut does not block normal typing.".to_string(),
        );
    }
    reject_os_reserved(ctrl, alt, shift, meta, &key)?;
    let mut parts: Vec<&str> = Vec::new();
    if ctrl {
        parts.push("ctrl");
    }
    if alt {
        parts.push("alt");
    }
    if shift {
        parts.push("shift");
    }
    if meta {
        parts.push("meta");
    }
    parts.push(&key);
    Ok(parts.join("+"))
}

/// Validate and canonicalize the drop-down (Quake-style) shortcut, rejecting
/// any chord already used by the summon shortcut.
pub fn validate_dropdown_chord(input: &str, summon: Option<&str>) -> Result<String, String> {
    let chord = validate_summon_chord(input)?;
    if let Some(summon) = summon.and_then(|value| validate_summon_chord(value).ok())
        && summon == chord
    {
        return Err(
            "That shortcut is already used by the summon shortcut. Choose another one.".to_string(),
        );
    }
    Ok(chord)
}

/// Window size/position for the drop-down window on a monitor of `monitor`
/// size: the window keeps its width and height when they fit, is centred
/// horizontally and placed at the very top. The monitor origin is estimated
/// from the window's current outer rectangle by snapping to monitor-sized
/// cells, which is exact on single-monitor setups and equal-sized multi-monitor
/// layouts; mixed-size layouts on secondary monitors may be approximate.
pub fn dropdown_geometry(
    monitor: egui::Vec2,
    window: egui::Vec2,
    outer: Option<egui::Rect>,
) -> (egui::Pos2, egui::Vec2) {
    let monitor_w = monitor.x.max(1.0);
    let monitor_h = monitor.y.max(1.0);
    let max_w = (monitor_w - 16.0).max(200.0);
    let max_h = (monitor_h - 16.0).max(160.0);
    let width = window.x.min(max_w).max(360.0_f32.min(max_w));
    let height = window.y.min(max_h).max(240.0_f32.min(max_h));
    let origin = outer.map_or(egui::Pos2::ZERO, |rect| monitor_origin(rect, monitor));
    let x = origin.x + ((monitor_w - width) * 0.5).max(0.0);
    (egui::pos2(x, origin.y), egui::vec2(width, height))
}

fn monitor_origin(outer: egui::Rect, monitor: egui::Vec2) -> egui::Pos2 {
    let center = outer.center();
    let step_x = monitor.x.max(1.0);
    let step_y = monitor.y.max(1.0);
    egui::pos2(
        (center.x / step_x).floor() * step_x,
        (center.y / step_y).floor() * step_y,
    )
}

fn is_modifier(lower: &str) -> bool {
    matches!(
        lower,
        "ctrl"
            | "control"
            | "alt"
            | "option"
            | "opt"
            | "shift"
            | "super"
            | "cmd"
            | "command"
            | "meta"
            | "win"
            | "windows"
    )
}

fn canonical_key(token: &str) -> Option<String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.chars().count() == 1 {
        let character = trimmed.chars().next()?;
        if character.is_ascii_alphabetic() {
            return Some(character.to_ascii_uppercase().to_string());
        }
        if character.is_ascii_digit() {
            return Some(character.to_string());
        }
    }
    if let Some(rest) = lower.strip_prefix("key") {
        let mut chars = rest.chars();
        if let (Some(letter), None) = (chars.next(), chars.next())
            && letter.is_ascii_alphabetic()
        {
            return Some(letter.to_ascii_uppercase().to_string());
        }
    }
    if let Some(rest) = lower.strip_prefix("digit") {
        let mut chars = rest.chars();
        if let (Some(digit), None) = (chars.next(), chars.next())
            && digit.is_ascii_digit()
        {
            return Some(digit.to_string());
        }
    }
    if let Some(rest) = lower.strip_prefix('f')
        && let Ok(number) = rest.parse::<u8>()
        && (1..=24).contains(&number)
        && !rest.starts_with('0')
    {
        return Some(format!("F{number}"));
    }
    let named = match lower.as_str() {
        "space" | "spacebar" => "Space",
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "escape" | "esc" => "Escape",
        "backspace" | "back" => "Backspace",
        "delete" | "del" => "Delete",
        "insert" | "ins" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" | "pgup" | "prior" => "PageUp",
        "pagedown" | "pgdn" | "next" => "PageDown",
        "up" | "arrowup" => "ArrowUp",
        "down" | "arrowdown" => "ArrowDown",
        "left" | "arrowleft" => "ArrowLeft",
        "right" | "arrowright" => "ArrowRight",
        "pause" => "Pause",
        "printscreen" | "prtsc" => "PrintScreen",
        "scrolllock" => "ScrollLock",
        "numlock" => "NumLock",
        "capslock" => "CapsLock",
        "backquote" => "Backquote",
        _ => return None,
    };
    Some(named.to_string())
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn chord_display(ctrl: bool, alt: bool, shift: bool, meta: bool, key: &str) -> String {
    let mut parts = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if meta {
        parts.push("Cmd");
    }
    parts.push(key);
    parts.join("+")
}

#[cfg(target_os = "windows")]
fn reject_os_reserved(
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
    key: &str,
) -> Result<(), String> {
    let _ = shift;
    if meta {
        return Err(
            "Windows reserves most Win-key shortcuts. Use Ctrl or Alt instead of Win/Cmd."
                .to_string(),
        );
    }
    let reserved = match key {
        "Tab" => alt,
        "Escape" => alt || ctrl,
        "F4" => alt,
        "Delete" => ctrl && alt,
        _ => false,
    };
    if reserved {
        return Err(format!(
            "{} is reserved by Windows. Choose another shortcut.",
            chord_display(ctrl, alt, shift, meta, key)
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn reject_os_reserved(
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
    key: &str,
) -> Result<(), String> {
    let reserved = match key {
        "Tab" => meta,
        "Space" => meta && !ctrl && !alt,
        "Q" | "H" | "M" | "W" => meta && !ctrl && !alt,
        "Escape" => meta && alt,
        "3" | "4" | "5" => meta && shift && !ctrl && !alt,
        _ => false,
    };
    if reserved {
        return Err(format!(
            "{} is reserved by macOS. Choose another shortcut.",
            chord_display(ctrl, alt, shift, meta, key)
        ));
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn reject_os_reserved(
    _ctrl: bool,
    _alt: bool,
    _shift: bool,
    _meta: bool,
    _key: &str,
) -> Result<(), String> {
    Ok(())
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HotkeyStatus {
    pub supported: bool,
    /// Canonical chord that is currently registered with the OS.
    pub chord: Option<String>,
    /// Validation or OS registration failure for the configured chord.
    pub error: Option<String>,
}

pub struct State {
    initialized: bool,
    first_tick_done: bool,
    started: Instant,
    tray_requested: bool,
    tray_error: Option<String>,
    hotkey_requested: Option<String>,
    hotkey: HotkeyStatus,
    quake_requested: Option<String>,
    quake_summon_conflict: Option<String>,
    quake_enabled_requested: bool,
    quake_hotkey: HotkeyStatus,
    policy: NotificationPolicy,
    /// Drop-down (Quake-style) window tracking.
    quake_dropped: bool,
    quake_last_outer: Option<egui::Rect>,
    quake_last_inner: Option<egui::Vec2>,
    quake_last_monitor: Option<egui::Vec2>,
    quake_saved_outer: Option<egui::Pos2>,
    quake_saved_inner: Option<egui::Vec2>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    tray: Option<platform::TrayHandle>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    hotkey_manager: Option<global_hotkey::GlobalHotKeyManager>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    hotkey_active: Option<global_hotkey::hotkey::HotKey>,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    quake_hotkey_active: Option<global_hotkey::hotkey::HotKey>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            initialized: false,
            first_tick_done: false,
            started: Instant::now(),
            tray_requested: false,
            tray_error: None,
            hotkey_requested: None,
            hotkey: HotkeyStatus {
                supported: hotkey_supported(),
                chord: None,
                error: None,
            },
            quake_requested: None,
            quake_summon_conflict: None,
            quake_enabled_requested: false,
            quake_hotkey: HotkeyStatus {
                supported: hotkey_supported(),
                chord: None,
                error: None,
            },
            policy: NotificationPolicy::default(),
            quake_dropped: false,
            quake_last_outer: None,
            quake_last_inner: None,
            quake_last_monitor: None,
            quake_saved_outer: None,
            quake_saved_inner: None,
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            tray: None,
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            hotkey_manager: None,
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            hotkey_active: None,
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            quake_hotkey_active: None,
        }
    }
}

impl State {
    pub fn tray_active(&self) -> bool {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            self.tray.is_some()
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            false
        }
    }

    pub fn tray_error(&self) -> Option<String> {
        self.tray_error.clone()
    }

    pub fn hotkey_status(&self) -> HotkeyStatus {
        self.hotkey.clone()
    }

    pub fn quake_hotkey_status(&self) -> HotkeyStatus {
        self.quake_hotkey.clone()
    }

    /// Whether the main window is currently dropped down from the top.
    pub fn quake_dropped(&self) -> bool {
        self.quake_dropped
    }

    /// Send the "Test notification" from the Desktop Integration page, using
    /// the user's custom templates when set.
    pub fn send_test_notification(&self, templates: &NotificationTemplates) {
        if notify_sender()
            .send(NotifyCommand::Show(test_notification(templates)))
            .is_err()
        {
            set_notify_error(Some(
                "Desktop notifications could not be queued.".to_string(),
            ));
        }
    }

    fn apply_tray_presentation(&mut self, presentation: &TrayPresentation) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(tray) = self.tray.as_mut() {
            tray.apply(presentation);
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = presentation;
    }
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

/// Called once from `RustChamber::new` on the main thread.
pub fn init(ctx: &egui::Context, state: &mut State, settings: &Settings) {
    *lock(&REPAINT_CTX) = Some(ctx.clone());
    state.started = Instant::now();
    state.initialized = true;
    state.first_tick_done = false;
    state.policy = NotificationPolicy::default();
    let _ = notify_sender();
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    platform::install_event_handlers();
    reconcile(state, settings);
}

/// Backwards-compatible alias for [`logic`]. `RustChamber::ui` no longer calls
/// this separately because eframe runs `App::logic` immediately before every
/// visible UI pass.
pub fn frame(ctx: &egui::Context, app: &mut RustChamber) {
    tick(ctx, app);
}

/// Per-pass OS integration tick, called from `eframe::App::logic`.
///
/// eframe 0.37 invokes `App::logic` once before every visible `ui` pass and
/// again on its own while the window is hidden or minimized, every time a
/// repaint is requested (the backend wake closure calls
/// `Context::request_repaint`). Running the policy, tray snapshot, and
/// notification-action queue here keeps alerts and Allow once / Deny callbacks
/// working while RustChamber is in the tray, without polling while idle.
pub fn logic(ctx: &egui::Context, app: &mut RustChamber) {
    tick(ctx, app);
}

pub fn shutdown(app: &mut RustChamber) {
    let state = &mut app.os;
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        state.tray = None;
        if let Some(active) = state.hotkey_active.take() {
            ACTIVE_HOTKEY_ID.store(0, Ordering::SeqCst);
            if let Some(manager) = state.hotkey_manager.as_ref() {
                let _ = manager.unregister(active);
            }
        }
        if let Some(active) = state.quake_hotkey_active.take() {
            ACTIVE_QUAKE_HOTKEY_ID.store(0, Ordering::SeqCst);
            if let Some(manager) = state.hotkey_manager.as_ref() {
                let _ = manager.unregister(active);
            }
        }
        state.hotkey_manager = None;
    }
    state.hotkey.chord = None;
    state.quake_hotkey.chord = None;
    *lock(&REPAINT_CTX) = None;
}

fn reconcile(state: &mut State, settings: &Settings) {
    if settings.desktop_tray != state.tray_requested {
        state.tray_requested = settings.desktop_tray;
        if settings.desktop_tray {
            create_tray(state);
        } else {
            remove_tray(state);
        }
    }
    let desired = settings
        .summon_hotkey
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if desired != state.hotkey_requested {
        state.hotkey_requested = desired.clone();
        apply_hotkey(state, desired.clone());
    }
    let summon_conflict = desired
        .as_deref()
        .and_then(|value| validate_summon_chord(value).ok());
    let desired_quake = if settings.quake_enabled {
        settings
            .quake_hotkey
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    } else {
        None
    };
    if desired_quake != state.quake_requested
        || settings.quake_enabled != state.quake_enabled_requested
        || summon_conflict != state.quake_summon_conflict
    {
        state.quake_requested = desired_quake.clone();
        state.quake_enabled_requested = settings.quake_enabled;
        state.quake_summon_conflict = summon_conflict.clone();
        apply_quake_hotkey(state, desired_quake, summon_conflict.as_deref());
    }
}

fn remove_tray(state: &mut State) {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        state.tray = None;
    }
    state.tray_error = None;
}

fn create_tray(state: &mut State) {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let initial = tray_presentation(&SessionStatus::default());
        match platform::create_tray(&initial) {
            Ok(tray) => {
                state.tray = Some(tray);
                state.tray_error = None;
            }
            Err(error) => {
                state.tray = None;
                state.tray_error = Some(error);
            }
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        state.tray_error = None;
    }
}

fn apply_hotkey(state: &mut State, desired: Option<String>) {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        if let Some(active) = state.hotkey_active.take() {
            ACTIVE_HOTKEY_ID.store(0, Ordering::SeqCst);
            if let Some(manager) = state.hotkey_manager.as_ref() {
                let _ = manager.unregister(active);
            }
        }
        state.hotkey.chord = None;
        state.hotkey.error = None;
        let Some(raw) = desired else {
            return;
        };
        let chord = match validate_summon_chord(&raw) {
            Ok(chord) => chord,
            Err(error) => {
                state.hotkey.error = Some(error);
                return;
            }
        };
        if state.hotkey_manager.is_none() {
            match global_hotkey::GlobalHotKeyManager::new() {
                Ok(manager) => state.hotkey_manager = Some(manager),
                Err(error) => {
                    state.hotkey.error = Some(format!("Global shortcuts are unavailable: {error}"));
                    return;
                }
            }
        }
        let hotkey: global_hotkey::hotkey::HotKey = match chord.parse() {
            Ok(hotkey) => hotkey,
            Err(error) => {
                state.hotkey.error = Some(format!("Unsupported shortcut: {error}"));
                return;
            }
        };
        let result = state
            .hotkey_manager
            .as_ref()
            .map(|manager| manager.register(hotkey));
        match result {
            Some(Ok(())) => {
                ACTIVE_HOTKEY_ID.store(hotkey.id(), Ordering::SeqCst);
                state.hotkey_active = Some(hotkey);
                state.hotkey.chord = Some(chord);
            }
            Some(Err(error)) => {
                state.hotkey.error = Some(format!("Could not register {chord}: {error}"));
            }
            None => {}
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (state, desired);
    }
}

fn apply_quake_hotkey(state: &mut State, desired: Option<String>, summon_conflict: Option<&str>) {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        if let Some(active) = state.quake_hotkey_active.take() {
            ACTIVE_QUAKE_HOTKEY_ID.store(0, Ordering::SeqCst);
            if let Some(manager) = state.hotkey_manager.as_ref() {
                let _ = manager.unregister(active);
            }
        }
        state.quake_hotkey.chord = None;
        state.quake_hotkey.error = None;
        let Some(raw) = desired else {
            return;
        };
        if !hotkey_supported() {
            state.quake_hotkey.error =
                Some("Global shortcuts are unavailable on this platform.".to_string());
            return;
        }
        let chord = match validate_dropdown_chord(&raw, summon_conflict) {
            Ok(chord) => chord,
            Err(error) => {
                state.quake_hotkey.error = Some(error);
                return;
            }
        };
        if state.hotkey_manager.is_none() {
            match global_hotkey::GlobalHotKeyManager::new() {
                Ok(manager) => state.hotkey_manager = Some(manager),
                Err(error) => {
                    state.quake_hotkey.error =
                        Some(format!("Global shortcuts are unavailable: {error}"));
                    return;
                }
            }
        }
        let hotkey: global_hotkey::hotkey::HotKey = match chord.parse() {
            Ok(hotkey) => hotkey,
            Err(error) => {
                state.quake_hotkey.error = Some(format!("Unsupported shortcut: {error}"));
                return;
            }
        };
        let result = state
            .hotkey_manager
            .as_ref()
            .map(|manager| manager.register(hotkey));
        match result {
            Some(Ok(())) => {
                ACTIVE_QUAKE_HOTKEY_ID.store(hotkey.id(), Ordering::SeqCst);
                state.quake_hotkey_active = Some(hotkey);
                state.quake_hotkey.chord = Some(chord);
            }
            Some(Err(error)) => {
                state.quake_hotkey.error = Some(format!(
                    "Could not register {chord}: {error}. Another app may already use it."
                ));
            }
            None => {}
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (state, desired, summon_conflict);
    }
}

/// Toggle the main window between dropped down from the top of the current
/// display and hidden. The previous outer position and size are remembered and
/// restored when the window hides again.
pub fn toggle_dropdown(ctx: &egui::Context, app: &mut RustChamber) {
    toggle_dropdown_state(ctx, &mut app.os);
}

fn observe_quake_geometry(state: &mut State, ctx: &egui::Context) {
    if state.quake_dropped {
        return;
    }
    let info = ctx.input(|input| input.viewport().clone());
    if info.minimized.unwrap_or(false) {
        return;
    }
    if let Some(outer) = info.outer_rect
        && outer.width() > 50.0
        && outer.height() > 50.0
    {
        state.quake_last_outer = Some(outer);
    }
    if let Some(inner) = info.inner_rect
        && inner.width() > 50.0
        && inner.height() > 50.0
    {
        state.quake_last_inner = Some(inner.size());
    }
    if let Some(monitor) = info.monitor_size
        && monitor.x > 100.0
        && monitor.y > 100.0
    {
        state.quake_last_monitor = Some(monitor);
    }
}

fn toggle_dropdown_state(ctx: &egui::Context, state: &mut State) {
    if state.quake_dropped {
        // Hide and restore the geometry captured before the first drop.
        send_root(ctx, ViewportCommand::Visible(false));
        if let Some(outer) = state.quake_saved_outer.take() {
            send_root(ctx, ViewportCommand::OuterPosition(outer));
        }
        if let Some(inner) = state.quake_saved_inner.take() {
            send_root(ctx, ViewportCommand::InnerSize(inner));
        }
        state.quake_dropped = false;
        ctx.request_repaint();
        return;
    }
    observe_quake_geometry(state, ctx);
    let info = ctx.input(|input| input.viewport().clone());
    let monitor = info.monitor_size.or(state.quake_last_monitor);
    let saved_outer = info
        .outer_rect
        .map(|rect| rect.min)
        .or_else(|| state.quake_last_outer.map(|rect| rect.min));
    let saved_inner = info
        .inner_rect
        .map(|rect| rect.size())
        .or(state.quake_last_inner);
    let Some(monitor) = monitor else {
        // No monitor metrics on this platform: fall back to showing and
        // focusing the window without repositioning.
        show_and_focus(ctx);
        return;
    };
    let window = saved_inner.unwrap_or(egui::vec2(1320.0, 860.0));
    let outer = info.outer_rect.or(state.quake_last_outer);
    let (position, size) = dropdown_geometry(monitor, window, outer);
    state.quake_saved_outer = saved_outer;
    state.quake_saved_inner = saved_inner;
    state.quake_dropped = true;
    send_root(ctx, ViewportCommand::OuterPosition(position));
    send_root(ctx, ViewportCommand::InnerSize(size));
    send_root(ctx, ViewportCommand::Visible(true));
    send_root(ctx, ViewportCommand::Minimized(false));
    send_root(ctx, ViewportCommand::Focus);
    ctx.request_repaint();
    ctx.request_repaint_after(Duration::from_millis(120));
}

struct Snapshot {
    status: SessionStatus,
    connection: ConnectionStatus,
    active_id: Option<String>,
    active_title: String,
    active_project: String,
    active_error: bool,
    pending: Vec<PendingPermission>,
}

fn collect_snapshot(model: &rchamber_app::AppModel) -> Snapshot {
    let connection = ConnectionStatus::from_connection(&model.connection);
    let active = model.active.as_ref();
    let active_id = active.map(|chat| chat.session.id.clone());
    let active_title = active
        .map(|chat| chat.title().to_string())
        .unwrap_or_default();
    let active_project: String = active
        .map(|chat| {
            model
                .project_for_session(&chat.session)
                .map(|project| project.display_name().to_string())
                .or_else(|| {
                    chat.session.directory().map(|directory| {
                        std::path::Path::new(directory)
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| directory.to_string())
                    })
                })
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let active_error = active.is_some_and(|chat| chat.error.is_some());
    let busy = active.is_some_and(|chat| chat.busy);
    // Pending permissions come from the model-wide map so requests on sessions
    // other than the open one still notify and mark the tray.
    let pending: Vec<PendingPermission> = model
        .pending_permissions
        .values()
        .map(|entry| PendingPermission {
            session_id: entry.session_id.clone(),
            request_id: entry.request_id.clone(),
            title: model
                .session_title(&entry.session_id)
                .unwrap_or_default()
                .to_string(),
        })
        .collect();
    let active_pending_count = active_id
        .as_deref()
        .map(|id| {
            pending
                .iter()
                .filter(|permission| permission.session_id == id)
                .count()
        })
        .unwrap_or(0);
    let pending_sessions: HashSet<&str> = pending
        .iter()
        .map(|permission| permission.session_id.as_str())
        .collect();
    let pending_title = if active_pending_count == 0 {
        pending
            .iter()
            .find(|permission| !permission.title.trim().is_empty())
            .map(|permission| permission.title.clone())
    } else {
        None
    };
    let status = SessionStatus::from_snapshot(
        connection,
        active.map(|_| active_title.as_str()),
        busy,
        active_pending_count,
        pending.len(),
        pending_sessions.len(),
        pending_title.as_deref(),
    );
    Snapshot {
        status,
        connection,
        active_id,
        active_title,
        active_project,
        active_error,
        pending,
    }
}

fn tick(ctx: &egui::Context, app: &mut RustChamber) {
    observe_quake_geometry(&mut app.os, ctx);
    let snapshot = collect_snapshot(&app.model);
    let presentation = tray_presentation(&snapshot.status);
    let focused = ctx.input(|input| input.viewport().focused.unwrap_or(true));
    let minimized = ctx.input(|input| input.viewport().minimized.unwrap_or(false));
    let close_requested = ctx.input(|input| input.viewport().close_requested());

    let mut replies: Vec<Action> = Vec::new();
    let mut begin_new_session = false;
    let mut show_now = false;
    let mut attention_now = false;
    let mut quick_chat_open = false;
    let mut next_session = false;

    {
        let state = &mut app.os;
        if state.initialized && !state.first_tick_done {
            // The event loop is definitely running by the first frame; retry a
            // tray or hotkey registration that failed during `init`.
            state.first_tick_done = true;
            if app.settings.desktop_tray && state.tray_requested && state.tray_error.is_some() {
                create_tray(state);
            }
            if app.settings.summon_hotkey.is_some()
                && state.hotkey_requested.is_some()
                && state.hotkey.chord.is_none()
                && state.hotkey.error.is_some()
            {
                let desired = state.hotkey_requested.clone();
                apply_hotkey(state, desired);
            }
            if app.settings.quake_enabled
                && state.quake_requested.is_some()
                && state.quake_hotkey.chord.is_none()
                && state.quake_hotkey.error.is_some()
            {
                let desired = state.quake_requested.clone();
                let conflict = state.quake_summon_conflict.clone();
                apply_quake_hotkey(state, desired, conflict.as_deref());
            }
        }
        reconcile(state, &app.settings);
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        platform::poll_receiver_events(ctx);
        if QUAKE_TOGGLE.swap(false, Ordering::SeqCst) {
            toggle_dropdown_state(ctx, state);
        }
        if QUICK_CHAT_OPEN.swap(false, Ordering::SeqCst) {
            quick_chat_open = true;
        }
        if NEXT_SESSION_REQUESTED.swap(false, Ordering::SeqCst) {
            next_session = true;
        }

        if WAKE_REQUESTED.swap(false, Ordering::SeqCst) {
            show_now = true;
        }
        if SUMMON_ATTENTION.swap(false, Ordering::SeqCst) {
            attention_now = true;
        }
        if NEW_SESSION_REQUESTED.swap(false, Ordering::SeqCst) {
            begin_new_session = true;
            show_now = true;
        }

        let queued_replies: Vec<PermissionReply> = lock(&PERMISSION_ACTIONS).drain(..).collect();
        for reply in queued_replies {
            // Validate against the model-wide map so Allow once / Deny works for
            // inactive sessions too, and stale or unsafe decisions are dropped.
            if let Some(action) = permission_reply_action(&app.model.pending_permissions, &reply) {
                replies.push(action);
            } else {
                tracing::debug!(
                    request_id = %reply.request_id,
                    "ignored permission notification action: request is no longer pending"
                );
            }
        }

        state.apply_tray_presentation(&presentation);

        let now_ms = state.started.elapsed().as_secs_f64() * 1000.0;
        let active_state = snapshot.active_id.as_deref().map(|id| ActiveSessionState {
            id,
            title: &snapshot.active_title,
            busy: snapshot.status.busy,
        });
        let input = PolicyInput {
            now_ms,
            enabled: app.settings.desktop_notifications,
            focused,
            minimized,
            connection: snapshot.connection,
            active: active_state,
            active_error: snapshot.active_error,
            pending: &snapshot.pending,
        };
        let notification_settings = app.settings.notifications.clone();
        for event in state.policy.evaluate(&input) {
            if !notification_event_enabled(&event, &notification_settings) {
                continue;
            }
            let spec = notification_spec_with(
                &event,
                &notification_settings.templates,
                &snapshot.active_project,
            );
            if notify_sender().send(NotifyCommand::Show(spec)).is_err() {
                set_notify_error(Some(
                    "Desktop notifications could not be queued.".to_string(),
                ));
            }
        }
    }

    for action in replies {
        app.backend.send(action);
    }
    if next_session {
        app.cycle_session(1);
    }
    if quick_chat_open {
        crate::quick_chat::open(ctx, app);
    }
    if show_now {
        show_and_focus(ctx);
    }
    if attention_now && !focused {
        send_root(
            ctx,
            ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational),
        );
    }
    if begin_new_session {
        app.begin_new_session(None);
    }
    if should_cancel_close(
        close_requested,
        app.settings.close_to_tray,
        app.os.tray_active(),
        QUIT_BYPASS.load(Ordering::SeqCst),
    ) {
        send_root(ctx, ViewportCommand::CancelClose);
        send_root(ctx, ViewportCommand::Visible(false));
    }
}

// ---------------------------------------------------------------------------
// Platform tray and global hotkey (Windows and macOS)
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod platform {
    use std::sync::OnceLock;

    use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::*;

    const MENU_OPEN: &str = "rchamber.open";
    const MENU_NEW_SESSION: &str = "rchamber.new-session";
    const MENU_QUICK_CHAT: &str = "rchamber.quick-chat";
    const MENU_NEXT_SESSION: &str = "rchamber.next-session";
    const MENU_QUIT: &str = "rchamber.quit";
    const MENU_STATUS_CONNECTION: &str = "rchamber.status.connection";
    const MENU_STATUS_ACTIVITY: &str = "rchamber.status.activity";

    static HANDLERS: OnceLock<()> = OnceLock::new();

    pub struct TrayHandle {
        icon: TrayIcon,
        status_connection: MenuItem,
        status_activity: MenuItem,
        last: Option<TrayPresentation>,
    }

    impl TrayHandle {
        pub fn apply(&mut self, presentation: &TrayPresentation) {
            if self.last.as_ref() == Some(presentation) {
                return;
            }
            self.status_connection
                .set_text(&presentation.connection_line);
            self.status_activity.set_text(&presentation.activity_line);
            let _ = self.icon.set_tooltip(Some(presentation.tooltip.as_str()));
            self.icon.set_title(presentation.title.as_deref());
            self.last = Some(presentation.clone());
        }
    }

    fn tray_icon_image() -> Option<Icon> {
        let source = crate::app_icon::app_icon();
        let rgba = image::RgbaImage::from_raw(source.width, source.height, source.rgba)?;
        let size = if cfg!(target_os = "macos") { 44 } else { 32 };
        let resized =
            image::imageops::resize(&rgba, size, size, image::imageops::FilterType::Lanczos3);
        Icon::from_rgba(resized.into_raw(), size, size).ok()
    }

    pub fn create_tray(initial: &TrayPresentation) -> Result<TrayHandle, String> {
        let open = MenuItem::with_id(MENU_OPEN, "Open RustChamber", true, None);
        let new_session = MenuItem::with_id(MENU_NEW_SESSION, "New Session", true, None);
        let quick_chat = MenuItem::with_id(MENU_QUICK_CHAT, "Quick Chat", true, None);
        let next_session = MenuItem::with_id(MENU_NEXT_SESSION, "Switch Session", true, None);
        let status_connection = MenuItem::with_id(
            MENU_STATUS_CONNECTION,
            &initial.connection_line,
            false,
            None,
        );
        let status_activity =
            MenuItem::with_id(MENU_STATUS_ACTIVITY, &initial.activity_line, false, None);
        let quit = MenuItem::with_id(MENU_QUIT, "Quit RustChamber", true, None);
        let separator_top = PredefinedMenuItem::separator();
        let separator_bottom = PredefinedMenuItem::separator();
        let menu = Menu::new();
        menu.append_items(&[
            &open as &dyn tray_icon::menu::IsMenuItem,
            &new_session,
            &quick_chat,
            &next_session,
            &separator_top,
            &status_connection,
            &status_activity,
            &separator_bottom,
            &quit,
        ])
        .map_err(|error| format!("Could not build the tray menu: {error}"))?;
        let icon = tray_icon_image()
            .ok_or_else(|| "Could not prepare the tray icon image.".to_string())?;
        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .with_tooltip(initial.tooltip.as_str())
            .with_menu_on_left_click(true)
            .with_menu_on_right_click(true);
        if let Some(title) = initial.title.as_deref() {
            builder = builder.with_title(title);
        }
        let tray = builder
            .build()
            .map_err(|error| format!("Could not create the tray icon: {error}"))?;
        Ok(TrayHandle {
            icon: tray,
            status_connection,
            status_activity,
            last: Some(initial.clone()),
        })
    }

    /// tray-icon and global-hotkey deliver events through process-wide
    /// handlers. Forwarding them straight into the wake path lets a hidden
    /// window respond without waiting for a UI frame; `poll_receiver_events`
    /// keeps the channel-based fallback working in the same frame loop.
    pub fn install_event_handlers() {
        let _ = HANDLERS.get_or_init(|| {
            MenuEvent::set_event_handler(Some(|event: MenuEvent| {
                if let Some(ctx) = repaint_ctx() {
                    handle_menu_event(&ctx, event.id().0.as_str());
                }
            }));
            TrayIconEvent::set_event_handler(Some(|event: TrayIconEvent| {
                if let Some(ctx) = repaint_ctx() {
                    handle_tray_event(&ctx, &event);
                }
            }));
            GlobalHotKeyEvent::set_event_handler(Some(|event: GlobalHotKeyEvent| {
                if let Some(ctx) = repaint_ctx() {
                    handle_hotkey_event(&ctx, &event);
                }
            }));
        });
    }

    pub fn poll_receiver_events(ctx: &egui::Context) {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            handle_menu_event(ctx, event.id().0.as_str());
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            handle_tray_event(ctx, &event);
        }
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            handle_hotkey_event(ctx, &event);
        }
    }

    fn handle_menu_event(ctx: &egui::Context, id: &str) {
        match id {
            MENU_OPEN => show_and_focus(ctx),
            MENU_NEW_SESSION => {
                NEW_SESSION_REQUESTED.store(true, Ordering::SeqCst);
                show_and_focus(ctx);
            }
            MENU_QUICK_CHAT => {
                QUICK_CHAT_OPEN.store(true, Ordering::SeqCst);
                ctx.request_repaint();
            }
            MENU_NEXT_SESSION => {
                NEXT_SESSION_REQUESTED.store(true, Ordering::SeqCst);
                ctx.request_repaint();
            }
            MENU_QUIT => request_quit(ctx),
            _ => {}
        }
    }

    fn handle_tray_event(ctx: &egui::Context, event: &TrayIconEvent) {
        if let TrayIconEvent::DoubleClick {
            button: tray_icon::MouseButton::Left,
            ..
        } = event
        {
            show_and_focus(ctx);
        }
    }

    fn handle_hotkey_event(ctx: &egui::Context, event: &GlobalHotKeyEvent) {
        if event.state() != HotKeyState::Pressed {
            return;
        }
        let quake = ACTIVE_QUAKE_HOTKEY_ID.load(Ordering::SeqCst);
        if quake != 0 && event.id() == quake {
            // The tick applies the toggle so geometry is read from the model pass.
            QUAKE_TOGGLE.store(true, Ordering::SeqCst);
            ctx.request_repaint();
            return;
        }
        let active = ACTIVE_HOTKEY_ID.load(Ordering::SeqCst);
        if active == 0 || event.id() != active {
            return;
        }
        SUMMON_ATTENTION.store(true, Ordering::SeqCst);
        show_and_focus(ctx);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::PermissionRequest;
    use std::collections::BTreeMap;

    const NO_PENDING: &[PendingPermission] = &[];

    fn ready() -> ConnectionStatus {
        ConnectionStatus::Connected
    }

    fn active<'a>(id: &'a str, title: &'a str, busy: bool) -> ActiveSessionState<'a> {
        ActiveSessionState { id, title, busy }
    }

    fn permission(session_id: &str, request_id: &str, title: &str) -> PendingPermission {
        PendingPermission {
            session_id: session_id.into(),
            request_id: request_id.into(),
            title: title.into(),
        }
    }

    fn base_input<'a>(
        now_ms: f64,
        active: Option<ActiveSessionState<'a>>,
        connection: ConnectionStatus,
        pending: &'a [PendingPermission],
    ) -> PolicyInput<'a> {
        PolicyInput {
            now_ms,
            enabled: true,
            focused: false,
            minimized: false,
            connection,
            active,
            active_error: false,
            pending,
        }
    }

    fn app_permission(session_id: &str, request_id: &str) -> rchamber_app::PendingPermission {
        rchamber_app::PendingPermission::from_request(
            PermissionRequest {
                id: request_id.into(),
                session_id: session_id.into(),
                action: "bash".into(),
                resources: vec!["shell".into()],
                save: Vec::new(),
                metadata: None,
                source: None,
                message: Some("Allow bash?".into()),
            },
            1_000.0,
        )
    }

    fn reply_action(action: Option<Action>) -> Option<(String, String, String)> {
        match action {
            Some(Action::ReplyPermission {
                session_id,
                request_id,
                decision,
                message: _,
            }) => Some((session_id, request_id, decision)),
            None => None,
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn tray_status_maps_connection_states() {
        assert_eq!(
            ConnectionStatus::from_connection(&Connection::Ready),
            ConnectionStatus::Connected
        );
        assert_eq!(
            ConnectionStatus::from_connection(&Connection::Connecting),
            ConnectionStatus::Connecting
        );
        assert_eq!(
            ConnectionStatus::from_connection(&Connection::Reconnecting("later".into())),
            ConnectionStatus::Reconnecting
        );
        assert_eq!(
            ConnectionStatus::from_connection(&Connection::Failed("no".into())),
            ConnectionStatus::Failed
        );
        assert_eq!(
            ConnectionStatus::from_connection(&Connection::Disconnected),
            ConnectionStatus::Disconnected
        );
        let presentation = tray_presentation(&SessionStatus::default());
        assert_eq!(presentation.connection_line, "Disconnected");
        assert_eq!(presentation.activity_line, "No active session");
        assert!(!presentation.needs_attention);
        assert!(presentation.tooltip.contains("Disconnected"));
        assert!(presentation.title.is_none());
    }

    #[test]
    fn tray_status_reports_busy_idle_and_permission_attention() {
        let busy = SessionStatus::from_parts(&Connection::Ready, Some("Fix build"), true, 0);
        let presentation = tray_presentation(&busy);
        assert_eq!(presentation.connection_line, "Connected");
        assert_eq!(presentation.activity_line, "Working — Fix build");
        assert_eq!(presentation.title.as_deref(), Some("•"));
        assert!(presentation.busy);
        assert!(!presentation.needs_attention);

        let idle = SessionStatus::from_parts(&Connection::Ready, Some("Fix build"), false, 0);
        let presentation = tray_presentation(&idle);
        assert_eq!(presentation.activity_line, "Idle — Fix build");
        assert!(presentation.title.is_none());
        assert!(!presentation.busy);

        let waiting = SessionStatus::from_parts(&Connection::Ready, Some("Fix build"), true, 2);
        let presentation = tray_presentation(&waiting);
        assert_eq!(
            presentation.activity_line,
            "Needs permission (2) — Fix build"
        );
        assert_eq!(presentation.title.as_deref(), Some("!"));
        assert!(presentation.needs_attention);

        let failed = SessionStatus::from_parts(&Connection::Failed("down".into()), None, false, 0);
        let presentation = tray_presentation(&failed);
        assert_eq!(presentation.connection_line, "Connection failed");
        assert!(presentation.needs_attention);
    }

    #[test]
    fn tray_status_reflects_pending_permissions_from_other_sessions() {
        let other = SessionStatus::from_snapshot(
            ready(),
            Some("Fix build"),
            false,
            0,
            1,
            1,
            Some("Review PR"),
        );
        let presentation = tray_presentation(&other);
        assert_eq!(
            presentation.activity_line,
            "Needs permission — Review PR (another session)"
        );
        assert_eq!(presentation.title.as_deref(), Some("!"));
        assert!(presentation.needs_attention);
        assert!(!presentation.busy);
        assert!(
            presentation
                .tooltip
                .contains("Needs permission — Review PR (another session)")
        );

        let multi = SessionStatus::from_snapshot(ready(), None, false, 0, 3, 2, Some("Review PR"));
        let presentation = tray_presentation(&multi);
        assert_eq!(
            presentation.activity_line,
            "Needs permission (2 sessions) — Review PR"
        );
        assert_eq!(presentation.title.as_deref(), Some("!"));
        assert!(presentation.needs_attention);

        let active_and_other =
            SessionStatus::from_snapshot(ready(), Some("Fix build"), true, 1, 2, 2, None);
        let presentation = tray_presentation(&active_and_other);
        assert_eq!(
            presentation.activity_line,
            "Needs permission — Fix build (+1 other session)"
        );
        assert_eq!(presentation.title.as_deref(), Some("!"));
        assert!(presentation.busy);
        assert!(presentation.needs_attention);

        let untitled = SessionStatus::from_snapshot(ready(), None, false, 0, 1, 1, None);
        let presentation = tray_presentation(&untitled);
        assert_eq!(presentation.activity_line, "Needs permission");
        assert_eq!(presentation.title.as_deref(), Some("!"));
        assert!(presentation.needs_attention);
    }

    #[test]
    fn tray_tooltip_and_activity_stay_short_and_single_line() {
        let raw = format!("Build\nphase\t{}\u{0007}", "x".repeat(200));
        let status = SessionStatus::from_parts(&Connection::Ready, Some(&raw), false, 0);
        let presentation = tray_presentation(&status);
        assert!(!presentation.activity_line.contains('\n'));
        assert!(!presentation.activity_line.contains('\t'));
        assert!(!presentation.activity_line.contains('\u{0007}'));
        assert!(
            presentation.activity_line.chars().count()
                <= "Idle — ".chars().count() + TRAY_TITLE_MAX
        );
        assert!(presentation.tooltip.chars().count() <= TRAY_TOOLTIP_MAX);
        assert!(presentation.tooltip.starts_with("RustChamber — "));

        let raw_pending = format!("Review\n{}\u{0007}", "y".repeat(200));
        let pending = [permission("ses_b", "req_b", &raw_pending)];
        let status = SessionStatus::from_snapshot(
            ready(),
            Some("Fix build"),
            false,
            0,
            pending.len(),
            1,
            Some(&raw_pending),
        );
        let presentation = tray_presentation(&status);
        assert!(!presentation.activity_line.contains('\n'));
        assert!(!presentation.activity_line.contains('\u{0007}'));
        assert!(presentation.tooltip.chars().count() <= TRAY_TOOLTIP_MAX);
    }

    #[test]
    fn notification_policy_notifies_when_background_turn_finishes() {
        let mut policy = NotificationPolicy::default();
        let baseline = base_input(
            0.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        assert!(policy.evaluate(&baseline).is_empty());

        let finished = base_input(
            1_000.0,
            Some(active("ses_a", "Fix build", false)),
            ready(),
            NO_PENDING,
        );
        let events = policy.evaluate(&finished);
        assert_eq!(
            events,
            vec![NotificationEvent::TurnFinished {
                session_id: "ses_a".into(),
                title: "Fix build".into(),
            }]
        );
        // Repeating the same idle snapshot never emits twice.
        assert!(policy.evaluate(&finished).is_empty());
    }

    #[test]
    fn notification_policy_stays_quiet_while_focused_for_finished_turns() {
        let mut policy = NotificationPolicy::default();
        let mut baseline = base_input(
            0.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        baseline.focused = true;
        assert!(policy.evaluate(&baseline).is_empty());
        let mut finished = base_input(
            1_000.0,
            Some(active("ses_a", "Fix build", false)),
            ready(),
            NO_PENDING,
        );
        finished.focused = true;
        assert!(policy.evaluate(&finished).is_empty());
    }

    #[test]
    fn notification_policy_treats_minimized_as_background() {
        let mut policy = NotificationPolicy::default();
        let mut baseline = base_input(
            0.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        baseline.focused = true;
        baseline.minimized = true;
        assert!(policy.evaluate(&baseline).is_empty());
        let mut finished = base_input(
            1_000.0,
            Some(active("ses_a", "Fix build", false)),
            ready(),
            NO_PENDING,
        );
        finished.focused = true;
        finished.minimized = true;
        assert_eq!(policy.evaluate(&finished).len(), 1);
    }

    #[test]
    fn notification_policy_notifies_permission_once_and_clears_when_resolved() {
        let mut policy = NotificationPolicy::default();
        let mut baseline = base_input(
            0.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        baseline.focused = true;
        assert!(policy.evaluate(&baseline).is_empty());

        let first = [permission("ses_a", "req_1", "Fix build")];
        let mut waiting = base_input(
            100.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            &first,
        );
        waiting.focused = true;
        let events = policy.evaluate(&waiting);
        assert_eq!(
            events,
            vec![NotificationEvent::PermissionRequested {
                session_id: "ses_a".into(),
                title: "Fix build".into(),
                request_id: "req_1".into(),
            }]
        );
        assert!(policy.evaluate(&waiting).is_empty());

        // Resolve, then a new permission id must notify again even while focused.
        let resolved = base_input(
            200.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        assert!(policy.evaluate(&resolved).is_empty());
        let second = [permission("ses_a", "req_2", "Fix build")];
        let mut waiting_again = base_input(
            300.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            &second,
        );
        waiting_again.focused = true;
        let events = policy.evaluate(&waiting_again);
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            NotificationEvent::PermissionRequested { request_id, .. } if request_id == "req_2"
        ));
    }

    #[test]
    fn notification_policy_notifies_for_inactive_session_permission_even_when_focused() {
        let mut policy = NotificationPolicy::default();
        let mut baseline = base_input(
            0.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        baseline.focused = true;
        assert!(policy.evaluate(&baseline).is_empty());

        let pending = [permission("ses_b", "req_b", "Review PR")];
        let mut waiting = base_input(
            100.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            &pending,
        );
        waiting.focused = true;
        let events = policy.evaluate(&waiting);
        assert_eq!(
            events,
            vec![NotificationEvent::PermissionRequested {
                session_id: "ses_b".into(),
                title: "Review PR".into(),
                request_id: "req_b".into(),
            }]
        );
        // Repeating the snapshot across an extra pass never double-notifies.
        assert!(policy.evaluate(&waiting).is_empty());

        let spec = notification_spec(&events[0]);
        assert_eq!(spec.summary, "Permission needed");
        assert_eq!(spec.body, "Review PR is waiting for your approval.");
        assert_eq!(
            spec.target,
            NotificationTarget::Permission {
                session_id: "ses_b".into(),
                request_id: "req_b".into(),
            }
        );
        let labels: Vec<&str> = spec
            .target
            .actions()
            .iter()
            .map(|(_, label)| *label)
            .collect();
        assert_eq!(labels, vec!["Allow once", "Deny", "Open"]);

        // Resolving clears the key, so asking again notifies again.
        let resolved = base_input(
            200.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        assert!(policy.evaluate(&resolved).is_empty());
        let mut again = base_input(
            300.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            &pending,
        );
        again.focused = true;
        assert_eq!(
            policy.evaluate(&again),
            vec![NotificationEvent::PermissionRequested {
                session_id: "ses_b".into(),
                title: "Review PR".into(),
                request_id: "req_b".into(),
            }]
        );
    }

    #[test]
    fn notification_policy_reports_each_new_permission_once_across_sessions() {
        let mut policy = NotificationPolicy::default();
        let first = [permission("ses_a", "req_a1", "Fix build")];
        let baseline = base_input(0.0, None, ready(), &first);
        assert!(policy.evaluate(&baseline).is_empty());

        let expanded = [
            permission("ses_a", "req_a1", "Fix build"),
            permission("ses_b", "req_b1", "Review PR"),
            permission("ses_c", "req_c1", "Docs"),
        ];
        let events = policy.evaluate(&base_input(100.0, None, ready(), &expanded));
        assert_eq!(
            events,
            vec![
                NotificationEvent::PermissionRequested {
                    session_id: "ses_b".into(),
                    title: "Review PR".into(),
                    request_id: "req_b1".into(),
                },
                NotificationEvent::PermissionRequested {
                    session_id: "ses_c".into(),
                    title: "Docs".into(),
                    request_id: "req_c1".into(),
                },
            ]
        );
        assert!(
            policy
                .evaluate(&base_input(200.0, None, ready(), &expanded))
                .is_empty()
        );

        // Duplicate entries in one snapshot collapse to a single alert.
        let mut duplicate_policy = NotificationPolicy::default();
        let empty = base_input(0.0, None, ready(), NO_PENDING);
        assert!(duplicate_policy.evaluate(&empty).is_empty());
        let duplicated = [
            permission("ses_d", "req_d1", "Deploy"),
            permission("ses_d", "req_d1", "Deploy"),
        ];
        let events = duplicate_policy.evaluate(&base_input(100.0, None, ready(), &duplicated));
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn notification_policy_does_not_report_session_switch_as_finished_turn() {
        let mut policy = NotificationPolicy::default();
        let baseline = base_input(
            0.0,
            Some(active("ses_a", "First", true)),
            ready(),
            NO_PENDING,
        );
        assert!(policy.evaluate(&baseline).is_empty());
        let switched = base_input(
            1_000.0,
            Some(active("ses_b", "Second", false)),
            ready(),
            NO_PENDING,
        );
        assert!(policy.evaluate(&switched).is_empty());
    }

    #[test]
    fn notification_policy_throttles_background_events() {
        let mut policy = NotificationPolicy::default();
        let baseline = base_input(0.0, Some(active("ses_a", "Fix", true)), ready(), NO_PENDING);
        assert!(policy.evaluate(&baseline).is_empty());

        // Connection failure at t=1000 while backgrounded emits.
        let failed = base_input(
            1_000.0,
            Some(active("ses_a", "Fix", true)),
            ConnectionStatus::Failed,
            NO_PENDING,
        );
        assert_eq!(
            policy.evaluate(&failed),
            vec![NotificationEvent::ConnectionFailed]
        );

        // Turn finishing 500 ms later is inside the throttle window.
        let finished = base_input(
            1_500.0,
            Some(active("ses_a", "Fix", false)),
            ConnectionStatus::Failed,
            NO_PENDING,
        );
        assert!(policy.evaluate(&finished).is_empty());

        // A fresh busy -> idle transition after the window emits again.
        let busy_again = base_input(
            1_600.0,
            Some(active("ses_a", "Fix", true)),
            ready(),
            NO_PENDING,
        );
        assert!(policy.evaluate(&busy_again).is_empty());
        let finished_later = base_input(
            4_500.0,
            Some(active("ses_a", "Fix", false)),
            ready(),
            NO_PENDING,
        );
        assert_eq!(
            policy.evaluate(&finished_later),
            vec![NotificationEvent::TurnFinished {
                session_id: "ses_a".into(),
                title: "Fix".into(),
            }]
        );
    }

    #[test]
    fn notification_policy_dedupes_connection_failure_until_recovered() {
        let mut policy = NotificationPolicy::default();
        let baseline = base_input(0.0, None, ready(), NO_PENDING);
        assert!(policy.evaluate(&baseline).is_empty());

        let failed = base_input(1_000.0, None, ConnectionStatus::Failed, NO_PENDING);
        assert_eq!(
            policy.evaluate(&failed),
            vec![NotificationEvent::ConnectionFailed]
        );
        let still_failed = base_input(6_000.0, None, ConnectionStatus::Failed, NO_PENDING);
        assert!(policy.evaluate(&still_failed).is_empty());

        let recovered = base_input(7_000.0, None, ready(), NO_PENDING);
        assert!(policy.evaluate(&recovered).is_empty());
        let failed_again = base_input(11_000.0, None, ConnectionStatus::Failed, NO_PENDING);
        assert_eq!(
            policy.evaluate(&failed_again),
            vec![NotificationEvent::ConnectionFailed]
        );
    }

    #[test]
    fn notification_policy_respects_disabled_setting() {
        let mut policy = NotificationPolicy::default();
        let mut baseline = base_input(0.0, Some(active("ses_a", "Fix", true)), ready(), NO_PENDING);
        baseline.enabled = false;
        assert!(policy.evaluate(&baseline).is_empty());
        let mut finished = base_input(
            1_000.0,
            Some(active("ses_a", "Fix", false)),
            ready(),
            NO_PENDING,
        );
        finished.enabled = false;
        assert!(policy.evaluate(&finished).is_empty());
        let pending = [permission("ses_b", "req_1", "Other")];
        let mut waiting = base_input(
            2_000.0,
            Some(active("ses_a", "Fix", false)),
            ready(),
            &pending,
        );
        waiting.enabled = false;
        assert!(policy.evaluate(&waiting).is_empty());

        // Re-enabling does not replay a request that was already pending while
        // notifications were off.
        let mut enabled_again = waiting;
        enabled_again.enabled = true;
        enabled_again.now_ms = 2_100.0;
        assert!(policy.evaluate(&enabled_again).is_empty());
    }

    #[test]
    fn permission_reply_action_requires_pending_request_and_safe_decision() {
        let mut pending = BTreeMap::new();
        pending.insert("req_a".into(), app_permission("ses_a", "req_a"));
        pending.insert("req_b".into(), app_permission("ses_b", "req_b"));

        let allow = PermissionReply {
            session_id: "ses_a".into(),
            request_id: "req_a".into(),
            decision: "once",
        };
        assert_eq!(
            reply_action(permission_reply_action(&pending, &allow)),
            Some(("ses_a".into(), "req_a".into(), "once".into()))
        );

        let deny = PermissionReply {
            session_id: "ses_b".into(),
            request_id: "req_b".into(),
            decision: "reject",
        };
        assert_eq!(
            reply_action(permission_reply_action(&pending, &deny)),
            Some(("ses_b".into(), "req_b".into(), "reject".into()))
        );

        // Persistent "always" is never allowed from a notification.
        let always = PermissionReply {
            session_id: "ses_a".into(),
            request_id: "req_a".into(),
            decision: "always",
        };
        assert!(permission_reply_action(&pending, &always).is_none());

        // A forged or cross-session action cannot answer another session's request.
        let forged = PermissionReply {
            session_id: "ses_b".into(),
            request_id: "req_a".into(),
            decision: "once",
        };
        assert!(permission_reply_action(&pending, &forged).is_none());

        let unknown = PermissionReply {
            session_id: "ses_a".into(),
            request_id: "req_missing".into(),
            decision: "once",
        };
        assert!(permission_reply_action(&pending, &unknown).is_none());

        // Once the request leaves the map (answered in-app or resolved), the
        // queued notification action is dropped.
        pending.remove("req_a");
        assert!(permission_reply_action(&pending, &allow).is_none());
    }

    #[test]
    fn close_to_tray_only_intercepts_real_closes_without_quit_bypass() {
        assert!(should_cancel_close(true, true, true, false));
        assert!(!should_cancel_close(false, true, true, false));
        assert!(!should_cancel_close(true, false, true, false));
        assert!(!should_cancel_close(true, true, false, false));
        assert!(!should_cancel_close(true, true, true, true));
    }

    #[test]
    fn notification_bodies_use_only_sanitized_session_title() {
        let long_title = format!("Refactor\n\tsecret-looking\u{0007} {}", "a".repeat(200));
        let finished = notification_spec(&NotificationEvent::TurnFinished {
            session_id: "ses_a".into(),
            title: long_title.clone(),
        });
        assert_eq!(finished.summary, "Agent finished");
        assert!(!finished.body.contains('\n'));
        assert!(!finished.body.contains('\t'));
        assert!(!finished.body.contains('\u{0007}'));
        let sanitized = sanitize_title(&long_title, NOTIFY_TITLE_MAX);
        assert!(sanitized.chars().count() <= NOTIFY_TITLE_MAX);
        assert!(sanitized.ends_with('…'));
        assert!(finished.body.starts_with(&sanitized));
        assert!(!finished.permission);
        assert_eq!(finished.target.actions().len(), 1);
        assert_eq!(finished.target.actions()[0], ("open", "Open"));

        let permission = notification_spec(&NotificationEvent::PermissionRequested {
            session_id: "ses_a".into(),
            title: "   ".into(),
            request_id: "req_9".into(),
        });
        assert_eq!(permission.summary, "Permission needed");
        assert!(permission.body.starts_with("Untitled session"));
        assert!(permission.permission);
        let labels: Vec<&str> = permission
            .target
            .actions()
            .iter()
            .map(|(_, label)| *label)
            .collect();
        assert_eq!(labels, vec!["Allow once", "Deny", "Open"]);
        assert!(!labels.iter().any(|label| label.contains("always")));
        assert_eq!(
            permission.target,
            NotificationTarget::Permission {
                session_id: "ses_a".into(),
                request_id: "req_9".into(),
            }
        );

        let connection = notification_spec(&NotificationEvent::ConnectionFailed);
        assert!(!connection.body.contains('\n'));
        assert_eq!(connection.target, NotificationTarget::App);
        assert!(
            test_notification(&NotificationTemplates::default())
                .target
                .actions()
                .is_empty()
        );
    }

    #[test]
    fn notification_toggles_gate_each_event_kind() {
        let mut settings = NotificationSettings::default();
        assert!(settings.turns && settings.permissions && settings.errors && settings.connection);
        let finished = NotificationEvent::TurnFinished {
            session_id: "ses_a".into(),
            title: "Fix".into(),
        };
        let permission = NotificationEvent::PermissionRequested {
            session_id: "ses_a".into(),
            title: "Fix".into(),
            request_id: "req_1".into(),
        };
        let error = NotificationEvent::SessionError {
            session_id: "ses_a".into(),
            title: "Fix".into(),
        };
        let connection = NotificationEvent::ConnectionFailed;
        for event in [&finished, &permission, &error, &connection] {
            assert!(notification_event_enabled(event, &settings));
        }
        settings.turns = false;
        assert!(!notification_event_enabled(&finished, &settings));
        assert!(notification_event_enabled(&permission, &settings));
        settings.permissions = false;
        assert!(!notification_event_enabled(&permission, &settings));
        settings.errors = false;
        assert!(!notification_event_enabled(&error, &settings));
        settings.connection = false;
        assert!(!notification_event_enabled(&connection, &settings));
    }

    #[test]
    fn notification_templates_interpolate_only_allowed_placeholders() {
        assert_eq!(
            render_notification_template(
                "{app}: {session} in {project}",
                "Fix build",
                "rustchamber"
            ),
            "RustChamber: Fix build in rustchamber"
        );
        // Unknown placeholders and message-content names stay literal.
        assert_eq!(
            render_notification_template("{message} {prompt} {session}", "Fix", "app"),
            "{message} {prompt} Fix"
        );
        let templates = NotificationTemplates {
            title: "{app} · {project}".into(),
            body: "{session} finished. \n{unknown}".into(),
        };
        let spec = notification_spec_with(
            &NotificationEvent::TurnFinished {
                session_id: "ses_a".into(),
                title: "Refactor\nsecret".into(),
            },
            &templates,
            "rustchamber",
        );
        assert_eq!(spec.summary, "RustChamber · rustchamber");
        assert!(spec.body.starts_with("Refactor secret finished."));
        assert!(spec.body.contains("{unknown}"));
        assert!(!spec.body.contains('\n'));

        // Empty templates reproduce the built-in copy exactly.
        let default_spec = notification_spec_with(
            &NotificationEvent::TurnFinished {
                session_id: "ses_a".into(),
                title: "Fix".into(),
            },
            &NotificationTemplates::default(),
            "",
        );
        assert_eq!(
            default_spec,
            notification_spec(&NotificationEvent::TurnFinished {
                session_id: "ses_a".into(),
                title: "Fix".into(),
            })
        );

        // Test notifications honor custom templates too.
        let custom = test_notification(&templates);
        assert_eq!(custom.summary, "RustChamber · Example project");
    }

    #[test]
    fn notification_policy_notifies_once_when_a_turn_errors_in_background() {
        let mut policy = NotificationPolicy::default();
        let baseline = base_input(
            0.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        assert!(policy.evaluate(&baseline).is_empty());

        let mut errored = base_input(
            1_000.0,
            Some(active("ses_a", "Fix build", false)),
            ready(),
            NO_PENDING,
        );
        errored.active_error = true;
        let events = policy.evaluate(&errored);
        assert_eq!(
            events,
            vec![NotificationEvent::SessionError {
                session_id: "ses_a".into(),
                title: "Fix build".into(),
            }]
        );
        assert!(policy.evaluate(&errored).is_empty());

        // Clearing the error rearms the transition.
        let mut cleared = base_input(
            5_000.0,
            Some(active("ses_a", "Fix build", true)),
            ready(),
            NO_PENDING,
        );
        cleared.active_error = false;
        assert!(policy.evaluate(&cleared).is_empty());
        let mut again = base_input(
            9_000.0,
            Some(active("ses_a", "Fix build", false)),
            ready(),
            NO_PENDING,
        );
        again.active_error = true;
        assert_eq!(
            policy.evaluate(&again),
            vec![NotificationEvent::SessionError {
                session_id: "ses_a".into(),
                title: "Fix build".into(),
            }]
        );
    }

    #[test]
    fn sanitize_title_strips_controls_and_caps_length() {
        assert_eq!(sanitize_title("", 80), "Untitled session");
        assert_eq!(sanitize_title("  hello\tworld\n ", 80), "hello world");
        assert_eq!(sanitize_title("abcdef", 4), "abc…");
        assert_eq!(sanitize_title("abcd", 4), "abcd");
    }

    #[test]
    fn summon_chord_normalizes_common_forms() {
        assert_eq!(
            validate_summon_chord("Ctrl+Alt+K").as_deref(),
            Ok("ctrl+alt+K")
        );
        assert_eq!(
            validate_summon_chord("  ctrl + shift + space ").as_deref(),
            Ok("ctrl+shift+Space")
        );
        assert_eq!(
            validate_summon_chord("Alt+Space").as_deref(),
            Ok("alt+Space")
        );
        assert_eq!(
            validate_summon_chord("Control+Option+F5").as_deref(),
            Ok("ctrl+alt+F5")
        );
        assert_eq!(
            validate_summon_chord("Shift+Ctrl+Up").as_deref(),
            Ok("ctrl+shift+ArrowUp")
        );
        assert_eq!(
            validate_summon_chord("Ctrl+Alt+1").as_deref(),
            Ok("ctrl+alt+1")
        );
    }

    #[test]
    fn summon_chord_rejects_unsafe_or_malformed_input() {
        assert!(validate_summon_chord("").is_err());
        assert!(validate_summon_chord("   ").is_err());
        assert!(validate_summon_chord("K").is_err());
        assert!(validate_summon_chord("Shift+K").is_err());
        assert!(validate_summon_chord("Ctrl+Alt").is_err());
        assert!(validate_summon_chord("Ctrl+Alt+K+J").is_err());
        assert!(validate_summon_chord("Ctrl+Alt+K+Shift").is_err());
        assert!(validate_summon_chord("Ctrl++K").is_err());
        assert!(validate_summon_chord("Ctrl+Ctrl+K").is_err());
        assert!(validate_summon_chord("Ctrl+Alt+NoSuchKey").is_err());
        assert!(validate_summon_chord("Ctrl+Alt+F25").is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn summon_chord_rejects_windows_reserved_shortcuts() {
        assert!(validate_summon_chord("Alt+Tab").is_err());
        assert!(validate_summon_chord("Alt+F4").is_err());
        assert!(validate_summon_chord("Ctrl+Escape").is_err());
        assert!(validate_summon_chord("Ctrl+Alt+Delete").is_err());
        assert!(validate_summon_chord("Super+Shift+K").is_err());
        assert!(validate_summon_chord("Ctrl+Alt+Shift+K").is_ok());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn summon_chord_rejects_macos_reserved_shortcuts() {
        assert!(validate_summon_chord("Cmd+Space").is_err());
        assert!(validate_summon_chord("Cmd+Tab").is_err());
        assert!(validate_summon_chord("Cmd+Q").is_err());
        assert!(validate_summon_chord("Cmd+Option+Escape").is_err());
        assert_eq!(
            validate_summon_chord("Cmd+Shift+K").as_deref(),
            Ok("shift+meta+K")
        );
        assert!(validate_summon_chord("Ctrl+Alt+K").is_ok());
    }

    #[test]
    fn launch_links_queue_and_drain_once() {
        enqueue_link("rchamber://session/ses_launch_a".into());
        enqueue_link("rchamber://session/ses_launch_b".into());
        let links = drain_links();
        assert_eq!(
            links,
            vec![
                "rchamber://session/ses_launch_a".to_string(),
                "rchamber://session/ses_launch_b".to_string()
            ]
        );
        assert!(drain_links().is_empty());
    }

    #[test]
    fn launch_workspace_round_trips() {
        set_launch_workspace("  ".into());
        assert!(launch_workspace().is_none());
        set_launch_workspace("D:\\Projects\\demo".into());
        assert_eq!(launch_workspace().as_deref(), Some("D:\\Projects\\demo"));
        *lock(&LAUNCH_WORKSPACE) = None;
    }

    #[test]
    fn dropdown_chord_validates_and_conflicts_with_summon() {
        let canonical = validate_summon_chord("Ctrl+Alt+Q").unwrap();
        assert_eq!(
            validate_dropdown_chord(" ctrl + alt + q ", None).as_deref(),
            Ok(canonical.as_str())
        );
        let conflict = validate_dropdown_chord("Ctrl+Alt+Q", Some("Ctrl+Alt+Q")).unwrap_err();
        assert!(conflict.contains("summon shortcut"));
        assert_eq!(
            validate_dropdown_chord("Ctrl+Alt+Q", Some("ctrl+alt+space")).as_deref(),
            Ok(canonical.as_str())
        );
        assert!(validate_dropdown_chord("q", Some("Ctrl+Alt+Space")).is_err());
        assert!(validate_dropdown_chord("Ctrl+Alt+Q", Some("not a chord")).is_ok());
    }

    #[test]
    fn dropdown_geometry_centres_at_the_top_and_clamps_to_the_monitor() {
        let (position, size) =
            dropdown_geometry(egui::vec2(1920.0, 1080.0), egui::vec2(1200.0, 800.0), None);
        assert_eq!(position, egui::pos2(360.0, 0.0));
        assert_eq!(size, egui::vec2(1200.0, 800.0));

        let (position, size) =
            dropdown_geometry(egui::vec2(1920.0, 1080.0), egui::vec2(2600.0, 1400.0), None);
        assert_eq!(position, egui::pos2(8.0, 0.0));
        assert_eq!(size, egui::vec2(1904.0, 1064.0));

        // Secondary monitor to the right of a same-sized primary display.
        let secondary =
            egui::Rect::from_min_size(egui::pos2(2100.0, 80.0), egui::vec2(1320.0, 860.0));
        let (position, size) = dropdown_geometry(
            egui::vec2(1920.0, 1080.0),
            egui::vec2(1200.0, 900.0),
            Some(secondary),
        );
        assert_eq!(position, egui::pos2(2280.0, 0.0));
        assert_eq!(size, egui::vec2(1200.0, 900.0));

        // A monitor positioned to the left of the primary display.
        let left = egui::Rect::from_min_size(egui::pos2(-1900.0, 40.0), egui::vec2(1320.0, 860.0));
        let (position, _) = dropdown_geometry(
            egui::vec2(1920.0, 1080.0),
            egui::vec2(1200.0, 800.0),
            Some(left),
        );
        assert_eq!(position, egui::pos2(-1560.0, 0.0));
    }

    #[test]
    fn quake_state_starts_visible_and_unregistered() {
        let state = State::default();
        assert!(!state.quake_dropped());
        assert_eq!(state.quake_hotkey_status().chord, None);
        assert_eq!(state.quake_hotkey_status().error, None);
        assert_eq!(state.quake_hotkey_status().supported, hotkey_supported());
    }
}
