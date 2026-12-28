//! First-run onboarding sheet and boot recovery card.
//!
//! The pure stage/gating/recovery helpers live at the top of this module and
//! are unit tested. The egui drawing functions use only existing theme tokens,
//! widgets and icons; all checks come from backend events (the UI never probes
//! a server or runs a binary itself).

use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Layout, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};
use rchamber_api::ProbeStatus;
use rchamber_app::{
    Action, AppModel, BootOutcome, BootTarget, CliStatus, Connection, ConnectionDraft,
    ConnectionKind, ToastKind,
};

use crate::app::{ConnectionDialogState, RustChamber};
use crate::icons::{self, Icon};
use crate::logo;
use crate::overlay;
use crate::persist::Settings;
use crate::theme::{self, Palette};
use crate::widgets;

pub const COPY_WELCOME_TITLE: &str = "Welcome to RustChamber";
pub const COPY_WELCOME_BODY: &str =
    "Choose how to run OpenCode. You can change this later in Settings.";
pub const COPY_LOCAL_TILE_TITLE: &str = "Run on this computer";
pub const COPY_LOCAL_TILE_DESC: &str = "RustChamber starts a local OpenCode server for you.";
pub const COPY_REMOTE_TILE_TITLE: &str = "Connect to a server";
pub const COPY_REMOTE_TILE_DESC: &str =
    "Use a saved endpoint or SSH machine, or add one by address.";
pub const COPY_SKIP: &str = "Skip for now";
pub const COPY_BACK: &str = "Back";
pub const COPY_LOCAL_TITLE: &str = "Setting up OpenCode";
pub const COPY_LOCAL_BODY: &str = "RustChamber is checking this computer for OpenCode 2.x.";
pub const COPY_LOCAL_WAITING: &str =
    "Waiting for OpenCode 2.x — we'll continue automatically once it's detected.";
pub const COPY_LOCAL_CHECK: &str = "Check now";
pub const COPY_LOCAL_CHECKING: &str = "Checking…";
pub const COPY_LOCAL_MISS: &str = "Not detected yet.";
pub const COPY_LOCAL_COPY: &str = "Copy command";
pub const COPY_LOCAL_COPIED: &str = "Copied";
pub const COPY_LOCAL_GUIDE: &str = "Installation guide";
pub const COPY_LOCAL_ADVANCED: &str = "Set a custom binary path";
pub const COPY_LOCAL_APPLY_HELPER: &str =
    "Saves the path in Settings and restarts the local server.";
pub const COPY_LOCAL_APPLY_INVALID: &str =
    "That file isn't an OpenCode 2.x program. Pick the `opencode` binary itself.";
pub const COPY_LOCAL_TROUBLE: &str = "Having trouble?";
pub const COPY_REMOTE_TITLE: &str = "Connect to a server";
pub const COPY_REMOTE_BODY: &str =
    "Pick a saved connection, or add a server or SSH machine. Test it before you connect.";
pub const COPY_REMOTE_ADD_SSH: &str = "Add SSH machine…";
pub const COPY_REMOTE_TEST: &str = "Test connection";
pub const COPY_REMOTE_TESTING: &str = "Testing…";
pub const COPY_REMOTE_CONNECT: &str = "Connect";
pub const COPY_REMOTE_USE_LOCAL: &str = "Use this computer instead";
pub const COPY_READY_TITLE: &str = "You're set";
pub const COPY_READY_OPEN: &str = "Open a project";
pub const COPY_READY_TOUR: &str = "Take the tour first";
pub const COPY_READY_LATER: &str = "Change this later in Settings → General.";
pub const COPY_CHIP: &str = "Get started";
pub const COPY_SAVED_EMPTY: &str = "No saved connections yet.";
pub const COPY_URL_HINT: &str = "https://your-server.example.com:4096";
pub const COPY_URL_INVALID: &str = "Enter an address like https://host:4096";
pub const COPY_PASSWORD_HELPER: &str = "Saved in your OS keychain — never written to settings";
pub const COPY_GUIDE_URL: &str = "https://opencode.ai/docs";

pub const ONBOARDING_ID: &str = "first-run/onboarding";
pub const BACKDROP_KEY: &str = "first-run";

fn modal_id() -> Id {
    Id::unique(ONBOARDING_ID)
}

fn tile_local_id() -> Id {
    Id::unique("first-run/tile/local")
}

fn tile_remote_id() -> Id {
    Id::unique("first-run/tile/remote")
}

fn url_field_id() -> Id {
    Id::unique("first-run/remote/url")
}

fn ready_open_id() -> Id {
    Id::unique("first-run/ready/open")
}

pub fn install_command() -> &'static str {
    if cfg!(windows) {
        "npm install -g @opencode/cli"
    } else {
        "curl -fsSL https://opencode.ai/v2/install | bash"
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnboardingStage {
    #[default]
    Welcome,
    Local,
    Remote,
    Ready,
}

impl OnboardingStage {
    pub fn key(self) -> &'static str {
        match self {
            Self::Welcome => "welcome",
            Self::Local => "local",
            Self::Remote => "remote",
            Self::Ready => "ready",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "welcome" => Some(Self::Welcome),
            "local" => Some(Self::Local),
            "remote" => Some(Self::Remote),
            "ready" => Some(Self::Ready),
            _ => None,
        }
    }

    /// Deterministic continuation used by keyboard defaults and tests.
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Local),
            Self::Local | Self::Remote => Some(Self::Ready),
            Self::Ready => None,
        }
    }

    pub fn back(self) -> Option<Self> {
        match self {
            Self::Local | Self::Remote => Some(Self::Welcome),
            Self::Welcome | Self::Ready => None,
        }
    }
}

/// Gating for the automatic onboarding sheet at launch.
pub fn should_show(
    settings: &Settings,
    has_projects: bool,
    workspace_override: bool,
    show_settings: bool,
    recovery_active: bool,
) -> bool {
    !settings.onboarding_done
        && !has_projects
        && !workspace_override
        && !show_settings
        && !recovery_active
}

/// The persistent Home chip appears after a skip while no project exists.
pub fn show_get_started_chip(settings: &Settings, has_projects: bool) -> bool {
    settings.onboarding_done && settings.onboarding_skipped && !has_projects
}

pub fn resume_stage(settings: &Settings) -> OnboardingStage {
    settings
        .onboarding_last_step
        .as_deref()
        .and_then(OnboardingStage::from_key)
        .unwrap_or(OnboardingStage::Welcome)
}

/// Whether the local server is ready for the Ready step.
pub fn local_ready(model: &AppModel) -> bool {
    if model.connections.active_id().is_some() {
        return false;
    }
    if !matches!(model.connection, Connection::Ready) {
        return false;
    }
    match &model.boot.outcome {
        Some(outcome) => {
            outcome.target == BootTarget::Local
                && !outcome.missing
                && outcome.status.is_connectable()
        }
        None => true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryKind {
    LocalUnavailable,
    RemoteUnreachable,
    RemoteAuth,
    RemoteWrongService,
    RemoteIncompatible,
    RemoteMissing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    Retry,
    SetUpLocal,
    UseAnotherServer,
    UseThisComputer,
    OpenSettingsGeneral,
    OpenInstallGuide,
    CopyDetails,
}

pub fn recovery_actions(kind: RecoveryKind) -> &'static [RecoveryAction] {
    match kind {
        RecoveryKind::LocalUnavailable => &[
            RecoveryAction::Retry,
            RecoveryAction::SetUpLocal,
            RecoveryAction::UseAnotherServer,
            RecoveryAction::OpenInstallGuide,
            RecoveryAction::CopyDetails,
        ],
        RecoveryKind::RemoteUnreachable => &[
            RecoveryAction::Retry,
            RecoveryAction::UseAnotherServer,
            RecoveryAction::UseThisComputer,
            RecoveryAction::CopyDetails,
        ],
        RecoveryKind::RemoteAuth => &[
            RecoveryAction::Retry,
            RecoveryAction::OpenSettingsGeneral,
            RecoveryAction::UseThisComputer,
            RecoveryAction::CopyDetails,
        ],
        RecoveryKind::RemoteWrongService => &[
            RecoveryAction::UseAnotherServer,
            RecoveryAction::UseThisComputer,
            RecoveryAction::CopyDetails,
        ],
        RecoveryKind::RemoteIncompatible => &[
            RecoveryAction::Retry,
            RecoveryAction::UseAnotherServer,
            RecoveryAction::UseThisComputer,
            RecoveryAction::CopyDetails,
        ],
        RecoveryKind::RemoteMissing => &[
            RecoveryAction::UseAnotherServer,
            RecoveryAction::UseThisComputer,
        ],
    }
}

pub fn recovery_from_outcome(outcome: &BootOutcome) -> Option<RecoveryKind> {
    if outcome.missing {
        return Some(RecoveryKind::RemoteMissing);
    }
    let connectable = outcome.status.is_connectable();
    match outcome.target {
        BootTarget::Local => (!connectable).then_some(RecoveryKind::LocalUnavailable),
        BootTarget::Connection(_) => match &outcome.status {
            ProbeStatus::Ok { .. } | ProbeStatus::UpdateRecommended { .. } => None,
            ProbeStatus::Auth => Some(RecoveryKind::RemoteAuth),
            ProbeStatus::WrongService => Some(RecoveryKind::RemoteWrongService),
            ProbeStatus::Incompatible { .. } => Some(RecoveryKind::RemoteIncompatible),
            ProbeStatus::Unreachable { .. } => Some(RecoveryKind::RemoteUnreachable),
        },
    }
}

pub fn recovery_kind(model: &AppModel, settings: &Settings) -> Option<RecoveryKind> {
    // Recovery is the Home state for a failed boot once onboarding has been
    // dismissed or completed; during first-run the sheet sits over Home.
    if !settings.onboarding_done && !matches!(model.connection, Connection::Failed(_)) {
        return None;
    }
    if !matches!(
        model.connection,
        Connection::Failed(_) | Connection::Connecting
    ) {
        return None;
    }
    let outcome = model.boot.outcome.as_ref()?;
    if outcome.status.is_connectable() && !outcome.missing {
        return None;
    }
    recovery_from_outcome(outcome)
}

/// Reduces an endpoint URL to its scheme, host, and explicit port. Credentials,
/// paths, queries, and fragments are discarded. SSH targets keep only their
/// destination host.
pub fn redact_host(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "server".into();
    }
    if let Ok(url) = url::Url::parse(trimmed)
        && matches!(url.scheme(), "http" | "https")
    {
        return url.origin().ascii_serialization();
    }
    if let Ok(target) = rchamber_api::parse_target(trimmed) {
        return target
            .destination
            .rsplit_once('@')
            .map(|(_, host)| host.to_string())
            .unwrap_or(target.destination);
    }
    "server".into()
}

fn outcome_host(outcome: &BootOutcome) -> String {
    if let Some(connection) = &outcome.connection {
        match connection.kind {
            ConnectionKind::Endpoint => {
                if let Some(endpoint) = &connection.endpoint {
                    return redact_host(endpoint);
                }
            }
            ConnectionKind::Ssh => {
                if let Some(ssh) = &connection.ssh {
                    return redact_host(ssh);
                }
            }
        }
    }
    if let ProbeStatus::Unreachable { reason } = &outcome.status {
        let candidate = reason.split_whitespace().next().unwrap_or_default();
        if candidate.starts_with("http://") || candidate.starts_with("https://") {
            return redact_host(candidate);
        }
    }
    "server".into()
}

fn outcome_name(outcome: &BootOutcome) -> String {
    outcome
        .connection
        .as_ref()
        .map(|connection| connection.name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "this server".into())
}

fn outcome_reason(outcome: &BootOutcome) -> String {
    match &outcome.status {
        ProbeStatus::Unreachable { reason } => reason.clone(),
        other => other.summary(),
    }
}

pub struct RecoveryCopy {
    pub title: String,
    pub body: String,
    pub hint: Option<String>,
    pub host: String,
    pub name: String,
    pub reason: String,
}

pub fn recovery_copy(kind: RecoveryKind, outcome: &BootOutcome) -> RecoveryCopy {
    let host = outcome_host(outcome);
    let name = outcome_name(outcome);
    let reason = outcome_reason(outcome);
    let (title, body, hint) = match kind {
        RecoveryKind::LocalUnavailable => (
            "OpenCode isn't available".to_string(),
            format!("RustChamber couldn't start the local OpenCode server. {reason}"),
            Some("Install OpenCode 2.x or pick the opencode binary, then retry.".to_string()),
        ),
        RecoveryKind::RemoteUnreachable => (
            format!("Can't reach {name}"),
            format!(
                "The saved server at {host} didn't answer. Check that it is running and reachable, then retry."
            ),
            None,
        ),
        RecoveryKind::RemoteAuth => (
            format!("Sign-in needed for {name}"),
            format!("The server at {host} rejected the saved password or token."),
            None,
        ),
        RecoveryKind::RemoteWrongService => (
            "That address isn't an OpenCode server".to_string(),
            format!("Something answered at {host}, but it isn't OpenCode. Check the address."),
            None,
        ),
        RecoveryKind::RemoteIncompatible => {
            let version = outcome
                .status
                .version()
                .unwrap_or("an unsupported version")
                .to_string();
            (
                "Server update required".to_string(),
                format!(
                    "The server at {host} runs OpenCode {version}. RustChamber needs 2.x there."
                ),
                None,
            )
        }
        RecoveryKind::RemoteMissing => (
            "Saved connection not found".to_string(),
            "The connection you selected is no longer in your list.".to_string(),
            None,
        ),
    };
    RecoveryCopy {
        title,
        body,
        hint,
        host,
        name,
        reason,
    }
}

pub fn recovery_details(kind: RecoveryKind, outcome: &BootOutcome) -> String {
    let copy = recovery_copy(kind, outcome);
    match kind {
        RecoveryKind::LocalUnavailable => format!(
            "{}: {} {}",
            copy.title,
            copy.reason,
            copy.hint.unwrap_or_default()
        )
        .trim()
        .to_string(),
        RecoveryKind::RemoteMissing => format!("{}: {}", copy.title, copy.body),
        _ => format!("{}: {} ({})", copy.title, copy.body, copy.host),
    }
}

#[derive(Clone, Debug, Default)]
pub struct LocalForm {
    pub binary_input: String,
    pub binary_initialized: bool,
    pub binary_open: bool,
    pub trouble_open: bool,
    pub copied_until: f64,
    pub checking: bool,
    pub check_missed: bool,
    pub check_reason: Option<String>,
    pub ready_since: Option<f64>,
    pub last_poll: Option<f64>,
    pub apply_request: Option<u64>,
    pub apply_pending: bool,
    pub apply_error: Option<String>,
    pub focus_check_pending: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RemoteForm {
    pub selected_id: Option<String>,
    pub url: String,
    pub name: String,
    pub password: String,
    pub url_error: Option<String>,
    pub probe_request: Option<u64>,
    pub connecting: bool,
    pub connect_error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct State {
    pub open: bool,
    pub stage: OnboardingStage,
    pub explicit: bool,
    pub initialized: bool,
    pub request_seq: u64,
    pub pending_focus: Option<Id>,
    pub local: LocalForm,
    pub remote: RemoteForm,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            stage: OnboardingStage::Welcome,
            explicit: false,
            initialized: false,
            request_seq: 1,
            pending_focus: None,
            local: LocalForm::default(),
            remote: RemoteForm::default(),
        }
    }
}

impl State {
    fn next_request(&mut self) -> u64 {
        let id = self.request_seq;
        self.request_seq = self.request_seq.wrapping_add(1);
        id
    }
}

fn stage_focus(stage: OnboardingStage) -> Id {
    match stage {
        OnboardingStage::Welcome => tile_local_id(),
        // The local Check now button focuses itself on entry (its widget id is
        // generated inside the standard button helper).
        OnboardingStage::Local => Id::unique("first-run/local/root"),
        OnboardingStage::Remote => url_field_id(),
        OnboardingStage::Ready => ready_open_id(),
    }
}

pub fn workspace_override() -> bool {
    std::env::var("RCHAMBER_WORKSPACE")
        .ok()
        .is_some_and(|value| !value.trim().is_empty())
        || crate::os_integration::launch_workspace().is_some()
}

/// Writes the current step to settings while onboarding is in progress.
fn record_step(app: &mut RustChamber, stage: OnboardingStage) {
    if app.settings.onboarding_done {
        return;
    }
    let key = stage.key();
    if app.settings.onboarding_last_step.as_deref() != Some(key) {
        app.settings.onboarding_last_step = Some(key.to_string());
        app.settings.save();
    }
}

pub fn open_at(app: &mut RustChamber, stage: OnboardingStage, explicit: bool) {
    app.ui.first_run.open = true;
    app.ui.first_run.explicit = explicit;
    goto_stage(app, stage);
}

pub fn goto_stage(app: &mut RustChamber, stage: OnboardingStage) {
    app.ui.first_run.stage = stage;
    app.ui.first_run.pending_focus = Some(stage_focus(stage));
    if stage != OnboardingStage::Local {
        app.ui.first_run.local.ready_since = None;
    }
    if stage == OnboardingStage::Local {
        enter_local(app);
    }
    if stage == OnboardingStage::Remote {
        app.ui.first_run.remote.probe_request = None;
        app.ui.first_run.remote.connect_error = None;
        app.ui.first_run.remote.connecting = false;
    }
    if stage == OnboardingStage::Ready
        && app.settings.onboarding_done
        && app.settings.onboarding_last_step.is_some()
    {
        app.settings.onboarding_last_step = None;
        app.settings.save();
    }
    record_step(app, stage);
}

/// Prepares the local checklist and switches the backend to the managed local
/// server when another target is active.
pub fn enter_local(app: &mut RustChamber) {
    let now = app.elapsed_seconds();
    let configured = app.settings.opencode_binary.clone().unwrap_or_default();
    {
        let state = &mut app.ui.first_run;
        state.local.binary_input = configured;
        state.local.binary_initialized = true;
        state.local.check_missed = false;
        state.local.checking = false;
        state.local.ready_since = None;
        state.local.last_poll = Some(now);
        state.local.apply_error = None;
        state.local.focus_check_pending = true;
    }
    let active_remote = app.model.connections.active_id().is_some();
    let failed_non_local = app.model.boot.outcome.as_ref().is_some_and(|outcome| {
        outcome.target != BootTarget::Local && !outcome.status.is_connectable()
    });
    if (active_remote || failed_non_local) && app.model.boot.begin_request(Some(BootTarget::Local))
    {
        app.backend.send(Action::ResolveBoot {
            target: BootTarget::Local,
        });
    }
}

pub fn close(app: &mut RustChamber, ctx: &egui::Context) {
    app.ui.first_run.open = false;
    app.ui.first_run.explicit = false;
    app.ui.first_run.local.ready_since = None;
    app.ui.first_run.remote.connecting = false;
    crate::backdrop::clear(ctx, BACKDROP_KEY);
    overlay::restore_focus(ctx, modal_id());
}

pub fn skip(app: &mut RustChamber, ctx: &egui::Context) {
    app.settings.onboarding_done = true;
    app.settings.onboarding_skipped = true;
    app.settings.onboarding_last_step = None;
    app.settings.save();
    app.ui.first_run.remote.connecting = false;
    app.ui.first_run.local.ready_since = None;
    close(app, ctx);
}

pub fn complete(app: &mut RustChamber, ctx: &egui::Context) {
    app.settings.onboarding_done = true;
    app.settings.onboarding_skipped = false;
    app.settings.onboarding_version = Some(crate::persist::ONBOARDING_VERSION);
    app.settings.onboarding_last_step = None;
    app.settings.save();
    close(app, ctx);
}

fn local_status_reason(app: &RustChamber) -> Option<String> {
    if let Some(outcome) = &app.model.boot.outcome
        && outcome.target == BootTarget::Local
        && !outcome.status.is_connectable()
    {
        return Some(outcome_reason(outcome));
    }
    if let Connection::Failed(reason) = &app.model.connection {
        return Some(reason.lines().next().unwrap_or(reason).to_string());
    }
    None
}

enum PendingAction {
    None,
    Goto(OnboardingStage),
    EnterLocal,
    Skip,
    OpenAddProject,
    TakeTour,
    OpenGuide,
    CopyCommand,
    TestRemote(ConnectionDraft),
    ConnectRemote(ConnectionDraft),
    SelectSaved(String),
    ApplyBinary,
    SetUseLocalFromRemote,
}

/// Per-frame state synchronization and tickers. Only runs I/O-free logic; all
/// checks are driven by backend events.
pub fn frame(app: &mut RustChamber, ctx: &egui::Context) {
    app.ui.first_run.initialized = true;
    let recovery_active =
        recovery_kind(&app.model, &app.settings).is_some() && app.settings.onboarding_done;
    let has_projects = !app.model.workspace_projects().is_empty();
    if !app.ui.first_run.open
        && should_show(
            &app.settings,
            has_projects,
            workspace_override(),
            app.ui.show_settings,
            recovery_active,
        )
    {
        open_at(app, resume_stage(&app.settings), false);
    }
    let _ = ctx;

    let now = app.elapsed_seconds();
    let has_projects = !app.model.workspace_projects().is_empty();

    // Sync the local checklist with the latest backend outcome.
    if app.ui.first_run.open && app.ui.first_run.stage == OnboardingStage::Local {
        let ready = local_ready(&app.model);
        if app.ui.first_run.local.checking
            && !app.model.boot.pending
            && app.model.boot.outcome.is_some()
        {
            app.ui.first_run.local.checking = false;
            if !ready {
                app.ui.first_run.local.check_missed = true;
                app.ui.first_run.local.check_reason = local_status_reason(app);
            }
        }
        if ready {
            if app.ui.first_run.local.ready_since.is_none() {
                app.ui.first_run.local.ready_since = Some(now);
            }
            if app
                .ui
                .first_run
                .local
                .ready_since
                .is_some_and(|since| now - since >= 0.5)
            {
                goto_stage(app, OnboardingStage::Ready);
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        } else {
            app.ui.first_run.local.ready_since = None;
            // 2 s ticker while the Local step is visible.
            if !app.model.boot.pending && !app.ui.first_run.local.checking {
                let last = *app.ui.first_run.local.last_poll.get_or_insert(now);
                if now - last >= 2.0 {
                    app.ui.first_run.local.last_poll = Some(now);
                    if app.model.boot.begin_request(Some(BootTarget::Local)) {
                        app.backend.send(Action::ResolveBoot {
                            target: BootTarget::Local,
                        });
                    }
                } else {
                    let remaining = Duration::from_secs_f64((2.0 - (now - last)).max(0.05));
                    ctx.request_repaint_after(remaining);
                }
            }
        }
    } else if let Some(last) = &mut app.ui.first_run.local.last_poll {
        *last = now;
    }

    // Binary validation result.
    if app.ui.first_run.local.apply_pending
        && let Some(request_id) = app.ui.first_run.local.apply_request
        && let Some(check) = &app.model.boot.binary_check
        && check.request_id == request_id
    {
        app.ui.first_run.local.apply_pending = false;
        app.ui.first_run.local.apply_request = None;
        match &check.result {
            Ok(_version) => {
                let path = check.path.clone();
                app.ui.first_run.local.apply_error = None;
                app.ui.first_run.local.binary_input = path.clone();
                app.settings.opencode_binary = Some(path.clone());
                app.settings.save();
                if app.model.boot.begin_request(Some(BootTarget::Local)) {
                    app.backend
                        .send(Action::SetOpencodeBinary { path: Some(path) });
                }
            }
            Err(error) => {
                app.ui.first_run.local.apply_error =
                    Some(format!("{COPY_LOCAL_APPLY_INVALID} ({error})"));
            }
        }
    }

    // Remote connect outcome.
    if app.ui.first_run.remote.connecting
        && !app.model.boot.pending
        && let Some(outcome) = app.model.boot.outcome.clone()
    {
        app.ui.first_run.remote.connecting = false;
        if outcome.status.is_connectable() && !outcome.missing {
            app.ui.first_run.remote.connect_error = None;
            goto_stage(app, OnboardingStage::Ready);
        } else if app.settings.onboarding_done {
            // The real connection failed after a successful test: leave
            // the sheet so the Recovery card can take over.
            close(app, ctx);
        } else {
            app.ui.first_run.remote.connect_error = Some(outcome_reason(&outcome));
        }
    }

    // Recovery while staying on the Ready step: drop the sheet so Recovery is
    // visible.
    if app.ui.first_run.open
        && app.ui.first_run.stage == OnboardingStage::Ready
        && recovery_kind(&app.model, &app.settings).is_some()
        && !app.model.boot.pending
    {
        close(app, ctx);
    }

    // First project appearing while the sheet or tour is open closes them.
    if has_projects && app.ui.first_run.open && !app.ui.first_run.explicit {
        close(app, ctx);
    }
}

/// Draws the onboarding sheet when open.
pub fn show(ctx: &egui::Context, app: &mut RustChamber) {
    if !app.ui.first_run.open {
        return;
    }
    let p = app.palette.clone();
    // Capture the blurred backdrop before drawing the sheet; while the
    // capture is pending this returns early with an input-blocking layer.
    let backdrop = match crate::backdrop::prepare(ctx, BACKDROP_KEY, &p) {
        crate::backdrop::Backdrop::Pending => return,
        ready => ready,
    };
    let mut state = std::mem::take(&mut app.ui.first_run);
    let now = app.elapsed_seconds();

    // Escape handling is per stage (Welcome = Skip, Local/Remote = Back,
    // Ready = finish).
    let escape = !app.ui.show_settings
        && !app.ui.palette_open
        && !app.ui.add_project.open
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if let Some(focus) = state.pending_focus.take() {
        ctx.memory_mut(|memory| memory.request_focus(focus));
    }

    let title = match state.stage {
        OnboardingStage::Welcome => COPY_WELCOME_TITLE,
        OnboardingStage::Local => COPY_LOCAL_TITLE,
        OnboardingStage::Remote => COPY_REMOTE_TITLE,
        OnboardingStage::Ready => COPY_READY_TITLE,
    };
    let mut pending = PendingAction::None;
    let width = if state.stage == OnboardingStage::Welcome {
        620.0
    } else {
        580.0
    };

    let modal = overlay::Modal::new(modal_id(), title)
        .width(width)
        .escape(false)
        .backdrop(false)
        .backdrop_color(crate::backdrop::scrim_for(&p, backdrop))
        .initial_focus(Some(
            state
                .pending_focus
                .unwrap_or_else(|| stage_focus(state.stage)),
        ))
        .show(ctx, |ui| {
            // Welcome and Ready render at their natural height with no
            // scrolling. Only the long setup stages scroll, and only when the
            // content really exceeds the available window height.
            match state.stage {
                OnboardingStage::Welcome => {
                    ui.set_width(ui.available_width());
                    welcome_ui(ui, &p, &mut state, &mut pending);
                }
                OnboardingStage::Ready => {
                    ui.set_width(ui.available_width());
                    ready_ui(ui, app, &p, &mut state, &mut pending);
                }
                OnboardingStage::Local | OnboardingStage::Remote => {
                    let max_height = (ctx.content_rect().height() - 112.0).max(180.0);
                    egui::ScrollArea::vertical()
                        .id_salt("first-run/sheet")
                        .max_height(max_height)
                        .auto_shrink([false, true])
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                        )
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            match state.stage {
                                OnboardingStage::Local => {
                                    local_ui(ui, app, &p, &mut state, now, &mut pending);
                                }
                                OnboardingStage::Remote => {
                                    remote_ui(ui, app, &p, &mut state, &mut pending);
                                }
                                _ => {}
                            }
                        });
                }
            }
        });

    app.ui.first_run = state;
    if !modal.result.is_open() {
        match app.ui.first_run.stage {
            OnboardingStage::Welcome => skip(app, ctx),
            OnboardingStage::Local | OnboardingStage::Remote => {
                goto_stage(app, OnboardingStage::Welcome)
            }
            OnboardingStage::Ready => complete(app, ctx),
        }
        return;
    }
    if escape {
        match app.ui.first_run.stage {
            OnboardingStage::Welcome => skip(app, ctx),
            OnboardingStage::Local | OnboardingStage::Remote => {
                goto_stage(app, OnboardingStage::Welcome)
            }
            OnboardingStage::Ready => complete(app, ctx),
        }
        return;
    }

    match pending {
        PendingAction::None => {}
        PendingAction::Goto(stage) => goto_stage(app, stage),
        PendingAction::EnterLocal => goto_stage(app, OnboardingStage::Local),
        PendingAction::Skip => skip(app, ctx),
        PendingAction::OpenAddProject => {
            complete(app, ctx);
            app.open_add_project();
        }
        PendingAction::TakeTour => {
            complete(app, ctx);
            crate::tour::open(app, false);
        }
        PendingAction::OpenGuide => {
            let _ = open::that_detached(COPY_GUIDE_URL);
        }
        PendingAction::CopyCommand => {
            ctx.copy_text(install_command().to_string());
            app.ui.first_run.local.copied_until = app.elapsed_seconds() + 2.0;
            ctx.request_repaint_after(Duration::from_secs(2));
        }
        PendingAction::TestRemote(draft) => {
            let request_id = app.ui.first_run.next_request();
            app.ui.first_run.remote.probe_request = Some(request_id);
            app.ui.first_run.remote.connect_error = None;
            app.backend
                .send(Action::ProbeConnection { draft, request_id });
        }
        PendingAction::ConnectRemote(draft) => {
            if app.model.boot.begin_request(None) {
                app.settings.onboarding_done = true;
                app.settings.onboarding_skipped = false;
                app.settings.save();
                app.ui.first_run.remote.connecting = true;
                app.ui.first_run.remote.connect_error = None;
                app.backend.send(Action::ConnectDraft { draft });
            }
        }
        PendingAction::SelectSaved(id) => {
            if let Some(connection) = app.model.connections.find(&id).cloned() {
                let remote = &mut app.ui.first_run.remote;
                remote.selected_id = Some(id);
                remote.url = if connection.is_ssh() {
                    connection.ssh.clone()
                } else {
                    connection.endpoint.clone()
                };
                remote.name = connection.name.clone();
                remote.password.clear();
                remote.url_error = None;
                remote.probe_request = None;
                remote.connect_error = None;
            }
        }
        PendingAction::ApplyBinary => {
            let path = app.ui.first_run.local.binary_input.trim().to_string();
            if !path.is_empty() {
                let request_id = app.ui.first_run.next_request();
                app.ui.first_run.local.apply_request = Some(request_id);
                app.ui.first_run.local.apply_pending = true;
                app.ui.first_run.local.apply_error = None;
                app.backend
                    .send(Action::ValidateBinary { path, request_id });
            }
        }
        PendingAction::SetUseLocalFromRemote => goto_stage(app, OnboardingStage::Local),
    }
}

fn heading(ui: &mut Ui, p: &Palette, text: &str, center: bool) {
    if center {
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(text)
                    .font(theme::font_semibold(17.0))
                    .color(p.fg),
            );
        });
    } else {
        ui.label(
            RichText::new(text)
                .font(theme::font_semibold(17.0))
                .color(p.fg),
        );
    }
}

fn body_text(ui: &mut Ui, p: &Palette, text: &str, center: bool) {
    if center {
        ui.vertical_centered(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        });
    } else {
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .font(theme::font(theme::TEXT_UI_LABEL))
                    .color(p.fg_muted),
            )
            .wrap(),
        );
    }
}

fn status_line(ui: &mut Ui, _p: &Palette, text: &str, color: Color32) {
    let response = ui.label(
        RichText::new(text)
            .font(theme::font(theme::TEXT_META))
            .color(color),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, text));
}

fn alert_line(ui: &mut Ui, p: &Palette, text: &str) {
    let response = ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_META))
                .color(p.error_text),
        )
        .wrap(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Alert, true, text));
}

fn tile(ui: &mut Ui, p: &Palette, id: Id, title: &str, description: &str, icon: Icon) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 88.0), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    widgets::pointer(ui, &response);
    let name = format!("{title}. {description}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name.clone()));
    let hovered = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    let focused = response.has_focus();
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::radius::PANEL),
        p.over(p.card, p.fade(p.hover, hovered)),
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::radius::PANEL),
        Stroke::new(
            theme::BORDER,
            p.mix(
                p.border,
                p.accent_border,
                hovered.max(if focused { 0.7 } else { 0.0 }),
            ),
        ),
        StrokeKind::Inside,
    );
    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.left() + 16.0, rect.top() + 16.0),
        Vec2::splat(20.0),
    );
    icons::paint(ui, icon, icon_rect, p.primary_text);
    ui.painter().text(
        Pos2::new(rect.left() + 48.0, rect.top() + 14.0),
        Align2::LEFT_TOP,
        title,
        theme::font_semibold(14.0),
        p.fg,
    );
    let desc_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 48.0, rect.top() + 38.0),
        Pos2::new(rect.right() - 16.0, rect.bottom() - 8.0),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(desc_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    child.add(
        egui::Label::new(
            RichText::new(description)
                .font(theme::font(theme::TEXT_MICRO))
                .color(p.fg_muted),
        )
        .wrap(),
    );
    if focused {
        widgets::focus_ring(ui, rect, theme::radius::PANEL, p);
    }
    response.clicked()
        || (focused
            && ui.input(|input| {
                input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
            }))
}

fn welcome_ui(ui: &mut Ui, p: &Palette, state: &mut State, pending: &mut PendingAction) {
    // Left/right moves focus between the two tiles.
    let focus_id = ui.memory(|memory| memory.focused());
    if focus_id == Some(tile_local_id()) || focus_id == Some(tile_remote_id()) {
        let (left, right) = ui.input_mut(|input| {
            (
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft),
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight),
            )
        });
        if left {
            ui.memory_mut(|memory| memory.request_focus(tile_local_id()));
        } else if right {
            ui.memory_mut(|memory| memory.request_focus(tile_remote_id()));
        }
    }

    let (logo_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
    logo::paint(
        ui.painter(),
        Rect::from_center_size(logo_rect.center(), Vec2::splat(40.0)),
        p.primary,
    );
    ui.add_space(6.0);
    heading(ui, p, COPY_WELCOME_TITLE, true);
    ui.add_space(4.0);
    body_text(ui, p, COPY_WELCOME_BODY, true);
    ui.add_space(16.0);

    let local_clicked = {
        let _ = state;
        tile(
            ui,
            p,
            tile_local_id(),
            COPY_LOCAL_TILE_TITLE,
            COPY_LOCAL_TILE_DESC,
            Icon::Terminal,
        )
    };
    if local_clicked {
        *pending = PendingAction::EnterLocal;
    }
    ui.add_space(10.0);
    let remote_clicked = tile(
        ui,
        p,
        tile_remote_id(),
        COPY_REMOTE_TILE_TITLE,
        COPY_REMOTE_TILE_DESC,
        Icon::Server,
    );
    if remote_clicked {
        *pending = PendingAction::Goto(OnboardingStage::Remote);
    }
    ui.add_space(10.0);
    ui.vertical_centered(|ui| {
        if widgets::ghost_button(ui, COPY_SKIP, None, p).clicked() {
            *pending = PendingAction::Skip;
        }
    });
}

fn check_row(ui: &mut Ui, p: &Palette, label: &str, value: &str, icon: Icon, color: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::hover());
    let full = format!("{label}: {value}");
    let response = ui.interact(
        rect,
        Id::unique(("first-run/check-row", label)),
        Sense::hover(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, full.clone()));
    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - 8.0),
        Vec2::splat(16.0),
    );
    icons::paint(ui, icon, icon_rect, color);
    ui.painter().text(
        Pos2::new(rect.left() + 26.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font_medium(theme::TEXT_UI_LABEL),
        p.fg,
    );
    let value_x = rect.left() + 190.0;
    let max = (rect.right() - value_x).max(80.0);
    let galley = ui.painter().layout(
        value.to_string(),
        theme::font(theme::TEXT_META),
        p.fg_muted,
        max,
    );
    ui.painter().galley(
        Pos2::new(value_x, rect.center().y - galley.size().y * 0.5),
        galley,
        p.fg_muted,
    );
}

fn collapsible_header(ui: &mut Ui, p: &Palette, id: Id, label: &str, open: &mut bool) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    widgets::pointer(ui, &response);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, *open, label));
    let icon = if *open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let hovered = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    if hovered > 0.01 || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::radius::SM),
            p.fade(
                p.hover,
                hovered.max(if response.has_focus() { 0.6 } else { 0.0 }),
            ),
        );
    }
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(
            Pos2::new(rect.left() + 12.0, rect.center().y),
            Vec2::splat(14.0),
        ),
        p.fg_muted,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 28.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font_medium(theme::TEXT_UI_LABEL),
        p.fg,
    );
    if response.has_focus() {
        widgets::focus_ring(ui, rect, theme::radius::SM, p);
    }
    let clicked = response.clicked()
        || (response.has_focus()
            && ui.input(|input| {
                input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
            }));
    if clicked {
        *open = !*open;
    }
    clicked
}

fn local_ui(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    state: &mut State,
    now: f64,
    pending: &mut PendingAction,
) {
    ui.add_space(4.0);
    heading(ui, p, COPY_LOCAL_TITLE, false);
    body_text(ui, p, COPY_LOCAL_BODY, false);
    ui.add_space(14.0);

    let outcome = app
        .model
        .boot
        .outcome
        .as_ref()
        .filter(|outcome| outcome.target == BootTarget::Local);
    let cli = outcome
        .map(|outcome| outcome.cli.clone())
        .unwrap_or(CliStatus::Missing);
    let (cli_value, cli_icon, cli_color) = match &cli {
        CliStatus::Missing => ("Not found yet".to_string(), Icon::Circle, p.fg_muted),
        CliStatus::Found { path, .. } => (format!("Found: {path}"), Icon::Check, p.success_text),
        CliStatus::Unsupported { major, .. } => (
            format!("Found, but this is OpenCode {major}.x — 2.x is required"),
            Icon::Warning,
            p.warning_text,
        ),
        CliStatus::NotRunnable { path, reason } => (
            format!("Found at {path}, but it couldn't run: {reason}"),
            Icon::Warning,
            p.error_text,
        ),
    };
    check_row(ui, p, "OpenCode CLI found", &cli_value, cli_icon, cli_color);
    ui.add_space(4.0);

    let ready = local_ready(&app.model);
    let starting = app.model.boot.pending
        || state.local.checking
        || matches!(app.model.connection, Connection::Connecting)
        || (app.model.boot.outcome.is_none()
            && matches!(app.model.connection, Connection::Disconnected));
    let failure = local_status_reason(app);
    let (server_value, server_icon, server_color) = if ready {
        let version = app
            .model
            .server
            .as_ref()
            .map(|server| server.version.clone())
            .or_else(|| outcome.and_then(|outcome| outcome.server_version.clone()))
            .unwrap_or_else(|| "2.x".into());
        (
            format!("Ready (OpenCode {version})"),
            Icon::Check,
            p.success_text,
        )
    } else if starting {
        ("Starting…".to_string(), Icon::Clock, p.fg_muted)
    } else if let Some(reason) = &failure {
        (
            reason.lines().next().unwrap_or(reason).to_string(),
            Icon::Warning,
            p.error_text,
        )
    } else {
        ("Not found yet".to_string(), Icon::Circle, p.fg_muted)
    };
    check_row(
        ui,
        p,
        "Local server ready",
        &server_value,
        server_icon,
        server_color,
    );
    ui.add_space(10.0);

    if !ready {
        let (line, color) = if state.local.checking {
            (COPY_LOCAL_CHECKING.to_string(), p.fg_muted)
        } else if state.local.check_missed {
            let reason = state
                .local
                .check_reason
                .clone()
                .or_else(|| local_status_reason(app))
                .unwrap_or_else(|| "OpenCode 2.x was not found on this computer.".into());
            (format!("{COPY_LOCAL_MISS} {reason}"), p.warning_text)
        } else {
            (COPY_LOCAL_WAITING.to_string(), p.fg_muted)
        };
        status_line(ui, p, &line, color);
        ui.add_space(8.0);
    }

    let checking = state.local.checking || app.model.boot.pending;
    let check_response = widgets::button_ex(
        ui,
        if checking {
            COPY_LOCAL_CHECKING
        } else {
            COPY_LOCAL_CHECK
        },
        Some(Icon::Refresh),
        widgets::ButtonVariant::Secondary,
        widgets::ButtonSize::Md,
        !checking,
        p,
    );
    if state.local.focus_check_pending && !checking {
        check_response.request_focus();
        state.local.focus_check_pending = false;
    }
    if check_response.clicked() {
        state.local.check_missed = false;
        state.local.check_reason = None;
        if app.model.boot.begin_request(Some(BootTarget::Local)) {
            state.local.checking = true;
            app.backend.send(Action::ResolveBoot {
                target: BootTarget::Local,
            });
        }
    }
    ui.add_space(14.0);

    // OS-aware install command card.
    egui::Frame::new()
        .fill(p.bg_soft)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::MD)
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("Run in a terminal:")
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(install_command())
                            .font(theme::font_mono(theme::TEXT_CODE))
                            .color(p.fg),
                    )
                    .selectable(true),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let copied = now < state.local.copied_until;
                    let label = if copied {
                        COPY_LOCAL_COPIED
                    } else {
                        COPY_LOCAL_COPY
                    };
                    if widgets::button(
                        ui,
                        label,
                        Some(if copied { Icon::Check } else { Icon::Copy }),
                        widgets::ButtonVariant::Secondary,
                        widgets::ButtonSize::Md,
                        p,
                    )
                    .clicked()
                    {
                        *pending = PendingAction::CopyCommand;
                    }
                });
            });
        });
    ui.add_space(8.0);
    if widgets::link_button(ui, COPY_LOCAL_GUIDE, Some(Icon::ArrowUpRight), p).clicked() {
        *pending = PendingAction::OpenGuide;
    }
    ui.add_space(12.0);

    if !state.local.binary_initialized {
        state.local.binary_input = app
            .policy
            .opencode_binary
            .clone()
            .or_else(|| app.settings.opencode_binary.clone())
            .unwrap_or_default();
        state.local.binary_initialized = true;
    }
    collapsible_header(
        ui,
        p,
        Id::unique("first-run/local/binary-header"),
        COPY_LOCAL_ADVANCED,
        &mut state.local.binary_open,
    );
    if state.local.binary_open {
        ui.add_space(4.0);
        if let Some(pinned) = app.policy.opencode_binary.clone() {
            state.local.binary_input = pinned.clone();
            let field_id = Id::unique("first-run/local/binary-field");
            widgets::text_field_ex(
                ui,
                &mut state.local.binary_input,
                "Pinned by managed policy",
                false,
                false,
                p,
                field_id,
            );
            ui.add_space(4.0);
            body_text(
                ui,
                p,
                "Your organization pins the OpenCode binary. The custom binary picker is read-only.",
                false,
            );
            alert_line(ui, p, &format!("Pinned binary: {pinned}"));
        } else {
            let field_id = Id::unique("first-run/local/binary-field");
            let response = widgets::text_field(
                ui,
                &mut state.local.binary_input,
                "Path to the opencode binary",
                p,
                field_id,
            );
            if response.changed() {
                state.local.apply_error = None;
            }
            ui.add_space(4.0);
            body_text(ui, p, COPY_LOCAL_APPLY_HELPER, false);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if widgets::button(
                    ui,
                    "Pick…",
                    Some(Icon::FolderOpen),
                    widgets::ButtonVariant::Outline,
                    widgets::ButtonSize::Md,
                    p,
                )
                .clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                {
                    state.local.binary_input = path.to_string_lossy().to_string();
                    state.local.apply_error = None;
                }
                let can_apply =
                    !state.local.binary_input.trim().is_empty() && !state.local.apply_pending;
                if widgets::button_ex(
                    ui,
                    if state.local.apply_pending {
                        "Applying…"
                    } else {
                        "Apply"
                    },
                    Some(Icon::Check),
                    widgets::ButtonVariant::Primary,
                    widgets::ButtonSize::Md,
                    can_apply,
                    p,
                )
                .clicked()
                {
                    *pending = PendingAction::ApplyBinary;
                }
            });
            if let Some(error) = &state.local.apply_error {
                ui.add_space(6.0);
                alert_line(ui, p, error);
            }
        }
    }
    ui.add_space(8.0);
    collapsible_header(
        ui,
        p,
        Id::unique("first-run/local/trouble-header"),
        COPY_LOCAL_TROUBLE,
        &mut state.local.trouble_open,
    );
    if state.local.trouble_open {
        ui.add_space(4.0);
        for line in [
            "Make sure `opencode` is on your PATH, or set `RCHAMBER_OPENCODE_BIN` to the 2.x binary.",
            "On Windows, point to `opencode.cmd` or `opencode.exe`.",
            "Flatpak runs the host's `opencode`; install it on the host, not inside the sandbox.",
        ] {
            body_text(ui, p, &format!("• {line}"), false);
        }
    }
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        if widgets::ghost_button(ui, COPY_BACK, Some(Icon::ChevronLeft), p).clicked() {
            *pending = PendingAction::Goto(OnboardingStage::Welcome);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::link_button(ui, "Connect to a server instead", None, p).clicked() {
                *pending = PendingAction::Goto(OnboardingStage::Remote);
            }
        });
    });
}

fn probe_from_state<'a>(app: &'a RustChamber, state: &State) -> Option<&'a ProbeStatus> {
    let request = state.remote.probe_request?;
    app.model
        .boot
        .probe
        .as_ref()
        .filter(|probe| probe.request_id == request)
        .and_then(|probe| probe.result.as_ref())
}

fn remote_selected_kind(app: &RustChamber, state: &State) -> ConnectionKind {
    state
        .remote
        .selected_id
        .as_deref()
        .and_then(|id| app.model.connections.find(id))
        .map(|connection| connection.kind)
        .unwrap_or(ConnectionKind::Endpoint)
}

fn validate_remote_url(kind: ConnectionKind, value: &str) -> Result<(), String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(COPY_URL_INVALID.into());
    }
    match kind {
        ConnectionKind::Endpoint => rchamber_api::ClientConfig::new(value)
            .map(|_| ())
            .map_err(|_| COPY_URL_INVALID.to_string()),
        ConnectionKind::Ssh => rchamber_api::parse_target(value)
            .map(|_| ())
            .map_err(|error| error.to_string()),
    }
}

fn remote_draft(app: &RustChamber, state: &State) -> ConnectionDraft {
    let kind = remote_selected_kind(app, state);
    let remote_directory = state
        .remote
        .selected_id
        .as_deref()
        .and_then(|id| app.model.connections.find(id))
        .map(|connection| connection.remote_directory.clone())
        .unwrap_or_default();
    ConnectionDraft {
        id: state.remote.selected_id.clone(),
        name: state.remote.name.trim().to_string(),
        kind,
        value: state.remote.url.trim().to_string(),
        remote_directory,
        password: (kind == ConnectionKind::Endpoint)
            .then(|| state.remote.password.clone())
            .filter(|password| !password.trim().is_empty()),
    }
}

pub fn connect_enabled(status: Option<&ProbeStatus>, has_password: bool) -> bool {
    status.is_some_and(|status| status.connect_allowed(has_password))
}

fn probe_banner(ui: &mut Ui, p: &Palette, status: &ProbeStatus, has_password: bool) -> bool {
    let (copy, suggestion, icon, color) = match status {
        ProbeStatus::Ok { latency_ms } => (
            format!("Connected in {latency_ms} ms."),
            None,
            Icon::Check,
            p.success_text,
        ),
        ProbeStatus::Auth => {
            if has_password {
                (
                    "Password will be sent to this server.".to_string(),
                    None,
                    Icon::Shield,
                    p.warning_text,
                )
            } else {
                (
                    "Reachable, but it asks for a password or token. Enter it above to continue."
                        .to_string(),
                    None,
                    Icon::Shield,
                    p.warning_text,
                )
            }
        }
        ProbeStatus::UpdateRecommended { version } => (
            format!("Reachable. This server reports OpenCode {version}; RustChamber targets 2.x — you can connect, but update one of them if something misbehaves."),
            None,
            Icon::Info,
            p.warning_text,
        ),
        ProbeStatus::Incompatible { version } => (
            format!("This server reports OpenCode {version}. RustChamber needs OpenCode 2.x."),
            Some("Pick a different server or use this computer."),
            Icon::Warning,
            p.error_text,
        ),
        ProbeStatus::WrongService => (
            "Something answered at that address, but it isn't an OpenCode server. Check the URL."
                .to_string(),
            Some("Check the URL."),
            Icon::Warning,
            p.error_text,
        ),
        ProbeStatus::Unreachable { reason } => (
            "Couldn't reach that address. Check the URL, that the server is running, and your network or SSH key."
                .to_string(),
            Some(reason.as_str()),
            Icon::Warning,
            p.error_text,
        ),
    };
    egui::Frame::new()
        .fill(p.bg_soft)
        .stroke(Stroke::new(theme::BORDER, color))
        .corner_radius(theme::radius::MD)
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                icons::paint(ui, icon, rect, color);
                let response = ui.add(
                    egui::Label::new(
                        RichText::new(&copy)
                            .font(theme::font(theme::TEXT_META))
                            .color(color),
                    )
                    .wrap(),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Status, true, copy.clone())
                });
            });
            if let Some(suggestion) = suggestion {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(suggestion)
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                    )
                    .wrap(),
                );
            }
        });
    status.connect_allowed(has_password)
}

fn remote_ui(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    state: &mut State,
    pending: &mut PendingAction,
) {
    ui.add_space(4.0);
    heading(ui, p, COPY_REMOTE_TITLE, false);
    body_text(ui, p, COPY_REMOTE_BODY, false);
    ui.add_space(12.0);

    let connections = app.model.connections.connections().to_vec();
    ui.label(
        RichText::new("Saved connections")
            .font(theme::font_semibold(theme::TEXT_META))
            .color(p.fg),
    );
    ui.add_space(4.0);
    if connections.is_empty() {
        body_text(ui, p, COPY_SAVED_EMPTY, false);
    } else {
        egui::ScrollArea::vertical()
            .id_salt("first-run/saved-connections")
            .max_height(112.0)
            .show(ui, |ui| {
                for connection in &connections {
                    let selected =
                        state.remote.selected_id.as_deref() == Some(connection.id.as_str());
                    let kind_label = if connection.is_ssh() { "SSH" } else { "Server" };
                    let name = connection.display_name();
                    let summary = connection.summary();
                    let text = format!("{kind_label}  {name}  {summary}");
                    let width = ui.available_width();
                    let (rect, response) =
                        ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::click());
                    widgets::pointer(ui, &response);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::Button, true, selected, text.clone())
                    });
                    let bg = if selected {
                        p.accent_soft
                    } else if response.hovered() {
                        p.hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(theme::radius::SM), bg);
                    if selected {
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(theme::radius::SM),
                            Stroke::new(theme::BORDER, p.accent_border),
                            StrokeKind::Inside,
                        );
                    }
                    let chip_rect = Rect::from_min_size(
                        Pos2::new(rect.left() + 8.0, rect.center().y - 9.0),
                        Vec2::new(48.0, 18.0),
                    );
                    ui.painter().rect_filled(
                        chip_rect,
                        CornerRadius::same(theme::radius::XS),
                        p.tag_bg,
                    );
                    ui.painter().text(
                        chip_rect.center(),
                        Align2::CENTER_CENTER,
                        kind_label,
                        theme::font_mono(10.0),
                        p.fg_muted,
                    );
                    ui.painter().text(
                        Pos2::new(rect.left() + 64.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        format!("{name}  ·  {summary}"),
                        theme::font(theme::TEXT_META),
                        p.fg,
                    );
                    if response.has_focus() {
                        widgets::focus_ring(ui, rect, theme::radius::SM, p);
                    }
                    if response.clicked() {
                        *pending = PendingAction::SelectSaved(connection.id.clone());
                    }
                }
            });
    }
    ui.add_space(10.0);

    let selected_kind = remote_selected_kind(app, state);
    let url_label = if selected_kind == ConnectionKind::Ssh {
        "SSH machine"
    } else {
        "Server URL"
    };
    ui.label(
        RichText::new(url_label)
            .font(theme::font(theme::TEXT_META))
            .color(p.fg),
    );
    ui.add_space(3.0);
    let url_id = url_field_id();
    let url_response = widgets::text_field_ex(
        ui,
        &mut state.remote.url,
        COPY_URL_HINT,
        state.remote.url_error.is_some(),
        true,
        p,
        url_id,
    );
    if url_response.changed() {
        state.remote.url_error = None;
        state.remote.probe_request = None;
        state.remote.connect_error = None;
        if remote_selected_kind(app, state) == ConnectionKind::Ssh
            && state.remote.selected_id.is_some()
        {
            state.remote.selected_id = None;
        }
    }
    if url_response.lost_focus()
        && !state.remote.url.trim().is_empty()
        && let Err(error) = validate_remote_url(selected_kind, &state.remote.url)
    {
        state.remote.url_error = Some(error);
    }
    if let Some(error) = &state.remote.url_error {
        ui.add_space(3.0);
        alert_line(ui, p, error);
    }
    ui.add_space(6.0);

    ui.label(
        RichText::new("Name (optional)")
            .font(theme::font(theme::TEXT_META))
            .color(p.fg),
    );
    ui.add_space(3.0);
    let name_response = widgets::text_field(
        ui,
        &mut state.remote.name,
        "Production",
        p,
        Id::unique("first-run/remote/name"),
    );
    if name_response.changed() {
        state.remote.probe_request = None;
        state.remote.connect_error = None;
    }
    ui.add_space(6.0);

    ui.label(
        RichText::new("Password or token (optional)")
            .font(theme::font(theme::TEXT_META))
            .color(p.fg),
    );
    ui.add_space(3.0);
    let password_response = widgets::password_field(
        ui,
        &mut state.remote.password,
        "Token",
        p,
        Id::unique("first-run/remote/password"),
    );
    if password_response.changed() {
        state.remote.probe_request = None;
        state.remote.connect_error = None;
    }
    ui.add_space(3.0);
    body_text(ui, p, COPY_PASSWORD_HELPER, false);
    ui.add_space(8.0);

    if widgets::button(
        ui,
        COPY_REMOTE_ADD_SSH,
        Some(Icon::Server),
        widgets::ButtonVariant::Outline,
        widgets::ButtonSize::Md,
        p,
    )
    .clicked()
    {
        app.open_connection_dialog(ConnectionDialogState::add(ConnectionKind::Ssh));
    }
    ui.add_space(10.0);

    let status = probe_from_state(app, state).cloned();
    let testing = state.remote.probe_request.is_some() && status.is_none();
    let has_password = !state.remote.password.trim().is_empty()
        || state
            .remote
            .selected_id
            .as_deref()
            .and_then(|id| app.model.connections.find(id))
            .and_then(|connection| connection.password.as_deref())
            .is_some_and(|password| !password.trim().is_empty());
    let url_valid = validate_remote_url(selected_kind, &state.remote.url).is_ok();
    if let Some(status) = &status {
        probe_banner(ui, p, status, has_password);
        ui.add_space(8.0);
    }
    if let Some(error) = &state.remote.connect_error {
        alert_line(ui, p, error);
        ui.add_space(6.0);
    }

    ui.horizontal_wrapped(|ui| {
        if widgets::button_ex(
            ui,
            if testing {
                COPY_REMOTE_TESTING
            } else {
                COPY_REMOTE_TEST
            },
            Some(Icon::Refresh),
            widgets::ButtonVariant::Outline,
            widgets::ButtonSize::Md,
            !testing && url_valid && !state.remote.connecting,
            p,
        )
        .clicked()
        {
            match validate_remote_url(selected_kind, &state.remote.url) {
                Ok(()) => {
                    let draft = remote_draft(app, state);
                    *pending = PendingAction::TestRemote(draft);
                }
                Err(error) => state.remote.url_error = Some(error),
            }
        }
        let can_connect = !testing
            && !state.remote.connecting
            && connect_enabled(status.as_ref(), has_password)
            && url_valid;
        if widgets::button_ex(
            ui,
            if state.remote.connecting {
                "Connecting…"
            } else {
                COPY_REMOTE_CONNECT
            },
            Some(Icon::Check),
            widgets::ButtonVariant::Primary,
            widgets::ButtonSize::Md,
            can_connect,
            p,
        )
        .clicked()
        {
            let draft = remote_draft(app, state);
            *pending = PendingAction::ConnectRemote(draft);
        }
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if widgets::ghost_button(ui, COPY_BACK, Some(Icon::ChevronLeft), p).clicked() {
            *pending = PendingAction::Goto(OnboardingStage::Welcome);
        }
        if widgets::ghost_button(ui, COPY_REMOTE_USE_LOCAL, None, p).clicked() {
            *pending = PendingAction::SetUseLocalFromRemote;
        }
    });
}

fn wide_primary_button(ui: &mut Ui, p: &Palette, id: Id, label: &str, icon: Icon) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    widgets::pointer(ui, &response);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.to_string()));
    let hovered = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    let fill = if response.is_pointer_button_down_on() {
        p.primary_active
    } else if hovered > 0.5 || response.has_focus() {
        p.primary_hover
    } else {
        p.primary
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::radius::BUTTON), fill);
    let text =
        ui.painter()
            .layout_no_wrap(label.to_string(), theme::font_semibold(14.0), p.on_primary);
    let total = text.size().x + 22.0;
    let x = rect.center().x - total * 0.5;
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(16.0)),
        p.on_primary,
    );
    ui.painter().galley(
        Pos2::new(x + 22.0, rect.center().y - text.size().y * 0.5),
        text,
        p.on_primary,
    );
    if response.has_focus() {
        widgets::focus_ring(ui, rect, theme::radius::BUTTON, p);
    }
    response.clicked()
}

fn ready_ui(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    state: &mut State,
    pending: &mut PendingAction,
) {
    ui.add_space(8.0);
    heading(ui, p, COPY_READY_TITLE, false);
    let active = app.model.connections.active_connection().cloned();
    let status = if let Some(connection) = active {
        format!("Connected to {}.", connection.display_name())
    } else {
        let version = app
            .model
            .server
            .as_ref()
            .map(|server| server.version.clone())
            .or_else(|| {
                app.model
                    .boot
                    .outcome
                    .as_ref()
                    .and_then(|outcome| outcome.server_version.clone())
            })
            .unwrap_or_else(|| "2.x".into());
        format!("Local OpenCode {version} is ready.")
    };
    status_line(ui, p, &status, p.fg_muted);
    ui.add_space(16.0);
    let open_clicked =
        wide_primary_button(ui, p, ready_open_id(), COPY_READY_OPEN, Icon::FolderOpen);
    if open_clicked {
        *pending = PendingAction::OpenAddProject;
    }
    ui.add_space(8.0);
    if widgets::link_button(ui, COPY_READY_TOUR, None, p).clicked() {
        *pending = PendingAction::TakeTour;
    }
    ui.add_space(10.0);
    body_text(ui, p, COPY_READY_LATER, false);
    let _ = state;
}

/// The persistent "Get started" chip shown above Home's tiles after a skip.
pub fn get_started_chip(ui: &mut Ui, p: &Palette, rect: Rect) -> bool {
    let (rect, response) = (
        rect,
        ui.interact(
            rect,
            Id::unique("first-run/get-started-chip"),
            Sense::click(),
        ),
    );
    widgets::pointer(ui, &response);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, COPY_CHIP));
    let hovered = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::radius::PILL),
        p.over(p.card, p.fade(p.hover, hovered)),
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::radius::PILL),
        Stroke::new(theme::BORDER, p.mix(p.border, p.accent_border, hovered)),
        StrokeKind::Inside,
    );
    let text = ui.painter().layout_no_wrap(
        COPY_CHIP.to_string(),
        theme::font_medium(theme::TEXT_META),
        p.fg,
    );
    let total = text.size().x + 22.0;
    let x = rect.center().x - total * 0.5;
    icons::paint(
        ui,
        Icon::Spark,
        Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(14.0)),
        p.primary_text,
    );
    ui.painter().galley(
        Pos2::new(x + 22.0, rect.center().y - text.size().y * 0.5),
        text,
        p.fg,
    );
    if response.has_focus() {
        widgets::focus_ring(ui, rect, theme::radius::PILL, p);
    }
    response.clicked()
        || (response.has_focus()
            && ui.input(|input| {
                input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
            }))
}

/// Full Home-state recovery card for typed boot failures.
pub fn recovery_card(ui: &mut Ui, app: &mut RustChamber, p: &Palette, area: Rect) {
    let Some(kind) = recovery_kind(&app.model, &app.settings) else {
        return;
    };
    let Some(outcome) = app.model.boot.outcome.clone() else {
        return;
    };
    let copy = recovery_copy(kind, &outcome);
    let details = recovery_details(kind, &outcome);
    let actions = recovery_actions(kind);
    let pending = app.model.boot.pending;
    let width = (area.width() - 32.0).clamp(220.0, 540.0);
    let mut chosen: Option<RecoveryAction> = None;
    egui::Area::new(Id::unique("home/recovery"))
        .order(egui::Order::Middle)
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(area.center())
        .constrain(false)
        .show(ui.ctx(), |ui| {
            ui.set_width(width);
            egui::Frame::new()
                .fill(p.card)
                .stroke(Stroke::new(theme::BORDER, p.border))
                .corner_radius(theme::radius::XL)
                .inner_margin(22.0)
                .show(ui, |ui| {
                    ui.set_width(width - 44.0);
                    let (logo_rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
                    logo::paint(
                        ui.painter(),
                        Rect::from_center_size(logo_rect.center(), Vec2::splat(36.0)),
                        p.fade(p.fg, 0.45),
                    );
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(&copy.title)
                                .font(theme::font_semibold(17.0))
                                .color(if kind == RecoveryKind::LocalUnavailable {
                                    p.error_text
                                } else {
                                    p.fg
                                }),
                        );
                    });
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&copy.body)
                                .font(theme::font(theme::TEXT_UI_LABEL))
                                .color(p.fg_muted),
                        )
                        .wrap(),
                    );
                    if let Some(hint) = &copy.hint {
                        ui.add_space(6.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(hint)
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.fg_muted),
                            )
                            .wrap(),
                        );
                    }
                    if pending {
                        ui.add_space(8.0);
                        status_line(ui, p, "Checking…", p.fg_muted);
                    }
                    ui.add_space(14.0);
                    display_recovery_buttons(
                        ui,
                        p,
                        actions,
                        pending,
                        kind == RecoveryKind::LocalUnavailable,
                        &mut chosen,
                    );
                });
        });
    if let Some(action) = chosen {
        match action {
            RecoveryAction::CopyDetails => {
                ui.ctx().copy_text(details);
                app.model
                    .toast(ToastKind::Info, "Connection details copied.");
            }
            other => apply_recovery_action(app, ui.ctx(), other),
        }
    }
}

fn display_recovery_buttons(
    ui: &mut Ui,
    p: &Palette,
    actions: &[RecoveryAction],
    pending: bool,
    local_variant: bool,
    chosen: &mut Option<RecoveryAction>,
) {
    ui.horizontal_wrapped(|ui| {
        for action in actions {
            let (label, icon, variant) = match action {
                RecoveryAction::Retry => (
                    if pending { "Retrying…" } else { "Retry" },
                    Some(Icon::Refresh),
                    widgets::ButtonVariant::Primary,
                ),
                RecoveryAction::SetUpLocal => (
                    "Set up local",
                    Some(Icon::Terminal),
                    widgets::ButtonVariant::Secondary,
                ),
                RecoveryAction::UseAnotherServer => (
                    if local_variant {
                        "Connect to a server…"
                    } else {
                        "Use another server"
                    },
                    Some(Icon::Server),
                    widgets::ButtonVariant::Secondary,
                ),
                RecoveryAction::UseThisComputer => (
                    "Use this computer instead",
                    Some(Icon::Terminal),
                    widgets::ButtonVariant::Outline,
                ),
                RecoveryAction::OpenSettingsGeneral => (
                    "Open Settings → General",
                    Some(Icon::Settings),
                    widgets::ButtonVariant::Outline,
                ),
                RecoveryAction::OpenInstallGuide => (
                    "Open installation guide",
                    Some(Icon::ArrowUpRight),
                    widgets::ButtonVariant::Outline,
                ),
                RecoveryAction::CopyDetails => (
                    "Copy details",
                    Some(Icon::Copy),
                    widgets::ButtonVariant::Ghost,
                ),
            };
            let enabled = !(pending && matches!(action, RecoveryAction::Retry));
            if widgets::button_ex(
                ui,
                label,
                icon,
                variant,
                widgets::ButtonSize::Md,
                enabled,
                p,
            )
            .clicked()
            {
                *chosen = Some(*action);
            }
        }
    });
}

fn apply_recovery_action(app: &mut RustChamber, ctx: &egui::Context, action: RecoveryAction) {
    match action {
        RecoveryAction::Retry => {
            let Some(target) = app
                .model
                .boot
                .outcome
                .as_ref()
                .map(|outcome| outcome.target.clone())
            else {
                return;
            };
            if app.model.boot.begin_request(Some(target.clone())) {
                app.backend.send(Action::ResolveBoot { target });
                ctx.request_repaint();
            }
        }
        RecoveryAction::SetUpLocal => open_at(app, OnboardingStage::Local, true),
        RecoveryAction::UseAnotherServer => open_at(app, OnboardingStage::Remote, true),
        RecoveryAction::UseThisComputer => {
            let target = BootTarget::Local;
            if app.model.boot.begin_request(Some(target.clone())) {
                app.backend.send(Action::ResolveBoot { target });
                ctx.request_repaint();
            }
        }
        RecoveryAction::OpenSettingsGeneral => {
            app.ui.show_settings = true;
            crate::settings::open_server(ctx);
        }
        RecoveryAction::OpenInstallGuide => {
            let _ = open::that_detached(COPY_GUIDE_URL);
        }
        RecoveryAction::CopyDetails => {}
    }
}

// Re-exported for tests and small helpers.
pub fn url_error_for(kind: ConnectionKind, value: &str) -> Option<String> {
    validate_remote_url(kind, value).err()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_app::{BootConnection, CliStatus};

    fn settings() -> Settings {
        Settings::default()
    }

    fn outcome(target: BootTarget, status: ProbeStatus) -> BootOutcome {
        BootOutcome {
            target,
            connection: None,
            missing: false,
            status,
            cli: CliStatus::Missing,
            server_version: None,
        }
    }

    #[test]
    fn stage_machine_transitions_and_round_trips() {
        assert_eq!(OnboardingStage::default(), OnboardingStage::Welcome);
        assert_eq!(
            OnboardingStage::Welcome.next(),
            Some(OnboardingStage::Local)
        );
        assert_eq!(OnboardingStage::Local.next(), Some(OnboardingStage::Ready));
        assert_eq!(OnboardingStage::Remote.next(), Some(OnboardingStage::Ready));
        assert_eq!(OnboardingStage::Ready.next(), None);
        assert_eq!(
            OnboardingStage::Local.back(),
            Some(OnboardingStage::Welcome)
        );
        assert_eq!(
            OnboardingStage::Remote.back(),
            Some(OnboardingStage::Welcome)
        );
        assert_eq!(OnboardingStage::Ready.back(), None);
        for stage in [
            OnboardingStage::Welcome,
            OnboardingStage::Local,
            OnboardingStage::Remote,
            OnboardingStage::Ready,
        ] {
            assert_eq!(OnboardingStage::from_key(stage.key()), Some(stage));
        }
    }

    #[test]
    fn gating_table_matches_launch_rules() {
        let fresh = settings();
        assert!(should_show(&fresh, false, false, false, false));
        assert!(!should_show(&fresh, true, false, false, false));
        assert!(!should_show(&fresh, false, true, false, false));
        assert!(!should_show(&fresh, false, false, true, false));
        assert!(!should_show(&fresh, false, false, false, true));

        let mut done = settings();
        done.onboarding_done = true;
        assert!(!should_show(&done, false, false, false, false));

        let mut mid = settings();
        mid.onboarding_last_step = Some("remote".into());
        assert_eq!(resume_stage(&mid), OnboardingStage::Remote);
        mid.onboarding_last_step = Some("local".into());
        assert_eq!(resume_stage(&mid), OnboardingStage::Local);
        mid.onboarding_last_step = Some("bogus".into());
        assert_eq!(resume_stage(&mid), OnboardingStage::Welcome);
    }

    #[test]
    fn chip_only_shows_after_skip_without_projects() {
        let mut settings = settings();
        assert!(!show_get_started_chip(&settings, false));
        settings.onboarding_done = true;
        assert!(!show_get_started_chip(&settings, false));
        settings.onboarding_skipped = true;
        assert!(show_get_started_chip(&settings, false));
        assert!(!show_get_started_chip(&settings, true));
    }

    #[test]
    fn connect_enable_rules_follow_probe_table() {
        assert!(!connect_enabled(None, true));
        assert!(connect_enabled(
            Some(&ProbeStatus::Ok { latency_ms: 4 }),
            false
        ));
        assert!(connect_enabled(
            Some(&ProbeStatus::UpdateRecommended {
                version: "2.1.0".into()
            }),
            false
        ));
        assert!(!connect_enabled(Some(&ProbeStatus::Auth), false));
        assert!(connect_enabled(Some(&ProbeStatus::Auth), true));
        for blocking in [
            ProbeStatus::Incompatible {
                version: "1.2.3".into(),
            },
            ProbeStatus::WrongService,
            ProbeStatus::Unreachable {
                reason: "closed".into(),
            },
        ] {
            assert!(!connect_enabled(Some(&blocking), true));
        }
    }

    #[test]
    fn recovery_variant_matrix_covers_each_probe_state() {
        assert_eq!(
            recovery_from_outcome(&outcome(
                BootTarget::Local,
                ProbeStatus::Unreachable {
                    reason: "missing".into()
                }
            )),
            Some(RecoveryKind::LocalUnavailable)
        );
        assert_eq!(
            recovery_from_outcome(&outcome(
                BootTarget::Local,
                ProbeStatus::Ok { latency_ms: 1 }
            )),
            None
        );
        let connection = BootTarget::Connection("conn:1".into());
        assert_eq!(
            recovery_from_outcome(&outcome(
                connection.clone(),
                ProbeStatus::Unreachable {
                    reason: "down".into()
                }
            )),
            Some(RecoveryKind::RemoteUnreachable)
        );
        assert_eq!(
            recovery_from_outcome(&outcome(connection.clone(), ProbeStatus::Auth)),
            Some(RecoveryKind::RemoteAuth)
        );
        assert_eq!(
            recovery_from_outcome(&outcome(connection.clone(), ProbeStatus::WrongService)),
            Some(RecoveryKind::RemoteWrongService)
        );
        assert_eq!(
            recovery_from_outcome(&outcome(
                connection.clone(),
                ProbeStatus::Incompatible {
                    version: "1.0".into()
                }
            )),
            Some(RecoveryKind::RemoteIncompatible)
        );
        let mut missing = outcome(
            connection.clone(),
            ProbeStatus::Unreachable {
                reason: "gone".into(),
            },
        );
        missing.missing = true;
        assert_eq!(
            recovery_from_outcome(&missing),
            Some(RecoveryKind::RemoteMissing)
        );
        assert_eq!(
            recovery_from_outcome(&outcome(
                connection,
                ProbeStatus::UpdateRecommended {
                    version: "2.1.0".into()
                }
            )),
            None
        );
    }

    #[test]
    fn recovery_copy_and_action_matrix_are_stable() {
        let local = outcome(
            BootTarget::Local,
            ProbeStatus::Unreachable {
                reason: "OpenCode binary not found.".into(),
            },
        );
        let copy = recovery_copy(RecoveryKind::LocalUnavailable, &local);
        assert_eq!(copy.title, "OpenCode isn't available");
        assert!(copy.body.contains("OpenCode binary not found."));
        assert_eq!(
            recovery_actions(RecoveryKind::LocalUnavailable),
            &[
                RecoveryAction::Retry,
                RecoveryAction::SetUpLocal,
                RecoveryAction::UseAnotherServer,
                RecoveryAction::OpenInstallGuide,
                RecoveryAction::CopyDetails,
            ]
        );

        let mut remote = outcome(
            BootTarget::Connection("conn:1".into()),
            ProbeStatus::Unreachable {
                reason: "connection refused".into(),
            },
        );
        remote.connection = Some(BootConnection {
            id: "conn:1".into(),
            name: "Build box".into(),
            kind: ConnectionKind::Endpoint,
            endpoint: Some("https://user:secret@box.example.com:8443/private?token=abc".into()),
            ssh: None,
        });
        let remote_copy = recovery_copy(RecoveryKind::RemoteUnreachable, &remote);
        assert_eq!(remote_copy.title, "Can't reach Build box");
        assert!(remote_copy.body.contains("https://box.example.com:8443"));
        assert!(!remote_copy.body.contains("secret"));
        assert!(!remote_copy.body.contains("token"));
        assert!(!remote_copy.body.contains("private"));
        assert_eq!(
            recovery_actions(RecoveryKind::RemoteUnreachable),
            &[
                RecoveryAction::Retry,
                RecoveryAction::UseAnotherServer,
                RecoveryAction::UseThisComputer,
                RecoveryAction::CopyDetails,
            ]
        );
        assert_eq!(
            recovery_actions(RecoveryKind::RemoteMissing),
            &[
                RecoveryAction::UseAnotherServer,
                RecoveryAction::UseThisComputer
            ]
        );

        let incompatible = recovery_copy(
            RecoveryKind::RemoteIncompatible,
            &outcome(
                BootTarget::Connection("conn:2".into()),
                ProbeStatus::Incompatible {
                    version: "1.4.0".into(),
                },
            ),
        );
        assert_eq!(incompatible.title, "Server update required");
        assert!(incompatible.body.contains("OpenCode 1.4.0"));
    }

    #[test]
    fn host_redaction_removes_credentials_paths_and_queries() {
        assert_eq!(
            redact_host("https://user:pass@example.com:8443/private/path?token=abc#frag"),
            "https://example.com:8443"
        );
        assert_eq!(
            redact_host("http://127.0.0.1:4096/some/path"),
            "http://127.0.0.1:4096"
        );
        assert_eq!(
            redact_host("https://example.com/private"),
            "https://example.com"
        );
        assert_eq!(
            redact_host("ssh user@linux.example.com"),
            "linux.example.com"
        );
        assert_eq!(redact_host(""), "server");
    }

    #[test]
    fn recovery_details_are_redacted() {
        let mut remote = outcome(
            BootTarget::Connection("conn:1".into()),
            ProbeStatus::Unreachable {
                reason: "connection refused".into(),
            },
        );
        remote.connection = Some(BootConnection {
            id: "conn:1".into(),
            name: "Prod".into(),
            kind: ConnectionKind::Endpoint,
            endpoint: Some("https://user:secret@prod.example.com/api?token=abc".into()),
            ssh: None,
        });
        let details = recovery_details(RecoveryKind::RemoteUnreachable, &remote);
        assert!(details.contains("https://prod.example.com"));
        assert!(!details.contains("secret"));
        assert!(!details.contains("token"));
    }

    #[test]
    fn url_validation_reports_inline_errors() {
        assert!(url_error_for(ConnectionKind::Endpoint, "http://127.0.0.1:4096").is_none());
        assert!(url_error_for(ConnectionKind::Endpoint, "https://example.com").is_none());
        assert_eq!(
            url_error_for(ConnectionKind::Endpoint, "not a url").as_deref(),
            Some(COPY_URL_INVALID)
        );
        assert_eq!(
            url_error_for(ConnectionKind::Endpoint, "").as_deref(),
            Some(COPY_URL_INVALID)
        );
        assert!(url_error_for(ConnectionKind::Ssh, "user@example.com").is_none());
        assert!(url_error_for(ConnectionKind::Ssh, "ssh -N host").is_some());
    }

    #[test]
    fn install_command_is_os_aware() {
        if cfg!(windows) {
            assert_eq!(install_command(), "npm install -g @opencode/cli");
        } else {
            assert!(install_command().contains("opencode.ai/v2/install"));
        }
    }
}
