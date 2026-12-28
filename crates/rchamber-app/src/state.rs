use std::collections::{BTreeMap, HashMap, HashSet};

use rchamber_api::ProbeStatus;
use rchamber_api::models::ServerInfo;
use rchamber_api::models::{
    Agent, AssistantMessage, Command, FileDiff, McpServer, Message, MessageTime, Model, ModelRef,
    Part, PermissionRequest, Project, Provider, ReasoningPart, Session, StructuredError, TextPart,
    ToolPart, ToolState, VcsInfo,
};
use rchamber_ext::Widget;

use crate::action::{
    BackendEvent, BootOutcome, BootTarget, CapabilityPrompt, Connection, ExecutionState, LiveEvent,
    ToastKind, TrackedProject,
};
use crate::attachments::AttachmentItem;
use crate::connections::{ConnectionKind, ConnectionsStore};
use crate::files::ContentHit;
use crate::search::{SearchHit, SearchIndexStatus, SearchScope};
use crate::snippets::Snippet;
use crate::workspace::{ProjectEntry, WorkspaceStore, paths_match};

pub const TOAST_LIFETIME_MS: f64 = 4_000.0;
pub const TOAST_EXIT_MS: f64 = 110.0;

#[derive(Clone, Debug)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub message: String,
    pub created: f64,
}

/// A permission request waiting for a decision, tracked for every session so
/// notifications, tray status, and the active chat all read one authority.
#[derive(Clone, Debug)]
pub struct PendingPermission {
    pub session_id: String,
    pub request_id: String,
    /// Tool or action asking for permission.
    pub action: String,
    /// Resources the action wants to touch.
    pub resources: Vec<String>,
    /// Patterns the server accepts as "always allow" for this request.
    pub save: Vec<String>,
    /// Human-readable title or message supplied with the request.
    pub title: Option<String>,
    /// Timestamp when the request was first recorded.
    pub asked_at: f64,
    request: PermissionRequest,
}

impl PendingPermission {
    pub fn from_request(request: PermissionRequest, asked_at: f64) -> Self {
        Self {
            session_id: request.session_id.clone(),
            request_id: request.id.clone(),
            action: request.action.clone(),
            resources: request.resources.clone(),
            save: request.save.clone(),
            title: request.message.clone(),
            asked_at,
            request,
        }
    }

    /// Full wire request, used to keep the active chat's permission cards in
    /// sync with the model-wide map.
    pub fn request(&self) -> &PermissionRequest {
        &self.request
    }
}

impl PartialEq for PendingPermission {
    fn eq(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.request_id == other.request_id
            && self.action == other.action
            && self.resources == other.resources
            && self.save == other.save
            && self.title == other.title
            && self.asked_at == other.asked_at
    }
}

#[derive(Clone, Debug)]
pub struct Chat {
    pub session: Session,
    pub messages: Vec<Message>,
    pub loading: bool,
    pub busy: bool,
    pub awaiting_permission: bool,
    pub draft: String,
    pub pending: Vec<PermissionRequest>,
    pub forms: Vec<rchamber_api::models::FormRequest>,
    pub diff: Vec<FileDiff>,
    pub context_usage: Option<serde_json::Value>,
    pub context_usage_loading: bool,
    pub context_usage_stamp: usize,
    pub inbox: Vec<serde_json::Value>,
    pub error: Option<String>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
    pub scroll_to_bottom: bool,
    pub model: Option<ModelRef>,
    pub agent: Option<String>,
    pub turn_started: Option<f64>,
}

impl Chat {
    pub fn new(session: Session) -> Self {
        let model = session.model.clone();
        let agent = session.agent.clone();
        Self {
            session,
            messages: Vec::new(),
            loading: true,
            busy: false,
            awaiting_permission: false,
            draft: String::new(),
            pending: Vec::new(),
            forms: Vec::new(),
            diff: Vec::new(),
            context_usage: None,
            context_usage_loading: false,
            context_usage_stamp: 0,
            inbox: Vec::new(),
            error: None,
            has_more: false,
            next_cursor: None,
            scroll_to_bottom: true,
            model,
            agent,
            turn_started: None,
        }
    }

    pub fn title(&self) -> &str {
        self.session.title()
    }

    fn assistant_mut(&mut self, id: &str) -> &mut AssistantMessage {
        let position = self.messages.iter().position(|m| m.id() == Some(id));
        let index = match position {
            Some(index) if matches!(self.messages[index], Message::Assistant(_)) => index,
            Some(index) => {
                self.messages[index] = Message::Assistant(Box::new(assistant_message(id)));
                index
            }
            None => {
                self.messages
                    .push(Message::Assistant(Box::new(assistant_message(id))));
                self.messages.len() - 1
            }
        };
        match &mut self.messages[index] {
            Message::Assistant(message) => message,
            _ => unreachable!(),
        }
    }

    fn tool_mut(&mut self, message_id: &str, tool_id: &str) -> &mut ToolPart {
        let assistant = self.assistant_mut(message_id);
        let index = assistant
            .content
            .iter()
            .position(|part| matches!(part, Part::Tool(tool) if tool.id == tool_id));
        let index = match index {
            Some(index) => index,
            None => {
                assistant.content.push(Part::Tool(Box::new(ToolPart {
                    id: tool_id.to_string(),
                    name: String::new(),
                    executed: false,
                    state: ToolState::Streaming(Default::default()),
                    time: Default::default(),
                    native: None,
                })));
                assistant.content.len() - 1
            }
        };
        match &mut assistant.content[index] {
            Part::Tool(tool) => tool,
            _ => unreachable!(),
        }
    }

    fn set_text(
        &mut self,
        message_id: &str,
        ordinal: usize,
        text: Option<&str>,
        delta: Option<&str>,
    ) {
        let assistant = self.assistant_mut(message_id);
        let mut seen = 0usize;
        let mut target = None;
        for (index, part) in assistant.content.iter().enumerate() {
            if matches!(part, Part::Text(_)) {
                if seen == ordinal {
                    target = Some(index);
                    break;
                }
                seen += 1;
            }
        }
        let index = match target {
            Some(index) => index,
            None => {
                assistant.content.push(Part::Text(TextPart {
                    text: String::new(),
                    native: None,
                }));
                assistant.content.len() - 1
            }
        };
        if let Part::Text(part) = &mut assistant.content[index] {
            match (text, delta) {
                (Some(full), _) => part.text = full.to_string(),
                (None, Some(fragment)) => part.text.push_str(fragment),
                _ => {}
            }
        }
    }

    fn set_reasoning(
        &mut self,
        message_id: &str,
        ordinal: usize,
        text: Option<&str>,
        delta: Option<&str>,
    ) {
        let assistant = self.assistant_mut(message_id);
        let mut seen = 0usize;
        let mut target = None;
        for (index, part) in assistant.content.iter().enumerate() {
            if matches!(part, Part::Reasoning(_)) {
                if seen == ordinal {
                    target = Some(index);
                    break;
                }
                seen += 1;
            }
        }
        let index = match target {
            Some(index) => index,
            None => {
                assistant.content.push(Part::Reasoning(ReasoningPart {
                    text: String::new(),
                    time: None,
                    native: None,
                }));
                assistant.content.len() - 1
            }
        };
        if let Part::Reasoning(part) = &mut assistant.content[index] {
            match (text, delta) {
                (Some(full), _) => part.text = full.to_string(),
                (None, Some(fragment)) => part.text.push_str(fragment),
                _ => {}
            }
        }
    }
}

fn assistant_message(id: &str) -> AssistantMessage {
    AssistantMessage {
        id: id.to_string(),
        time: MessageTime {
            created: now_ms(),
            streamed: None,
            completed: None,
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
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    Idle,
    Connecting,
    Ready,
    Failed,
}

/// Results of a palette content search (`#` mode, contents).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContentSearchState {
    pub request_id: u64,
    pub query: String,
    pub hits: Vec<ContentHit>,
    pub done: bool,
    pub truncated: bool,
    pub error: Option<String>,
}

/// Latest palette message-search results and the request they belong to.
#[derive(Clone, Debug, Default)]
pub struct MessageSearchState {
    pub query: String,
    pub scope: SearchScope,
    pub request_id: u64,
    pub hits: Vec<SearchHit>,
    pub loaded: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct FilesState {
    pub tree: HashMap<String, Vec<rchamber_api::models::FileEntry>>,
    pub expanded: std::collections::HashSet<String>,
    pub preview: Option<(String, String)>,
    pub search: Vec<rchamber_api::models::FileEntry>,
    pub search_query: String,
    pub open_tabs: Vec<String>,
    pub active_tab: Option<String>,
    /// Content-search results for the palette.
    pub content_search: ContentSearchState,
    /// "Show gitignored" toggle in the file tree.
    pub show_ignored: bool,
    /// Directory paths the tree should reload on the next frame.
    pub pending_refresh: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ExtensionFailure {
    pub method: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct ExtensionLogLine {
    pub level: String,
    pub message: String,
    pub at: f64,
}

pub const EXTENSION_LOG_LINES: usize = 200;

#[derive(Default)]
pub struct ExtensionStoreState {
    pub requested: bool,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub index_url: Option<String>,
    pub entries: Vec<rchamber_ext::StoreEntry>,
    pub busy: HashSet<String>,
}

impl ExtensionStoreState {
    pub fn find(&self, id: &str) -> Option<&rchamber_ext::StoreEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }
}

#[derive(Default)]
pub struct ExtensionUiState {
    pub installed: Vec<rchamber_ext::InstalledExtension>,
    pub store: ExtensionStoreState,
    pub status: HashMap<String, Vec<Widget>>,
    pub panels: HashMap<String, Vec<Widget>>,
    pub panel_revisions: HashMap<String, u64>,
    pub blocks: HashMap<String, Vec<Widget>>,
    pub errors: HashMap<String, ExtensionFailure>,
    pub failures: HashMap<String, u64>,
    pub logs: HashMap<String, std::collections::VecDeque<ExtensionLogLine>>,
    pub badges: HashMap<String, i64>,
    pub mentions: Vec<crate::extensions::MentionRow>,
}

impl ExtensionUiState {
    pub fn set_panel(&mut self, extension_id: String, widgets: Vec<Widget>) {
        let revision = self
            .panel_revisions
            .entry(extension_id.clone())
            .or_default();
        *revision = revision.wrapping_add(1);
        self.panels.insert(extension_id, widgets);
    }

    pub fn panel_revision(&self, extension_id: &str) -> u64 {
        self.panel_revisions.get(extension_id).copied().unwrap_or(0)
    }

    pub fn log(&mut self, extension_id: &str, level: impl Into<String>, message: String) {
        let lines = self.logs.entry(extension_id.to_string()).or_default();
        lines.push_back(ExtensionLogLine {
            level: level.into(),
            message,
            at: now_ms(),
        });
        while lines.len() > EXTENSION_LOG_LINES {
            lines.pop_front();
        }
    }

    pub fn lines(&self, extension_id: &str) -> impl Iterator<Item = &ExtensionLogLine> {
        self.logs
            .get(extension_id)
            .into_iter()
            .flat_map(std::collections::VecDeque::iter)
    }

    pub fn failure_count(&self, extension_id: &str) -> u64 {
        self.failures.get(extension_id).copied().unwrap_or(0)
    }

    pub fn clear_logs(&mut self, extension_id: &str) {
        self.logs.remove(extension_id);
        self.failures.remove(extension_id);
    }
}

fn clear_failure(errors: &mut HashMap<String, ExtensionFailure>, extension_id: &str, method: &str) {
    if errors
        .get(extension_id)
        .is_some_and(|failure| failure.method == method)
    {
        errors.remove(extension_id);
    }
}

#[derive(Clone, Debug)]
pub enum GitBlob {
    Loading { request_id: u64 },
    Ready(Vec<u8>),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeState {
    pub request_id: u64,
    pub result: Option<ProbeStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryCheckState {
    pub request_id: u64,
    pub path: String,
    pub result: Result<String, String>,
}

/// Boot/probe state owned by the model and filled only by backend events.
#[derive(Clone, Debug, Default)]
pub struct BootState {
    pub outcome: Option<BootOutcome>,
    /// A boot request is in flight; buttons stay disabled and repeated
    /// identical requests are coalesced.
    pub pending: bool,
    pub pending_target: Option<BootTarget>,
    pub probe: Option<ProbeState>,
    pub binary_check: Option<BinaryCheckState>,
}

impl BootState {
    /// Marks a boot request in flight. Returns `false` when the same target is
    /// already pending so repeated clicks coalesce into one request.
    pub fn begin_request(&mut self, target: Option<BootTarget>) -> bool {
        if self.pending
            && match (&self.pending_target, &target) {
                (None, _) => true,
                (Some(_), None) => true,
                (Some(pending), Some(requested)) => pending == requested,
            }
        {
            return false;
        }
        self.pending = true;
        self.pending_target = target;
        true
    }

    pub fn finish_request(&mut self) {
        self.pending = false;
        self.pending_target = None;
    }
}

/// Read-only branch comparison view (`git diff <base>...HEAD`).
#[derive(Clone, Debug, Default)]
pub struct GitBranchView {
    /// Upstream of the checked-out branch, when configured.
    pub upstream: Option<String>,
    pub merge_base: Option<String>,
    /// Base revision used for the loaded diff (also used for blob specs).
    pub base: Option<String>,
    /// Human label for the base ("origin/main" or the picked branch).
    pub label: Option<String>,
    pub branches: Vec<String>,
    pub files: Vec<rchamber_git::NativeFileDiff>,
    pub truncated: bool,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    request_id: u64,
    applied_request: u64,
}

#[derive(Clone, Debug, Default)]
pub struct GitView {
    pub workspace: String,
    pub root: Option<String>,
    pub branch: GitBranchView,
    pub status: Option<rchamber_git::Status>,
    pub unstaged: Vec<rchamber_git::NativeFileDiff>,
    pub staged: Vec<rchamber_git::NativeFileDiff>,
    pub truncated: bool,
    pub loaded: bool,
    pub loading: bool,
    pub applying: bool,
    pub error: Option<String>,
    /// Stamp of the most recent refresh or apply request issued for this workspace.
    pub request_id: u64,
    /// Highest request stamp accepted, so older responses are discarded.
    pub applied_request: u64,
    pub revision: u64,
    pub refreshed_at: f64,
    pub blobs: HashMap<String, GitBlob>,
    blob_seq: u64,
}

/// Latest one-shot commit message draft result, keyed by request id.
#[derive(Clone, Debug, Default)]
pub struct CommitDraftView {
    pub workspace: String,
    pub request_id: u64,
    pub pending: bool,
    pub model: Option<ModelRef>,
    pub truncated: bool,
    pub result: Option<Result<crate::commit_message::CommitDraft, String>>,
}

/// GitHub pull-request card state for the Git panel. The last successful
/// result stays visible when a refresh fails so the card can show
/// "Unknown / last checked" instead of dropping data.
#[derive(Clone, Debug, Default)]
pub struct GitHubView {
    pub workspace: String,
    pub branch: String,
    pub pull: Option<crate::github::PullStatus>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub checked_at_ms: Option<i64>,
    pub request_id: u64,
    pub applied_request: u64,
    pub test_request_id: u64,
    pub test_result: Option<Result<String, String>>,
    pub create_result: Option<(u64, Result<crate::github::PullStatus, String>)>,
}

/// Phase of the walkthrough request currently shown in the Changes view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WalkthroughPhase {
    #[default]
    Idle,
    Loading,
    Generating,
}

/// Walkthrough state shared between the backend events and the Changes view.
#[derive(Clone, Debug, Default)]
pub struct WalkthroughState {
    pub workspace: String,
    pub phase: WalkthroughPhase,
    pub request_seq: u64,
    /// Newest request id the UI is waiting for; older results are ignored.
    pub pending_request: u64,
    /// Last displayed walkthrough (kept across edits so staleness can show).
    pub entry: Option<crate::walkthrough::StoredWalkthrough>,
    /// Key (target/model/language/content hash) of the newest lookup sent.
    pub lookup_key: Option<String>,
    /// Last blocked state, cleared on the next request or cancel.
    pub error: Option<crate::walkthrough::WalkthroughError>,
}

impl WalkthroughState {
    fn sync_workspace(&mut self, workspace: &str) {
        if self.workspace != workspace {
            *self = Self {
                workspace: workspace.to_string(),
                ..Self::default()
            };
        }
    }

    /// Starts tracking a cache lookup and returns its request id.
    pub fn begin_lookup(&mut self, workspace: &str, lookup_key: String) -> u64 {
        self.sync_workspace(workspace);
        self.request_seq = self.request_seq.max(self.pending_request) + 1;
        self.pending_request = self.request_seq;
        self.phase = WalkthroughPhase::Loading;
        self.lookup_key = Some(lookup_key);
        self.request_seq
    }

    /// Starts tracking a generation request and returns its request id.
    pub fn begin_generate(&mut self, workspace: &str, lookup_key: String) -> u64 {
        self.sync_workspace(workspace);
        self.request_seq = self.request_seq.max(self.pending_request) + 1;
        self.pending_request = self.request_seq;
        self.phase = WalkthroughPhase::Generating;
        self.lookup_key = Some(lookup_key);
        self.error = None;
        self.request_seq
    }

    /// Cancels locally and returns the request id the backend should stop.
    pub fn cancel(&mut self) -> Option<u64> {
        let former = (self.phase != WalkthroughPhase::Idle).then_some(self.pending_request);
        self.request_seq = self.request_seq.max(self.pending_request) + 1;
        self.pending_request = self.request_seq;
        self.phase = WalkthroughPhase::Idle;
        self.error = None;
        former
    }
}

/// Local usage roll-up loaded from `usage.sqlite` by the backend worker.
#[derive(Clone, Debug, Default)]
pub struct UsageView {
    /// At least one load response has been applied.
    pub loaded: bool,
    /// Full roll-up rows (day x project x model).
    pub rows: Vec<crate::usage::UsageRow>,
    /// Number of projects with a sync cursor.
    pub projects: usize,
    /// Last read error, if any.
    pub error: Option<String>,
}

/// Last-known provider quota snapshots cached by the backend worker.
#[derive(Clone, Debug, Default)]
pub struct QuotaView {
    /// At least one cache load response has been applied.
    pub loaded: bool,
    pub snapshots: BTreeMap<String, crate::quota::CachedQuota>,
}

impl QuotaView {
    pub fn snapshot(
        &self,
        provider: crate::quota::QuotaProvider,
    ) -> Option<&crate::quota::CachedQuota> {
        self.snapshots.get(provider.id())
    }

    pub fn apply(&mut self, snapshots: Vec<crate::quota::CachedQuota>) {
        self.loaded = true;
        self.snapshots = snapshots
            .into_iter()
            .map(|snapshot| (snapshot.provider.id().to_string(), snapshot))
            .collect();
    }
}

pub struct AppModel {
    pub connection: Connection,
    pub connection_detail: Option<String>,
    pub boot: BootState,
    pub server: Option<ServerInfo>,
    pub sessions: Vec<Session>,
    pub session_previews: HashMap<String, String>,
    pub preview_pending: HashSet<String>,
    pub projects: Vec<Project>,
    pub projects_by_connection: HashMap<String, Vec<Project>>,
    pub workspace_store: WorkspaceStore,
    pub connections: ConnectionsStore,
    pub models: Vec<Model>,
    pub providers: Vec<Provider>,
    pub agents: Vec<Agent>,
    pub commands: Vec<Command>,
    pub skills: Vec<rchamber_api::models::Skill>,
    pub mcp: Vec<McpServer>,
    pub snippets: Vec<Snippet>,
    pub files: FilesState,
    pub attachments: HashMap<String, Vec<AttachmentItem>>,
    pub vcs: Option<VcsInfo>,
    pub git: GitView,
    pub commit_draft: CommitDraftView,
    pub github: GitHubView,
    pub walkthrough: WalkthroughState,
    pub workspace: Option<String>,
    pub active: Option<Chat>,
    /// Pending permission requests keyed by request id across every session.
    /// The active chat's `pending` and `awaiting_permission` fields are derived
    /// from this map.
    pub pending_permissions: BTreeMap<String, PendingPermission>,
    pub drafts: HashMap<String, String>,
    pub drafts_changed_at: f64,
    pub search: String,
    pub toasts: Vec<Toast>,
    pub toasts_paused: bool,
    pub startup: Startup,
    toast_seq: u64,
    pub composer_focus: bool,
    pub show_settings: bool,
    pub show_sidebar: bool,
    pub palette_open: bool,
    pub extensions: ExtensionUiState,
    pub pending_open_session: Option<String>,
    pub pending_open_url: Option<String>,
    pub pending_clipboard: Option<String>,
    pub pending_compose: Option<String>,
    pub pending_extension_panel: Option<String>,
    pub pending_extension_approval: Option<String>,
    /// Queued per-project capability prompts awaiting a user decision.
    pub capability_prompts: Vec<CapabilityPrompt>,
    /// Local message index status (counts, size, progress).
    pub search_status: SearchIndexStatus,
    /// Latest palette message-search response.
    pub message_search: MessageSearchState,
    /// Scheduled tasks, run history and loop approvals from the backend.
    pub scheduled: ScheduledState,
    /// Session goals keyed by session id.
    pub goals: BTreeMap<String, crate::goals::Goal>,
    /// Local usage roll-up shown on the Usage & Stats page.
    pub usage: UsageView,
    /// Cached provider quota snapshots.
    pub quota: QuotaView,
    /// Project OpenCode config trust decisions and active project status.
    pub project_trust: ProjectTrustState,
    /// Last confirmed MCP config write result (newest wins).
    pub mcp_result: Option<McpConfigResultView>,
    pub mcp_result_seq: u64,
}

/// One stored project config trust decision for Settings → Trust.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectTrustEntry {
    /// Canonical project folder key.
    pub directory: String,
    pub decision: rchamber_trust::ProjectConfigDecision,
}

/// Trust snapshot of the active local project's OpenCode config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveProjectConfigTrust {
    /// Canonical project folder key.
    pub directory: String,
    /// Config file path (existing or intended).
    pub path: String,
    pub status: rchamber_trust::ProjectConfigStatus,
    /// Parse/read error for the config file, if any.
    pub parse_error: Option<String>,
}

/// UI copy of the project config trust store.
#[derive(Clone, Debug, Default)]
pub struct ProjectTrustState {
    pub active: Option<ActiveProjectConfigTrust>,
    pub entries: Vec<ProjectTrustEntry>,
    pub loaded: bool,
}

/// UI copy of the last MCP config write result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConfigResultView {
    pub seq: u64,
    pub request_id: u64,
    pub operation: String,
    pub entry_id: String,
    pub label: String,
    pub scope: crate::opencode_config::ConfigScope,
    pub result: Result<crate::McpConfigOutcomeView, String>,
}

/// UI copy of the backend scheduler store.
#[derive(Clone, Debug, Default)]
pub struct ScheduledState {
    pub tasks: Vec<crate::scheduled::ScheduledTask>,
    pub runs: Vec<crate::scheduled::ScheduledRun>,
    pub loops: Vec<crate::scheduled::LoopApproval>,
    /// True when this window holds the scheduler lease.
    pub leader: bool,
    /// True after the first snapshot arrived from the backend.
    pub loaded: bool,
}

impl Default for AppModel {
    fn default() -> Self {
        Self {
            connection: Connection::Disconnected,
            connection_detail: None,
            boot: BootState::default(),
            server: None,
            sessions: Vec::new(),
            session_previews: HashMap::new(),
            preview_pending: HashSet::new(),
            projects: Vec::new(),
            projects_by_connection: HashMap::new(),
            workspace_store: WorkspaceStore::load(),
            connections: ConnectionsStore::load(),
            models: Vec::new(),
            providers: Vec::new(),
            agents: Vec::new(),
            commands: Vec::new(),
            skills: Vec::new(),
            mcp: Vec::new(),
            snippets: Vec::new(),
            files: FilesState::default(),
            attachments: HashMap::new(),
            vcs: None,
            git: GitView::default(),
            commit_draft: CommitDraftView::default(),
            github: GitHubView::default(),
            walkthrough: WalkthroughState::default(),
            workspace: None,
            active: None,
            pending_permissions: BTreeMap::new(),
            drafts: HashMap::new(),
            drafts_changed_at: 0.0,
            search: String::new(),
            toasts: Vec::new(),
            toasts_paused: false,
            startup: Startup::Idle,
            toast_seq: 0,
            composer_focus: true,
            show_settings: false,
            show_sidebar: true,
            palette_open: false,
            extensions: ExtensionUiState::default(),
            pending_open_session: None,
            pending_open_url: None,
            pending_clipboard: None,
            pending_compose: None,
            pending_extension_panel: None,
            pending_extension_approval: None,
            capability_prompts: Vec::new(),
            search_status: SearchIndexStatus::default(),
            message_search: MessageSearchState::default(),
            scheduled: ScheduledState::default(),
            goals: BTreeMap::new(),
            usage: UsageView::default(),
            quota: QuotaView::default(),
            project_trust: ProjectTrustState::default(),
            mcp_result: None,
            mcp_result_seq: 0,
        }
    }
}

impl AppModel {
    pub fn apply(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::Connection(connection) => {
                self.connection = connection.clone();
                self.startup = match connection {
                    Connection::Connecting => Startup::Connecting,
                    Connection::Ready => Startup::Ready,
                    Connection::Failed(_) | Connection::Disconnected => Startup::Failed,
                    Connection::Reconnecting(_) => self.startup,
                };
                // A dropped connection after a successful boot has no typed
                // reason; clear the stale successful outcome so the generic
                // failure card is used until the next boot outcome arrives.
                if matches!(connection, Connection::Failed(_))
                    && self
                        .boot
                        .outcome
                        .as_ref()
                        .is_some_and(|outcome| outcome.status.is_connectable())
                {
                    self.boot.outcome = None;
                }
                // Requests belong to the server that asked them. A new
                // connection attempt or a lost connection invalidates them;
                // a transient SSE reconnect keeps the same server and map.
                if matches!(
                    self.connection,
                    Connection::Connecting | Connection::Failed(_) | Connection::Disconnected
                ) {
                    self.clear_pending_permissions();
                }
            }
            BackendEvent::BootOutcome(outcome) => {
                self.boot.finish_request();
                self.boot.outcome = Some(*outcome);
            }
            BackendEvent::ProbeResult { request_id, status } => {
                self.boot.probe = Some(ProbeState {
                    request_id,
                    result: Some(status),
                });
            }
            BackendEvent::BinaryValidated {
                request_id,
                path,
                result,
            } => {
                self.boot.binary_check = Some(BinaryCheckState {
                    request_id,
                    path,
                    result,
                });
            }
            BackendEvent::Server(info) => {
                self.connection_detail =
                    Some(format!("OpenCode {} Â· pid {}", info.version, info.pid));
                self.server = Some(*info);
            }
            BackendEvent::Sessions(sessions) => {
                self.sessions = sessions;
                if let Some(chat) = &mut self.active
                    && let Some(session) = self.sessions.iter().find(|s| s.id == chat.session.id)
                {
                    chat.session = session.clone();
                }
            }
            BackendEvent::SessionUpsert(session) => {
                let session = *session;
                if let Some(chat) = &mut self.active
                    && chat.session.id == session.id
                {
                    chat.session = session.clone();
                }
                upsert(&mut self.sessions, session);
            }
            BackendEvent::SessionActivated(session) => {
                let session = *session;
                let id = session.id.clone();
                let draft = self.drafts.get(&id).cloned().unwrap_or_default();
                let mut chat = Chat::new(session.clone());
                chat.draft = draft;
                chat.model = session.model.clone();
                chat.agent = session.agent.clone();
                if let Some(project) = self.workspace_store.project_for_session(&session) {
                    let project_id = project.id.clone();
                    self.workspace_store.mark_active_project(&project_id);
                }
                // Opening a session clears its explicit unread flag.
                self.workspace_store.mark_read(&id);
                self.workspace_store.save();
                self.active = Some(chat);
                self.sync_active_permissions();
                upsert(&mut self.sessions, session);
                self.composer_focus = true;
            }
            BackendEvent::SessionRemoved(id) => {
                self.remove_session_local(&id);
            }
            BackendEvent::Messages {
                session_id,
                messages,
            } => {
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    let busy = infer_busy(&messages);
                    chat.messages = merge_messages(&chat.messages, messages, chat.busy || busy);
                    chat.busy = busy;
                    if busy && chat.turn_started.is_none() {
                        chat.turn_started = Some(now_ms());
                    }
                    chat.loading = false;
                    chat.error = None;
                    chat.scroll_to_bottom = true;
                }
            }
            BackendEvent::OlderMessages {
                session_id,
                messages,
                next,
            } => {
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    let mut merged = messages;
                    merged.extend(std::mem::take(&mut chat.messages));
                    chat.messages = merged;
                    chat.next_cursor = next;
                    chat.has_more = chat.next_cursor.is_some();
                }
            }
            BackendEvent::Live(event) => self.apply_live(event),
            BackendEvent::Models(models) => self.models = models,
            BackendEvent::Providers(providers) => self.providers = providers,
            BackendEvent::Agents(agents) => self.agents = agents,
            BackendEvent::Commands(commands) => self.commands = commands,
            BackendEvent::Projects {
                connection,
                projects,
            } => {
                let key = crate::connections::server_key(connection.as_deref());
                self.projects_by_connection
                    .insert(key.clone(), projects.clone());
                if key == self.active_server_key() {
                    self.projects = projects;
                }
            }
            BackendEvent::SessionMetadataUpdated(session) => {
                let session = *session;
                if let Some(chat) = &mut self.active
                    && chat.session.id == session.id
                {
                    chat.session = session.clone();
                }
                upsert(&mut self.sessions, session);
            }
            BackendEvent::SessionViewed { id, idle } => {
                self.mark_viewed_local(&id, idle);
                if let Some(chat) = &mut self.active
                    && chat.session.id == id
                {
                    chat.session.time.viewed = Some(
                        chat.session
                            .time
                            .viewed
                            .map_or(idle, |viewed| viewed.max(idle)),
                    );
                }
            }
            BackendEvent::SessionPreview { id, text } => {
                self.preview_pending.remove(&id);
                self.session_previews.insert(id, text);
            }
            BackendEvent::Permissions {
                session_id,
                requests,
            } => {
                self.replace_session_permissions(&session_id, requests);
            }
            BackendEvent::Forms { session_id, forms } => {
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.forms = forms;
                }
            }
            BackendEvent::Diff { session_id, files } => {
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.diff = files;
                }
            }
            BackendEvent::ContextUsage { session_id, usage } => {
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.context_usage = usage;
                    chat.context_usage_loading = false;
                    chat.context_usage_stamp = chat.messages.len();
                }
            }
            BackendEvent::Vcs(vcs) => self.vcs = vcs,
            BackendEvent::Files { path, entries } => {
                self.files.tree.insert(path, entries);
            }
            BackendEvent::FileContents { path, bytes } => {
                let text = String::from_utf8_lossy(&bytes).to_string();
                if !self.files.open_tabs.iter().any(|tab| tab == &path) {
                    self.files.open_tabs.push(path.clone());
                }
                self.files.active_tab = Some(path.clone());
                self.files.preview = Some((path, text));
            }
            BackendEvent::FileSearch { entries, .. } => {
                self.files.search = entries;
            }
            BackendEvent::Skills(skills) => self.skills = skills,
            BackendEvent::Mcp(servers) => self.mcp = servers,
            BackendEvent::Snippets(snippets) => self.snippets = snippets,
            BackendEvent::Inbox { session_id, items } => {
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.inbox = items;
                }
            }
            BackendEvent::Toast { kind, message } => self.toast(kind, message),
            BackendEvent::Connections {
                connections,
                active,
            } => {
                self.connections.replace_entries(connections, active);
            }
            BackendEvent::ScheduledTasks {
                tasks,
                runs,
                loops,
                leader,
            } => {
                self.scheduled.tasks = tasks;
                self.scheduled.runs = runs;
                self.scheduled.loops = loops;
                self.scheduled.leader = leader;
                self.scheduled.loaded = true;
            }
            BackendEvent::Goals(goals) => {
                self.goals = goals;
            }
            BackendEvent::ProjectTrust { active, entries } => {
                self.project_trust.active = active;
                self.project_trust.entries = entries;
                self.project_trust.loaded = true;
            }
            BackendEvent::McpConfigResult {
                request_id,
                operation,
                entry_id,
                label,
                scope,
                result,
            } => {
                self.mcp_result_seq += 1;
                self.mcp_result = Some(McpConfigResultView {
                    seq: self.mcp_result_seq,
                    request_id,
                    operation,
                    entry_id,
                    label,
                    scope,
                    result,
                });
            }
            BackendEvent::WorkspaceChanged(directory) => {
                self.save_draft();
                self.workspace = Some(directory.clone());
                self.workspace_store.active_project_id = self
                    .workspace_store
                    .project_for_directory(&directory)
                    .map(|project| project.id.clone());
                self.workspace_store.save();
                self.files = FilesState::default();
                self.git = GitView::default();
                self.walkthrough = WalkthroughState::default();
                self.clear_pending_permissions();
            }
            BackendEvent::PromptQueued { session_id } => {
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.busy = true;
                    if chat.turn_started.is_none() {
                        chat.turn_started = Some(now_ms());
                    }
                }
            }
            BackendEvent::Extensions(extensions) => {
                self.extensions.installed = extensions;
                let active: HashSet<String> = self
                    .extensions
                    .installed
                    .iter()
                    .filter(|extension| extension.is_active())
                    .map(|extension| extension.manifest.id.clone())
                    .collect();
                self.extensions.status.retain(|id, _| active.contains(id));
                self.extensions.panels.retain(|id, _| active.contains(id));
                self.extensions
                    .panel_revisions
                    .retain(|id, _| active.contains(id));
                self.extensions.badges.retain(|id, _| active.contains(id));
                self.extensions.errors.retain(|id, _| active.contains(id));
                let installed: HashSet<String> = self
                    .extensions
                    .installed
                    .iter()
                    .map(|extension| extension.manifest.id.clone())
                    .collect();
                self.extensions
                    .failures
                    .retain(|id, _| installed.contains(id));
                self.extensions.logs.retain(|id, _| installed.contains(id));
                self.extensions
                    .mentions
                    .retain(|row| active.contains(&row.extension_id));
            }
            BackendEvent::ExtensionInstalled { extension_id } => {
                let has_panel = self.extensions.installed.iter().any(|extension| {
                    extension.manifest.id == extension_id
                        && extension.manifest.contributes.panel.is_some()
                });
                if has_panel {
                    self.pending_extension_approval = Some(extension_id);
                }
            }
            BackendEvent::ExtensionResult {
                call_id,
                extension_id,
                method,
                value,
            } => {
                let widgets = rchamber_ext::manifest::root_widget(&value);
                if method == "status" || call_id == "status" {
                    if let Some(widgets) = widgets {
                        self.extensions.status.insert(extension_id.clone(), widgets);
                        clear_failure(&mut self.extensions.errors, &extension_id, "status");
                    } else {
                        self.extensions.errors.insert(
                            extension_id,
                            ExtensionFailure {
                                method: "status".into(),
                                message: "The extension did not return a valid status tree.".into(),
                            },
                        );
                    }
                } else if method == "panel" || call_id == "panel" {
                    if let Some(widgets) = widgets {
                        self.extensions.set_panel(extension_id.clone(), widgets);
                        clear_failure(&mut self.extensions.errors, &extension_id, "panel");
                    } else {
                        self.extensions.errors.insert(
                            extension_id,
                            ExtensionFailure {
                                method: "panel".into(),
                                message: "The extension did not return a valid panel tree.".into(),
                            },
                        );
                    }
                } else if call_id == "panel-action" {
                    if let Some(widgets) = widgets {
                        self.extensions.set_panel(extension_id.clone(), widgets);
                        clear_failure(&mut self.extensions.errors, &extension_id, "panel");
                    }
                } else if let Some(widgets) = widgets
                    && !widgets.is_empty()
                {
                    self.extensions.set_panel(extension_id.clone(), widgets);
                    self.pending_extension_panel = Some(extension_id);
                }
            }
            BackendEvent::ExtensionBlock { key, widgets } => {
                self.extensions.blocks.insert(key, widgets);
            }
            BackendEvent::ExtensionMentions { extension_id, rows } => {
                self.extensions
                    .mentions
                    .retain(|row| row.extension_id != extension_id);
                self.extensions.mentions.extend(rows);
            }
            BackendEvent::ExtensionError {
                extension_id,
                method,
                message,
                ..
            } => {
                self.extensions.errors.insert(
                    extension_id.clone(),
                    ExtensionFailure {
                        method: method.clone(),
                        message: message.clone(),
                    },
                );
                let count = self
                    .extensions
                    .failures
                    .entry(extension_id.clone())
                    .or_default();
                *count = count.saturating_add(1);
                self.extensions
                    .log(&extension_id, "error", format!("{method}: {message}"));
                self.toast(
                    ToastKind::Error,
                    format!("Extension {extension_id} failed in {method}: {message}"),
                );
            }
            BackendEvent::ExtensionLog {
                extension_id,
                level,
                message,
            } => {
                self.extensions.log(&extension_id, level, message);
            }
            BackendEvent::ExtensionCompose { text, .. } => {
                self.pending_compose = Some(text);
            }
            BackendEvent::ExtensionAttach { title, url, .. } => {
                self.pending_compose = Some(match url {
                    Some(url) => format!("[{title}]({url})"),
                    None => title,
                });
            }
            BackendEvent::ExtensionBadge { id, count } => match count {
                Some(count) => {
                    self.extensions.badges.insert(id, count);
                }
                None => {
                    self.extensions.badges.remove(&id);
                }
            },
            BackendEvent::ExtensionOpenSession(id) => {
                self.pending_open_session = Some(id);
            }
            BackendEvent::ExtensionClipboard(text) => {
                self.pending_clipboard = Some(text);
            }
            BackendEvent::ExtensionContextAttachment {
                text,
                name,
                description,
            } => {
                self.attach_extension_context(&text, name.as_deref(), description.as_deref());
            }
            BackendEvent::ExtensionOpenUrl(url) => {
                self.pending_open_url = Some(url);
            }
            BackendEvent::ExtensionStoreLoading => {
                self.extensions.store.loading = true;
                self.extensions.store.requested = true;
                self.extensions.store.error = None;
            }
            BackendEvent::ExtensionStore { entries, index_url } => {
                self.extensions.store.loading = false;
                self.extensions.store.requested = true;
                self.extensions.store.loaded = true;
                self.extensions.store.error = None;
                self.extensions.store.index_url = Some(index_url);
                self.extensions.store.entries = entries;
                let installed: HashSet<String> = self
                    .extensions
                    .installed
                    .iter()
                    .map(|extension| extension.manifest.id.clone())
                    .collect();
                self.extensions
                    .store
                    .busy
                    .retain(|id| installed.contains(id));
            }
            BackendEvent::ExtensionStoreError { message } => {
                self.extensions.store.loading = false;
                self.extensions.store.requested = true;
                self.extensions.store.error = Some(message);
            }
            BackendEvent::ExtensionStoreBusy { id, busy } => {
                if busy {
                    self.extensions.store.busy.insert(id);
                } else {
                    self.extensions.store.busy.remove(&id);
                }
            }
            BackendEvent::CapabilityRequest {
                extension_id,
                capability,
                project,
                project_id,
                request_id,
            } => {
                let duplicate = self.capability_prompts.iter().any(|prompt| {
                    prompt.extension_id == extension_id
                        && prompt.capability == capability
                        && prompt.project_id == project_id
                });
                if !duplicate {
                    self.capability_prompts.push(CapabilityPrompt {
                        extension_id,
                        capability,
                        project,
                        project_id,
                        request_id,
                    });
                }
            }
            BackendEvent::GitLoaded {
                workspace,
                request_id,
                root,
                snapshot,
            } => self.apply_git_loaded(workspace, request_id, root, snapshot),
            BackendEvent::GitApplied {
                workspace,
                request_id,
                file,
                operation,
                error,
                snapshot,
            } => self.apply_git_applied(workspace, request_id, file, operation, error, snapshot),
            BackendEvent::GitBlobLoaded {
                workspace,
                request_id,
                spec,
                result,
            } => self.apply_git_blob(workspace, request_id, spec, result),
            BackendEvent::SearchResults {
                request_id,
                query,
                scope,
                hits,
            } => {
                if request_id >= self.message_search.request_id {
                    self.message_search = MessageSearchState {
                        query,
                        scope,
                        request_id,
                        hits,
                        loaded: true,
                        error: None,
                    };
                }
            }
            BackendEvent::SearchStatus(status) => {
                self.search_status = status;
            }
            BackendEvent::FileContentSearch {
                request_id,
                query,
                hits,
                done,
                truncated,
                error,
            } => {
                if request_id >= self.files.content_search.request_id {
                    self.files.content_search = ContentSearchState {
                        request_id,
                        query,
                        hits: if error.is_some() { Vec::new() } else { hits },
                        done,
                        truncated,
                        error,
                    };
                }
            }
            BackendEvent::FileTreeApplied {
                workspace,
                request_id: _,
                message,
                path,
                removed_prefix,
                renamed_from,
                refresh,
                error,
            } => self.apply_file_tree_applied(
                &workspace,
                message,
                path,
                removed_prefix,
                renamed_from,
                refresh,
                error,
            ),
            BackendEvent::GitBranchLoaded {
                workspace,
                request_id,
                upstream,
                merge_base,
                branches,
                base,
                label,
                files,
                truncated,
                error,
            } => self.apply_git_branch_loaded(
                workspace, request_id, upstream, merge_base, branches, base, label, files,
                truncated, error,
            ),
            BackendEvent::CommitMessageDrafted {
                workspace,
                request_id,
                result,
                model,
                truncated,
            } => {
                self.commit_draft = CommitDraftView {
                    workspace,
                    request_id,
                    pending: false,
                    model,
                    truncated,
                    result: Some(result),
                };
            }
            BackendEvent::GitHubConnectionTested { request_id, result } => {
                self.github.test_request_id = request_id;
                self.github.test_result = Some(result);
            }
            BackendEvent::GitHubPrLoaded {
                workspace,
                request_id,
                branch,
                result,
                checked_at_ms,
            } => {
                if request_id >= self.github.applied_request {
                    self.github.applied_request = request_id;
                    self.github.loading = false;
                    self.github.workspace = workspace;
                    self.github.branch = branch;
                    self.github.checked_at_ms = Some(checked_at_ms);
                    match result {
                        Ok(pull) => {
                            self.github.pull = pull;
                            self.github.error = None;
                            self.github.loaded = true;
                        }
                        Err(error) => {
                            // Keep the last-known pull request so the card can
                            // show "Unknown / last checked" while offline.
                            self.github.error = Some(error);
                            self.github.loaded = true;
                        }
                    }
                }
            }
            BackendEvent::GitHubPrCreated {
                workspace,
                request_id,
                branch,
                result,
            } => match result {
                Ok(pull) => {
                    self.github.workspace = workspace;
                    self.github.branch = branch;
                    self.github.pull = Some(pull.clone());
                    self.github.loaded = true;
                    self.github.loading = false;
                    self.github.error = None;
                    self.github.checked_at_ms = Some(now_ms() as i64);
                    self.github.applied_request = self.github.applied_request.max(request_id);
                    let number = pull.number;
                    self.github.create_result = Some((request_id, Ok(pull)));
                    self.toast(
                        ToastKind::Success,
                        format!("Created pull request #{number}"),
                    );
                }
                Err(error) => {
                    self.github.create_result = Some((request_id, Err(error)));
                }
            },
            BackendEvent::WorktreesLoaded { .. }
            | BackendEvent::WorktreeCreated { .. }
            | BackendEvent::WorktreeArchived { .. }
            | BackendEvent::WorktreeRestored { .. }
            | BackendEvent::WorktreeChecked { .. }
            | BackendEvent::MultiRunLaunchDone { .. }
            | BackendEvent::RunsFuseStarted { .. }
            | BackendEvent::RunsFused { .. }
            | BackendEvent::SessionAnswerLoaded { .. } => {}
            BackendEvent::WalkthroughLoaded {
                workspace,
                request_id,
                result,
            } => self.apply_walkthrough_loaded(workspace, request_id, result),
            BackendEvent::UsageLoaded {
                rows,
                projects,
                error,
            } => {
                self.usage.loaded = true;
                self.usage.rows = rows;
                self.usage.projects = projects;
                self.usage.error = error;
            }
            BackendEvent::QuotaLoaded { snapshots } => {
                self.quota.apply(snapshots);
            }
        }
    }

    fn apply_walkthrough_loaded(
        &mut self,
        workspace: String,
        request_id: u64,
        result: Result<
            crate::walkthrough::WalkthroughPayload,
            crate::walkthrough::WalkthroughError,
        >,
    ) {
        if workspace != self.walkthrough.workspace || request_id != self.walkthrough.pending_request
        {
            return;
        }
        self.walkthrough.phase = WalkthroughPhase::Idle;
        match result {
            Ok(payload) => {
                self.walkthrough.error = None;
                if let Some(entry) = payload.entry {
                    let same_identity = self.walkthrough.entry.as_ref().is_none_or(|existing| {
                        existing.target == entry.target
                            && existing.model == entry.model
                            && existing.language == entry.language
                    });
                    self.walkthrough.entry = Some(entry);
                    if payload.generated && same_identity {
                        self.toast(crate::action::ToastKind::Success, "Walkthrough ready");
                    }
                }
            }
            Err(crate::walkthrough::WalkthroughError::Cancelled) => {
                self.walkthrough.error = None;
            }
            Err(error) => {
                self.walkthrough.error = Some(error);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_file_tree_applied(
        &mut self,
        workspace: &str,
        message: String,
        path: Option<String>,
        removed_prefix: Option<String>,
        renamed_from: Option<String>,
        refresh: Vec<String>,
        error: Option<String>,
    ) {
        if let Some(error) = error {
            self.toast(ToastKind::Error, error);
            return;
        }
        if self
            .workspace
            .as_deref()
            .is_some_and(|open| !paths_match(open, workspace))
        {
            return;
        }
        if let Some(removed) = removed_prefix.as_deref() {
            let under = |value: &str| std::path::Path::new(value).starts_with(removed);
            match (renamed_from.as_deref(), path.as_deref()) {
                (Some(from), Some(to)) => {
                    for tab in &mut self.files.open_tabs {
                        if let Some(rewritten) = rewrite_under(tab, from, to) {
                            *tab = rewritten;
                        }
                    }
                    if let Some(active) = &mut self.files.active_tab
                        && let Some(rewritten) = rewrite_under(active, from, to)
                    {
                        *active = rewritten;
                    }
                    if let Some((preview_path, _)) = &mut self.files.preview
                        && let Some(rewritten) = rewrite_under(preview_path, from, to)
                    {
                        *preview_path = rewritten;
                    }
                    if let (Some(from), Some(to)) = (renamed_from.as_deref(), path.as_deref()) {
                        let rewritten: Vec<String> = self
                            .files
                            .expanded
                            .iter()
                            .map(|entry| {
                                rewrite_under(entry, from, to).unwrap_or_else(|| entry.clone())
                            })
                            .collect();
                        self.files.expanded = rewritten.into_iter().collect();
                    }
                    self.files.open_tabs.dedup();
                }
                _ => {
                    self.files.open_tabs.retain(|tab| !under(tab));
                    if self.files.active_tab.as_deref().is_some_and(under) {
                        self.files.active_tab = self.files.open_tabs.last().cloned();
                    }
                    if self
                        .files
                        .preview
                        .as_ref()
                        .is_some_and(|(preview, _)| under(preview))
                    {
                        self.files.preview = None;
                    }
                    self.files.expanded.retain(|entry| !under(entry));
                    self.files.tree.retain(|key, _| !under(key));
                }
            }
            self.files.tree.retain(|key, _| !under(key));
        }
        let _ = path;
        for dir in refresh {
            if !self.files.pending_refresh.contains(&dir) {
                self.files.pending_refresh.push(dir);
            }
        }
        self.toast(ToastKind::Success, message);
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_git_branch_loaded(
        &mut self,
        workspace: String,
        request_id: u64,
        upstream: Option<String>,
        merge_base: Option<String>,
        branches: Vec<String>,
        base: Option<String>,
        label: Option<String>,
        files: Vec<rchamber_git::NativeFileDiff>,
        truncated: bool,
        error: Option<String>,
    ) {
        if workspace != self.git.workspace || request_id != self.git.branch.request_id {
            return;
        }
        let previous_base = self.git.branch.base.clone();
        self.git.branch.applied_request = request_id;
        self.git.branch.upstream = upstream;
        self.git.branch.merge_base = merge_base;
        self.git.branch.branches = branches;
        self.git.branch.base = base;
        self.git.branch.label = label;
        self.git.branch.files = files;
        self.git.branch.truncated = truncated;
        self.git.branch.error = error;
        self.git.branch.loaded = true;
        self.git.branch.loading = false;
        if self.git.branch.base != previous_base {
            // A different base changes the meaning of cached blobs and line
            // selections for branch entries.
            self.git.blobs.clear();
            self.git.revision = self.git.revision.wrapping_add(1);
        }
    }

    /// Allocates the request stamp for a read-only branch comparison.
    pub fn git_request_branch(&mut self, workspace: &str, base: Option<&str>) -> u64 {
        self.git_sync_workspace(workspace);
        self.git.branch.request_id = self
            .git
            .branch
            .request_id
            .max(self.git.branch.applied_request)
            + 1;
        let request_id = self.git.branch.request_id;
        self.git.branch.loading = true;
        self.git.branch.loaded = false;
        // Remember which base is in flight so the UI can show it as selected.
        if let Some(base) = base {
            self.git.branch.label = Some(base.to_string());
        }
        request_id
    }

    fn apply_git_loaded(
        &mut self,
        workspace: String,
        request_id: u64,
        root: Option<String>,
        snapshot: Result<rchamber_git::GitSnapshot, String>,
    ) {
        if workspace != self.git.workspace || request_id != self.git.request_id {
            return;
        }
        self.git.applied_request = request_id;
        match snapshot {
            Ok(snapshot) => self.apply_git_snapshot(root, snapshot),
            Err(message) => {
                // Keep the last good snapshot; only surface the failure.
                self.git.loaded = true;
                self.git.error = Some(message);
                self.git.refreshed_at = now_ms();
            }
        }
        self.git.loading = false;
        self.git.applying = false;
        if self.git.error.is_some() {
            self.git.refreshed_at = now_ms();
        }
    }

    fn apply_git_applied(
        &mut self,
        workspace: String,
        request_id: u64,
        file: String,
        operation: crate::action::GitAppliedOp,
        error: Option<String>,
        snapshot: Option<rchamber_git::GitSnapshot>,
    ) {
        if workspace != self.git.workspace || request_id != self.git.request_id {
            return;
        }
        self.git.applied_request = request_id;
        if let Some(snapshot) = snapshot {
            let root = self.git.root.clone();
            self.apply_git_snapshot(root, snapshot);
        }
        self.git.applying = false;
        self.git.loading = false;
        self.git.refreshed_at = now_ms();
        match error {
            Some(message) => self.toast(
                ToastKind::Error,
                git_apply_failure(&operation, &file, &message),
            ),
            None => self.toast(ToastKind::Success, git_apply_success(&operation, &file)),
        }
    }

    fn apply_git_blob(
        &mut self,
        workspace: String,
        request_id: u64,
        spec: String,
        result: Result<Vec<u8>, String>,
    ) {
        if workspace != self.git.workspace {
            return;
        }
        // Only the newest request for this spec may fill the cache; an older
        // response arriving after a refresh must not overwrite newer bytes.
        if !matches!(
            self.git.blobs.get(&spec),
            Some(GitBlob::Loading { request_id: pending }) if *pending == request_id
        ) {
            return;
        }
        let state = match result {
            Ok(bytes) => GitBlob::Ready(bytes),
            Err(message) => GitBlob::Failed(message),
        };
        self.git.blobs.insert(spec, state);
    }

    fn apply_git_snapshot(&mut self, root: Option<String>, snapshot: rchamber_git::GitSnapshot) {
        let changed = self.git.root != root
            || self.git.status.as_ref() != Some(&snapshot.status)
            || self.git.unstaged != snapshot.unstaged.files
            || self.git.staged != snapshot.staged.files;
        self.git.root = root;
        self.git.truncated = snapshot.unstaged.truncated || snapshot.staged.truncated;
        self.git.status = Some(snapshot.status);
        self.git.unstaged = snapshot.unstaged.files;
        self.git.staged = snapshot.staged.files;
        if changed {
            // Blob specs address the index/worktree at a point in time. A changed
            // snapshot invalidates them so previews cannot show stale bytes, and
            // bumping the revision resets caches and line selections.
            self.git.blobs.clear();
            self.git.revision = self.git.revision.wrapping_add(1);
        }
        self.git.loaded = true;
        self.git.error = None;
        self.git.refreshed_at = now_ms();
    }

    /// Resets the native git view when the workspace changes.
    pub fn git_sync_workspace(&mut self, workspace: &str) {
        if self.git.workspace != workspace {
            // A fresh revision invalidates UI caches (textures, row layouts,
            // line selections) that were keyed by the previous workspace.
            self.git = GitView {
                workspace: workspace.to_string(),
                revision: self.git.revision.wrapping_add(1),
                ..GitView::default()
            };
        }
    }

    /// Allocates the request stamp for a refresh and marks it in flight. Refreshes
    /// are refused while an apply is in flight so the apply snapshot and toast
    /// cannot be discarded by a concurrent refresh.
    pub fn git_request_refresh(&mut self, workspace: &str) -> Option<u64> {
        self.git_sync_workspace(workspace);
        if self.git.applying {
            return None;
        }
        self.git.request_id = self.git.request_id.max(self.git.applied_request) + 1;
        let request_id = self.git.request_id;
        self.git.loading = true;
        self.git.refreshed_at = now_ms();
        Some(request_id)
    }

    /// Allocates the request stamp for an apply or whole-file operation.
    pub fn git_request_apply(&mut self, workspace: &str) -> u64 {
        self.git_sync_workspace(workspace);
        self.git.request_id = self.git.request_id.max(self.git.applied_request) + 1;
        let request_id = self.git.request_id;
        self.git.applying = true;
        request_id
    }

    /// Marks a blob as loading. Returns `None` when the spec is already cached
    /// or in flight.
    pub fn git_request_blob(&mut self, workspace: &str, spec: &str) -> Option<u64> {
        self.git_sync_workspace(workspace);
        if self.git.blobs.contains_key(spec) {
            return None;
        }
        self.git.blob_seq += 1;
        let request_id = self.git.blob_seq;
        self.git
            .blobs
            .insert(spec.to_string(), GitBlob::Loading { request_id });
        Some(request_id)
    }

    /// Appends text to the composer queue, preserving anything already queued.
    pub fn queue_compose(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        match &mut self.pending_compose {
            Some(existing) if !existing.is_empty() => {
                existing.push_str("\n\n");
                existing.push_str(text);
            }
            Some(existing) => *existing = text.to_string(),
            None => self.pending_compose = Some(text.to_string()),
        }
    }

    fn apply_live(&mut self, event: LiveEvent) {
        match event {
            LiveEvent::TransportConnected => {
                self.connection = Connection::Ready;
                self.startup = Startup::Ready;
            }
            LiveEvent::TransportDisconnected(reason) => {
                self.connection = Connection::Reconnecting(reason);
            }
            LiveEvent::SessionsDirty => {}
            LiveEvent::SessionDeleted { session_id } => {
                self.remove_session_local(&session_id);
            }
            LiveEvent::SessionRenamed { session_id, title } => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    session.title = Some(title.clone());
                }
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.session.title = Some(title);
                }
            }
            LiveEvent::SessionPermissions {
                session_id,
                permissions,
            } => {
                if let Some(session) = self
                    .sessions
                    .iter_mut()
                    .find(|session| session.id == session_id)
                {
                    session.permissions = if permissions.is_null() {
                        None
                    } else {
                        Some(permissions.clone())
                    };
                }
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.session.permissions = if permissions.is_null() {
                        None
                    } else {
                        Some(permissions)
                    };
                }
            }
            LiveEvent::SessionViewed { session_id, idle } => {
                self.mark_viewed_local(&session_id, idle);
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.session.time.viewed = Some(
                        chat.session
                            .time
                            .viewed
                            .map_or(idle, |viewed| viewed.max(idle)),
                    );
                }
            }
            LiveEvent::SessionModel { session_id, model } => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    session.model = Some(model.clone());
                }
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.model = Some(model.clone());
                    chat.session.model = Some(model);
                }
            }
            LiveEvent::SessionAgent { session_id, agent } => {
                if let Some(chat) = &mut self.active
                    && chat.session.id == session_id
                {
                    chat.agent = Some(agent.clone());
                    chat.session.agent = Some(agent);
                }
            }
            LiveEvent::Execution {
                session_id,
                state,
                error,
            } => {
                let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) else {
                    return;
                };
                match state {
                    ExecutionState::Started => {
                        chat.busy = true;
                        chat.turn_started = Some(now_ms());
                        chat.error = None;
                    }
                    ExecutionState::Succeeded => {
                        chat.busy = false;
                        chat.turn_started = None;
                        chat.session.outcome = Some(rchamber_api::models::Outcome::Succeeded);
                        chat.session.time.idle = Some(now_ms());
                        chat.scroll_to_bottom = true;
                    }
                    ExecutionState::Failed => {
                        chat.busy = false;
                        chat.turn_started = None;
                        chat.session.outcome = Some(rchamber_api::models::Outcome::Failed);
                        chat.session.time.idle = Some(now_ms());
                        if let Some(error) = error {
                            chat.error = Some(error.message.clone());
                            self.toast(ToastKind::Error, error.message);
                        }
                    }
                    ExecutionState::Interrupted => {
                        chat.busy = false;
                        chat.turn_started = None;
                        chat.session.outcome = Some(rchamber_api::models::Outcome::Interrupted);
                        chat.session.time.idle = Some(now_ms());
                    }
                }
            }
            LiveEvent::StepStarted {
                session_id,
                message_id,
                agent,
                model,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    chat.busy = true;
                    let assistant = chat.assistant_mut(&message_id);
                    if assistant.agent.is_none() {
                        assistant.agent = agent;
                    }
                    if assistant.model.is_none() {
                        assistant.model = model;
                    }
                }
            }
            LiveEvent::StepEnded {
                session_id,
                message_id,
                cost,
                tokens,
                finish,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let assistant = chat.assistant_mut(&message_id);
                    assistant.cost = cost;
                    if tokens.is_some() {
                        assistant.tokens = tokens;
                    }
                    assistant.finish = finish;
                    if assistant.time.completed.is_none() {
                        assistant.time.completed = Some(now_ms());
                    }
                    let live_cost: f64 = chat
                        .messages
                        .iter()
                        .map(|message| match message {
                            Message::Assistant(assistant) => assistant.cost,
                            _ => 0.0,
                        })
                        .sum();
                    chat.session.cost = chat.session.cost.max(live_cost);
                    chat.scroll_to_bottom = true;
                }
            }
            LiveEvent::StepFailed {
                session_id,
                message_id,
                error,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let assistant = chat.assistant_mut(&message_id);
                    assistant.error = error.clone();
                    assistant.time.completed = Some(now_ms());
                    if let Some(error) = error {
                        chat.error = Some(error.message);
                    }
                }
            }
            LiveEvent::TextDelta {
                session_id,
                message_id,
                ordinal,
                delta,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    chat.busy = true;
                    chat.set_text(&message_id, ordinal, None, Some(&delta));
                    chat.scroll_to_bottom = true;
                }
            }
            LiveEvent::TextEnded {
                session_id,
                message_id,
                ordinal,
                text,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    chat.set_text(&message_id, ordinal, Some(&text), None);
                }
            }
            LiveEvent::ReasoningDelta {
                session_id,
                message_id,
                ordinal,
                delta,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    chat.set_reasoning(&message_id, ordinal, None, Some(&delta));
                }
            }
            LiveEvent::ReasoningEnded {
                session_id,
                message_id,
                ordinal,
                text,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    chat.set_reasoning(&message_id, ordinal, Some(&text), None);
                }
            }
            LiveEvent::ToolInputStarted {
                session_id,
                message_id,
                tool_id,
                name,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let tool = chat.tool_mut(&message_id, &tool_id);
                    if !name.is_empty() {
                        tool.name = name;
                    }
                    tool.state = ToolState::Streaming(Default::default());
                }
            }
            LiveEvent::ToolInputDelta {
                session_id,
                message_id,
                tool_id,
                delta,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let tool = chat.tool_mut(&message_id, &tool_id);
                    if let ToolState::Streaming(state) = &mut tool.state {
                        state.input.push_str(&delta);
                    }
                }
            }
            LiveEvent::ToolInputEnded {
                session_id,
                message_id,
                tool_id,
                text,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let tool = chat.tool_mut(&message_id, &tool_id);
                    tool.state =
                        ToolState::Streaming(rchamber_api::models::StreamingTool { input: text });
                }
            }
            LiveEvent::ToolCalled {
                session_id,
                message_id,
                tool_id,
                name,
                input,
                executed,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let tool = chat.tool_mut(&message_id, &tool_id);
                    tool.name = name;
                    tool.executed = executed;
                    tool.state = ToolState::Running(rchamber_api::models::RunningTool {
                        input,
                        metadata: None,
                    });
                    tool.time.ran = Some(now_ms());
                    chat.scroll_to_bottom = true;
                }
            }
            LiveEvent::ToolProgress {
                session_id,
                message_id,
                tool_id,
                metadata,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let tool = chat.tool_mut(&message_id, &tool_id);
                    if let ToolState::Running(running) = &mut tool.state {
                        running.metadata = Some(metadata);
                    }
                }
            }
            LiveEvent::ToolSuccess {
                session_id,
                message_id,
                tool_id,
                content,
                executed,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let tool = chat.tool_mut(&message_id, &tool_id);
                    let input = tool
                        .state
                        .input()
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    let metadata = match &tool.state {
                        ToolState::Running(r) => r.metadata.clone(),
                        _ => None,
                    };
                    tool.executed = executed;
                    tool.state = ToolState::Completed(rchamber_api::models::CompletedTool {
                        input,
                        content,
                        metadata,
                    });
                    tool.time.completed = Some(now_ms());
                }
            }
            LiveEvent::ToolFailed {
                session_id,
                message_id,
                tool_id,
                error,
                content,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    let tool = chat.tool_mut(&message_id, &tool_id);
                    let input = tool
                        .state
                        .input()
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    tool.state = ToolState::Error(rchamber_api::models::ErrorTool {
                        input,
                        error,
                        content,
                        metadata: None,
                    });
                    tool.time.completed = Some(now_ms());
                }
            }
            LiveEvent::PermissionAsked(request) => {
                let active_session = self
                    .active
                    .as_ref()
                    .is_some_and(|chat| chat.session.id == request.session_id);
                self.upsert_pending_permission(request);
                if active_session {
                    self.toast(ToastKind::Warning, "Permission requested");
                }
            }
            LiveEvent::PermissionReplied {
                session_id,
                request_id,
            } => {
                self.remove_pending_permission(&session_id, &request_id);
            }
            LiveEvent::FormAsked(request) => {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|chat| chat.session.id == request.session_id)
                {
                    if let Some(chat) = &mut self.active
                        && !chat.forms.iter().any(|f| f.id == request.id)
                    {
                        chat.forms.push(request);
                    }
                    self.toast(ToastKind::Warning, "The model asked a question");
                }
            }
            LiveEvent::FormReplied {
                session_id,
                form_id,
            } => {
                if let Some(chat) = self.active.as_mut().filter(|c| c.session.id == session_id) {
                    chat.forms.retain(|f| f.id != form_id);
                }
            }
            LiveEvent::MessagesDirty { session_id } => {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|c| c.session.id == session_id)
                    && let Some(chat) = &mut self.active
                {
                    chat.loading = chat.messages.is_empty();
                }
            }
            LiveEvent::InboxDelivered { session_id } => {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|c| c.session.id == session_id)
                    && let Some(chat) = &mut self.active
                {
                    chat.busy = true;
                }
            }
            LiveEvent::Unknown => {}
        }
    }

    pub fn toast(&mut self, kind: ToastKind, message: impl Into<String>) {
        self.toast_seq += 1;
        self.toasts.push(Toast {
            id: self.toast_seq,
            kind,
            message: message.into(),
            created: now_ms(),
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn expire_toasts(&mut self) {
        if self.toasts_paused {
            return;
        }
        let now = now_ms();
        self.toasts
            .retain(|toast| now - toast.created < TOAST_LIFETIME_MS + TOAST_EXIT_MS);
    }

    pub fn tick(&mut self) {
        self.expire_toasts();
    }

    pub fn sorted_sessions(&self) -> Vec<&Session> {
        let needle = self.search.trim().to_lowercase();
        let needle = if needle.is_empty() {
            None
        } else {
            Some(needle)
        };
        let mut sessions: Vec<&Session> = self
            .sessions
            .iter()
            .filter(|session| match &needle {
                None => true,
                Some(needle) => {
                    session.title().to_lowercase().contains(needle)
                        || session.id.to_lowercase().contains(needle)
                        || session
                            .directory()
                            .map(|directory| directory.to_lowercase().contains(needle))
                            .unwrap_or(false)
                }
            })
            .collect();
        sort_sessions_by_recency(&mut sessions);
        sessions
    }

    pub fn archived_sessions(&self) -> Vec<&Session> {
        self.sessions
            .iter()
            .filter(|session| session.time.archived.is_some())
            .collect()
    }

    pub fn sessions_for_project(&self, project: &ProjectEntry) -> Vec<&Session> {
        let worktrees = self.workspace_store.worktrees_for_project(&project.id);
        self.sessions
            .iter()
            .filter(|session| {
                session.project_id == project.id
                    || session.directory().is_some_and(|directory| {
                        paths_match(directory, &project.canonical)
                            || worktrees
                                .iter()
                                .any(|worktree| paths_match(directory, &worktree.path))
                    })
            })
            .collect()
    }

    pub fn request_session_preview(&mut self, id: &str) -> bool {
        !self.session_previews.contains_key(id) && self.preview_pending.insert(id.to_string())
    }

    pub fn is_unread(&self, session: &Session) -> bool {
        if self.active_id() == Some(session.id.as_str())
            || session.parent_id.is_some()
            || session.time.archived.is_some()
        {
            return false;
        }
        if self.workspace_store.is_marked_unread(&session.id) {
            return true;
        }
        match session.time.idle {
            Some(idle) => session.time.viewed.is_none_or(|viewed| viewed < idle),
            None => false,
        }
    }

    /// Marks a session unread or read locally and persists the workspace.
    pub fn set_session_unread_local(&mut self, id: &str, unread: bool) {
        if unread {
            self.workspace_store.mark_unread(id);
        } else {
            self.workspace_store.mark_read(id);
        }
        self.workspace_store.save();
    }

    /// Clears every explicit unread flag and persists the workspace.
    pub fn mark_all_read_local(&mut self) {
        self.workspace_store.mark_all_read();
        self.workspace_store.save();
    }

    pub fn is_pinned(&self, session: &Session) -> bool {
        metadata_flag(session, "pinned")
    }

    pub fn is_work(&self, session: &Session) -> bool {
        metadata_flag(session, "work")
    }

    pub fn set_pinned_local(&mut self, id: &str, pinned: bool) {
        self.update_session_local(id, |session| set_metadata_flag(session, "pinned", pinned));
    }

    pub fn set_work_local(&mut self, id: &str, work: bool) {
        self.update_session_local(id, |session| set_metadata_flag(session, "work", work));
    }

    pub fn mark_viewed_local(&mut self, id: &str, idle: f64) {
        self.update_session_local(id, |session| {
            session.time.viewed = Some(session.time.viewed.map_or(idle, |viewed| viewed.max(idle)));
        });
        if self.workspace_store.mark_read(id) {
            self.workspace_store.save();
        }
    }

    // ----- Pinned lists ------------------------------------------------------

    pub fn create_pinned_list(&mut self, name: &str) -> String {
        let id = self.workspace_store.create_pinned_list(name);
        self.workspace_store.save();
        id
    }

    pub fn create_pinned_list_with_session(&mut self, name: &str, session_id: &str) -> String {
        let id = self
            .workspace_store
            .create_pinned_list_with_session(name, session_id);
        self.workspace_store.save();
        id
    }

    pub fn rename_pinned_list(&mut self, id: &str, name: &str) {
        if self.workspace_store.rename_pinned_list(id, name) {
            self.workspace_store.save();
        }
    }

    pub fn remove_pinned_list(&mut self, id: &str) {
        if self.workspace_store.remove_pinned_list(id) {
            self.workspace_store.save();
        }
    }

    pub fn move_pinned_list(&mut self, id: &str, delta: i32) {
        if self.workspace_store.move_pinned_list(id, delta) {
            self.workspace_store.save();
        }
    }

    pub fn pin_session_to_list(&mut self, list_id: &str, session_id: &str) {
        if self
            .workspace_store
            .pin_session_to_list(list_id, session_id)
        {
            self.workspace_store.save();
        }
    }

    pub fn unpin_session_from_list(&mut self, list_id: &str, session_id: &str) {
        if self
            .workspace_store
            .unpin_session_from_list(list_id, session_id)
        {
            self.workspace_store.save();
        }
    }

    pub fn is_session_in_list(&self, list_id: &str, session_id: &str) -> bool {
        self.workspace_store.is_session_in_list(list_id, session_id)
    }

    pub fn tracked_projects(&self) -> Vec<TrackedProject> {
        let mut projects: Vec<TrackedProject> = self
            .workspace_store
            .projects
            .iter()
            .filter(|project| !project.hidden)
            .map(|project| TrackedProject {
                directory: project.canonical.clone(),
                since: project.added_at - 1_000.0,
            })
            .collect();
        if let Some(chats) = WorkspaceStore::chats_directory()
            && !projects
                .iter()
                .any(|project| paths_match(&project.directory, &chats.to_string_lossy()))
        {
            projects.push(TrackedProject {
                directory: chats.to_string_lossy().to_string(),
                since: 0.0,
            });
        }
        projects
    }

    pub fn workspace_projects(&self) -> Vec<&ProjectEntry> {
        self.workspace_store.ordered_projects()
    }

    /// Stable key for the server the window is currently connected to.
    pub fn active_server_key(&self) -> String {
        crate::connections::server_key(self.connections.active_id())
    }

    pub fn projects_for_connection(&self, key: &str) -> &[Project] {
        self.projects_by_connection
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Human name for a saved server, or `None` for the local server.
    pub fn connection_label(&self, key: &str) -> Option<String> {
        if key == crate::connections::LOCAL_SERVER_KEY {
            return None;
        }
        self.connections
            .connections()
            .iter()
            .find(|connection| connection.id == key)
            .map(|connection| connection.display_name())
    }

    /// Server label for a project, shown as a badge in project lists. Falls
    /// back to the remote listings for entries saved before projects tracked
    /// their server.
    pub fn project_server(&self, project: &ProjectEntry) -> Option<String> {
        if let Some(key) = project.server.as_deref() {
            return self.connection_label(key);
        }
        if std::path::Path::new(&project.canonical).is_dir() {
            return None;
        }
        let mut matches = self.connections.connections().iter().filter(|connection| {
            connection.kind == ConnectionKind::Ssh
                && self
                    .projects_for_connection(&connection.id)
                    .iter()
                    .any(|remote| paths_match(&remote.canonical, &project.canonical))
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first.display_name())
    }

    pub fn project_by_id(&self, id: &str) -> Option<&ProjectEntry> {
        self.workspace_store
            .projects
            .iter()
            .find(|project| project.id == id)
    }

    pub fn project_for_session(&self, session: &Session) -> Option<&ProjectEntry> {
        self.workspace_store.project_for_session(session)
    }

    pub fn add_project(&mut self, directory: &str, name: Option<&str>) -> String {
        let id = self.workspace_store.add_local_project(directory, name);
        self.workspace_store.save();
        id
    }

    pub fn add_remote_project(
        &mut self,
        directory: &str,
        name: Option<&str>,
        server: &str,
    ) -> String {
        let id = self
            .workspace_store
            .add_remote_project(directory, name, server);
        self.workspace_store.save();
        id
    }

    pub fn remove_project(&mut self, id: &str) {
        self.workspace_store.remove_project(id);
        self.workspace_store.save();
    }

    pub fn create_folder(&mut self, project_id: &str, name: &str) -> String {
        let id = self.workspace_store.create_folder(project_id, name);
        self.workspace_store.save();
        id
    }

    pub fn rename_folder(&mut self, id: &str, name: &str) {
        self.workspace_store.rename_folder(id, name);
        self.workspace_store.save();
    }

    pub fn delete_folder(&mut self, id: &str) {
        self.workspace_store.delete_folder(id);
        self.workspace_store.save();
    }

    pub fn set_folder_collapsed(&mut self, id: &str, collapsed: bool) {
        self.workspace_store.set_folder_collapsed(id, collapsed);
        self.workspace_store.save();
    }

    pub fn assign_session_to_folder(&mut self, folder_id: &str, session_id: &str) {
        self.workspace_store.assign_session(folder_id, session_id);
        self.workspace_store.save();
    }

    pub fn unassign_session_from_folder(&mut self, session_id: &str) {
        self.workspace_store.unassign_session(session_id);
        self.workspace_store.save();
    }

    pub fn forget_sessions_from_folders(&mut self, ids: &[String]) {
        for id in ids {
            self.workspace_store.unassign_session(id);
        }
        self.workspace_store.save();
    }

    pub fn rename_project(&mut self, id: &str, name: &str) {
        if let Some(project) = self
            .workspace_store
            .projects
            .iter_mut()
            .find(|project| project.id == id)
        {
            project.name_override = Some(name.to_string());
            self.workspace_store.save();
        }
    }

    fn remove_session_local(&mut self, id: &str) {
        self.sessions.retain(|session| session.id != id);
        self.session_previews.remove(id);
        self.preview_pending.remove(id);
        if self
            .active
            .as_ref()
            .is_some_and(|chat| chat.session.id == id)
        {
            self.active = None;
        }
        self.pending_permissions
            .retain(|_, permission| permission.session_id != id);
        self.sync_active_permissions();
        let touched_unread = self.workspace_store.mark_read(id);
        let in_folder = self.workspace_store.folder_for_session(id).is_some();
        if in_folder {
            self.workspace_store.unassign_session(id);
        }
        self.workspace_store.forget_pinned_session(id);
        if touched_unread || in_folder {
            self.workspace_store.save();
        }
    }

    fn update_session_local(&mut self, id: &str, mut update: impl FnMut(&mut Session)) {
        if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
            update(session);
        }
        if let Some(chat) = self.active.as_mut().filter(|chat| chat.session.id == id) {
            update(&mut chat.session);
        }
    }

    pub fn model_for(&self, reference: &ModelRef) -> Option<&Model> {
        self.models
            .iter()
            .find(|model| model.id == reference.id && model.provider_id == reference.provider_id)
    }

    pub fn enabled_models(&self) -> Vec<&Model> {
        self.models.iter().filter(|m| m.enabled).collect()
    }

    pub fn default_model(&self) -> Option<ModelRef> {
        let model = self
            .enabled_models()
            .into_iter()
            .find(|m| m.id == "deepseek-v4.1-flash" && m.provider_id == "opencode-go")
            .or_else(|| self.enabled_models().into_iter().next())?;
        Some(ModelRef {
            id: model.id.clone(),
            provider_id: model.provider_id.clone(),
            variant: model.variants.last().map(|v| v.id.clone()),
        })
    }

    pub fn current_model(&self) -> Option<&Model> {
        let reference = self.active.as_ref().and_then(|chat| chat.model.as_ref())?;
        self.model_for(reference)
    }

    pub fn primary_agents(&self) -> Vec<&Agent> {
        self.agents
            .iter()
            .filter(|agent| !agent.hidden && (agent.mode == "primary" || agent.mode == "all"))
            .collect()
    }

    pub fn active_id(&self) -> Option<&str> {
        self.active.as_ref().map(|chat| chat.session.id.as_str())
    }

    /// Title for a session, preferring the loaded active chat and falling
    /// back to the session list.
    pub fn session_title(&self, session_id: &str) -> Option<&str> {
        if let Some(chat) = self
            .active
            .as_ref()
            .filter(|chat| chat.session.id == session_id)
        {
            return Some(chat.title());
        }
        self.sessions
            .iter()
            .find(|session| session.id == session_id)
            .map(|session| session.title())
    }

    pub fn pending_permission(&self, request_id: &str) -> Option<&PendingPermission> {
        self.pending_permissions.get(request_id)
    }

    /// Pending asks across every session in a stable order (oldest first, then
    /// request id) so the dock's `{i} of {n}` counter does not jump around.
    pub fn pending_asks(&self) -> Vec<&PendingPermission> {
        let mut asks: Vec<&PendingPermission> = self.pending_permissions.values().collect();
        asks.sort_by(|a, b| {
            a.asked_at
                .partial_cmp(&b.asked_at)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.request_id.cmp(&b.request_id))
        });
        asks
    }

    fn upsert_pending_permission(&mut self, request: PermissionRequest) {
        let asked_at = self
            .pending_permissions
            .get(&request.id)
            .map(|permission| permission.asked_at)
            .unwrap_or_else(now_ms);
        self.pending_permissions.insert(
            request.id.clone(),
            PendingPermission::from_request(request, asked_at),
        );
        self.sync_active_permissions();
    }

    fn replace_session_permissions(&mut self, session_id: &str, requests: Vec<PermissionRequest>) {
        self.pending_permissions
            .retain(|_, permission| permission.session_id != session_id);
        let now = now_ms();
        for mut request in requests {
            request.session_id = session_id.to_string();
            let asked_at = self
                .pending_permissions
                .get(&request.id)
                .map(|permission| permission.asked_at)
                .unwrap_or(now);
            self.pending_permissions.insert(
                request.id.clone(),
                PendingPermission::from_request(request, asked_at),
            );
        }
        self.sync_active_permissions();
    }

    fn remove_pending_permission(&mut self, session_id: &str, request_id: &str) -> bool {
        let matches = self
            .pending_permissions
            .get(request_id)
            .is_some_and(|permission| session_id.is_empty() || permission.session_id == session_id);
        if !matches {
            return false;
        }
        self.pending_permissions.remove(request_id);
        self.sync_active_permissions();
        true
    }

    fn clear_pending_permissions(&mut self) {
        self.pending_permissions.clear();
        self.sync_active_permissions();
    }

    /// Derive the active chat's permission fields from the model-wide map so
    /// the existing permission cards and status labels stay in sync without
    /// keeping a second copy of the data.
    fn sync_active_permissions(&mut self) {
        let Some(chat) = self.active.as_mut() else {
            return;
        };
        let session_id = chat.session.id.clone();
        let pending: Vec<PermissionRequest> = self
            .pending_permissions
            .values()
            .filter(|permission| permission.session_id == session_id)
            .map(|permission| permission.request().clone())
            .collect();
        chat.awaiting_permission = !pending.is_empty();
        chat.pending = pending;
    }

    pub fn has_connection(&self) -> bool {
        matches!(
            self.connection,
            Connection::Ready | Connection::Connecting | Connection::Reconnecting(_)
        )
    }

    pub fn attachments_for(&self, key: &str) -> Vec<rchamber_api::PromptFile> {
        self.attachments
            .get(key)
            .map(|items| items.iter().map(|item| item.file.clone()).collect())
            .unwrap_or_default()
    }

    pub fn attachment_items_for(&self, key: &str) -> &[AttachmentItem] {
        self.attachments
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn has_attachments(&self, key: &str) -> bool {
        self.attachments
            .get(key)
            .is_some_and(|items| !items.is_empty())
    }

    pub fn add_attachment(&mut self, key: &str, item: AttachmentItem) {
        self.attachments
            .entry(key.to_string())
            .or_default()
            .push(item);
    }

    pub fn restore_attachments(&mut self, key: &str, items: Vec<AttachmentItem>) {
        self.attachments
            .entry(key.to_string())
            .or_default()
            .extend(items);
    }

    pub fn remove_attachment(&mut self, key: &str, index: usize) {
        let Some(items) = self.attachments.get_mut(key) else {
            return;
        };
        if index >= items.len() {
            return;
        }
        let source = items[index].source_document_id.clone();
        if let Some(source) = source {
            items.retain(|item| item.source_document_id.as_deref() != Some(source.as_str()));
        } else {
            items.remove(index);
        }
    }

    pub fn clear_attachments(&mut self, key: &str) {
        self.attachments.remove(key);
    }

    /// Attaches extension-provided context text to the composer of the active
    /// session, or to the home composer when no session is open. The text goes
    /// through the same 48 KiB / provenance rules as viewer selections and is
    /// never sent automatically.
    pub fn attach_extension_context(
        &mut self,
        text: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) {
        let name = name
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("context-selection.txt");
        let description = description
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("Context attachment from an extension");
        match crate::attachments::context_attachment(text, name, description) {
            Ok(item) => {
                let key = self.active_id().unwrap_or("home").to_string();
                let label = item.file.name.clone().unwrap_or_else(|| name.to_string());
                self.add_attachment(&key, item);
                self.toast(
                    ToastKind::Info,
                    format!("Attached {label} to chat context."),
                );
            }
            Err(error) => {
                let message = error.trim_end_matches('.').to_string();
                self.toast(
                    ToastKind::Error,
                    format!("Could not attach extension context: {message}."),
                );
            }
        }
    }

    /// Attaches bounded context text (Git conflicts, failed checks, review
    /// comments) to the active session composer, or the home composer when no
    /// session is open. Uses the same 48 KiB / provenance rules as viewer
    /// selections and never sends the message automatically.
    pub fn attach_context(&mut self, text: &str, name: &str, description: &str) -> bool {
        match crate::attachments::context_attachment(text, name, description) {
            Ok(item) => {
                let key = self.active_id().unwrap_or("home").to_string();
                let label = item.file.name.clone().unwrap_or_else(|| name.to_string());
                self.add_attachment(&key, item);
                self.toast(
                    ToastKind::Info,
                    format!("Attached {label} to chat context."),
                );
                true
            }
            Err(error) => {
                let message = error.trim_end_matches('.').to_string();
                self.toast(
                    ToastKind::Error,
                    format!("Could not attach context: {message}."),
                );
                false
            }
        }
    }

    pub fn save_draft(&mut self) {
        if let Some(chat) = &self.active {
            let current = self
                .drafts
                .get(&chat.session.id)
                .cloned()
                .unwrap_or_default();
            if current != chat.draft {
                self.drafts
                    .insert(chat.session.id.clone(), chat.draft.clone());
                self.drafts_changed_at = now_ms();
            }
        }
        if self.drafts.len() > 50 {
            let excess = self.drafts.len() - 50;
            let keys: Vec<String> = self.drafts.keys().take(excess).cloned().collect();
            for key in keys {
                self.drafts.remove(&key);
            }
        }
    }

    pub fn clear_active(&mut self) {
        self.save_draft();
        self.active = None;
    }
}

fn git_apply_success(operation: &crate::action::GitAppliedOp, file: &str) -> String {
    use crate::action::{GitAppliedOp, GitFileOp};
    match operation {
        GitAppliedOp::Hunk { reverse: false } => format!("Staged hunk in {file}"),
        GitAppliedOp::Hunk { reverse: true } => format!("Unstaged hunk in {file}"),
        GitAppliedOp::Lines { reverse: false } => format!("Staged selected lines in {file}"),
        GitAppliedOp::Lines { reverse: true } => format!("Unstaged selected lines in {file}"),
        GitAppliedOp::Patch { reverse: false } => format!("Staged changes in {file}"),
        GitAppliedOp::Patch { reverse: true } => format!("Unstaged changes in {file}"),
        GitAppliedOp::File(GitFileOp::Stage) => format!("Staged {file}"),
        GitAppliedOp::File(GitFileOp::Unstage) => format!("Unstaged {file}"),
        GitAppliedOp::File(GitFileOp::Discard) => format!("Discarded changes in {file}"),
    }
}

fn git_apply_failure(operation: &crate::action::GitAppliedOp, file: &str, message: &str) -> String {
    use crate::action::{GitAppliedOp, GitFileOp};
    let action = match operation {
        GitAppliedOp::Hunk { reverse: false } => "stage the hunk",
        GitAppliedOp::Hunk { reverse: true } => "unstage the hunk",
        GitAppliedOp::Lines { reverse: false } => "stage the selected lines",
        GitAppliedOp::Lines { reverse: true } => "unstage the selected lines",
        GitAppliedOp::Patch { reverse: false } => "stage the change",
        GitAppliedOp::Patch { reverse: true } => "unstage the change",
        GitAppliedOp::File(GitFileOp::Stage) => "stage",
        GitAppliedOp::File(GitFileOp::Unstage) => "unstage",
        GitAppliedOp::File(GitFileOp::Discard) => "discard changes in",
    };
    format!("Could not {action} {file}: {message}")
}

/// Rewrites `value` when it is `from` or lives under it, replacing the moved
/// prefix with `to`.
fn rewrite_under(value: &str, from: &str, to: &str) -> Option<String> {
    let path = std::path::Path::new(value);
    let prefix = std::path::Path::new(from);
    let rest = path.strip_prefix(prefix).ok()?;
    let target = std::path::Path::new(to);
    Some(if rest.as_os_str().is_empty() {
        to.to_string()
    } else {
        target.join(rest).to_string_lossy().to_string()
    })
}

fn upsert(sessions: &mut Vec<Session>, session: Session) {
    if let Some(existing) = sessions.iter_mut().find(|s| s.id == session.id) {
        *existing = session;
    } else {
        sessions.push(session);
    }
}

fn sort_sessions_by_recency(sessions: &mut [&Session]) {
    sessions.sort_by(|a, b| {
        b.time
            .updated
            .partial_cmp(&a.time.updated)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

fn metadata_flag(session: &Session, key: &str) -> bool {
    let Some(value) = session
        .metadata
        .as_ref()
        .and_then(serde_json::Value::as_object)
        .and_then(|metadata| metadata.get("openchamber"))
        .and_then(serde_json::Value::as_object)
        .and_then(|openchamber| openchamber.get(key))
    else {
        return false;
    };
    match key {
        "pinned" => {
            value.as_bool() == Some(true)
                || value
                    .as_object()
                    .is_some_and(|pinned| pinned.contains_key("at"))
        }
        "work" => {
            value.as_bool() == Some(true)
                || value
                    .as_object()
                    .and_then(|work| work.get("state"))
                    .and_then(serde_json::Value::as_str)
                    == Some("open")
        }
        _ => value.as_bool() == Some(true),
    }
}

fn set_metadata_flag(session: &mut Session, key: &str, value: bool) {
    let mut root = match session.metadata.take() {
        Some(serde_json::Value::Object(metadata)) => metadata,
        _ => serde_json::Map::new(),
    };
    let openchamber = root
        .entry("openchamber")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !openchamber.is_object() {
        *openchamber = serde_json::Value::Object(serde_json::Map::new());
    }
    if let Some(openchamber) = openchamber.as_object_mut() {
        match key {
            "pinned" if value => {
                openchamber.insert("pinned".into(), serde_json::json!({ "at": now_ms() }));
            }
            "pinned" => {
                openchamber.remove("pinned");
            }
            "work" if value => {
                openchamber.insert(
                    "work".into(),
                    serde_json::json!({
                        "state": "open",
                        "openedAt": now_ms(),
                        "openedBy": "user",
                    }),
                );
            }
            "work" => {
                openchamber.insert(
                    "work".into(),
                    serde_json::json!({ "state": "done", "doneAt": now_ms() }),
                );
            }
            _ => {
                openchamber.insert(key.to_string(), serde_json::Value::Bool(value));
            }
        }
    }
    session.metadata = Some(serde_json::Value::Object(root));
}

/// Clamps a requested dock index into `0..len` (or 0 when the dock is empty).
pub fn clamp_dock_index(index: usize, len: usize) -> usize {
    if len == 0 { 0 } else { index.min(len - 1) }
}

/// Moves the pending-ask dock cursor with wrapping navigation.
pub fn step_dock_index(index: usize, len: usize, delta: i32) -> usize {
    if len == 0 {
        return 0;
    }
    let len = len as i64;
    let next = (clamp_dock_index(index, len as usize) as i64 + delta as i64).rem_euclid(len);
    next as usize
}

pub fn now_ms() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

pub fn describe_error(error: &Option<StructuredError>) -> Option<String> {
    error.as_ref().map(|e| e.message.clone())
}

fn merge_messages(local: &[Message], incoming: Vec<Message>, streaming: bool) -> Vec<Message> {
    if !streaming {
        return incoming;
    }
    let mut merged = incoming;
    for message in local {
        let Message::Assistant(local_assistant) = message else {
            continue;
        };
        if local_assistant.time.completed.is_some() {
            continue;
        }
        match merged
            .iter()
            .position(|candidate| candidate.id() == Some(local_assistant.id.as_str()))
        {
            Some(index) => {
                let keep_local = match &merged[index] {
                    Message::Assistant(incoming_assistant) => {
                        incoming_assistant.time.completed.is_none()
                    }
                    _ => true,
                };
                if keep_local {
                    merged[index] = message.clone();
                }
            }
            None => {
                if local_assistant.content.iter().any(|part| match part {
                    Part::Text(text) => !text.text.trim().is_empty(),
                    Part::Reasoning(reasoning) => !reasoning.text.trim().is_empty(),
                    Part::Tool(_) => true,
                    Part::Unknown => false,
                }) {
                    merged.push(message.clone());
                }
            }
        }
    }
    merged
}

fn infer_busy(messages: &[Message]) -> bool {
    for message in messages.iter().rev() {
        match message {
            Message::Assistant(assistant) => return assistant.time.completed.is_none(),
            Message::Idle(_) => return false,
            Message::User(_) | Message::Synthetic(_) | Message::System(_) => return true,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::{LocationRef, SessionTime};

    fn session(
        id: &str,
        parent: Option<&str>,
        project: &str,
        directory: &str,
        archived: bool,
        idle: f64,
        viewed: Option<f64>,
    ) -> Session {
        Session {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            project_id: project.into(),
            slug: None,
            agent: None,
            model: None,
            cost: 0.0,
            tokens: Default::default(),
            outcome: None,
            permissions: None,
            time: SessionTime {
                created: 0.0,
                updated: idle,
                busy: None,
                idle: Some(idle),
                viewed,
                archived: archived.then_some(idle),
            },
            title: Some(id.into()),
            subpath: None,
            metadata: None,
            revert: None,
            location: Some(LocationRef {
                directory: directory.into(),
            }),
            fork: None,
        }
    }

    fn model(sessions: Vec<Session>) -> AppModel {
        AppModel {
            workspace_store: WorkspaceStore::default(),
            sessions,
            ..AppModel::default()
        }
    }

    #[test]
    fn store_events_update_state_and_keep_good_entries_on_error() {
        let mut model = AppModel::default();
        model.apply(BackendEvent::ExtensionStoreLoading);
        assert!(model.extensions.store.loading);
        assert!(model.extensions.store.requested);
        let entry = rchamber_ext::StoreEntry {
            id: "deploys".into(),
            name: "Deploys".into(),
            version: "1.0.0".into(),
            description: None,
            author: None,
            icon: None,
            categories: Vec::new(),
            capabilities: Vec::new(),
            contributes: Vec::new(),
            download: "packages/deploys-1.0.0.zip".into(),
            sha256: "0".repeat(64),
            size: 1,
            published_at: 0,
            signature: "sig".into(),
        };
        model.apply(BackendEvent::ExtensionStore {
            entries: vec![entry],
            index_url: "https://rustchamber.dev/extensions/index.json".into(),
        });
        assert!(model.extensions.store.loaded);
        assert!(!model.extensions.store.loading);
        assert_eq!(model.extensions.store.entries.len(), 1);
        model.apply(BackendEvent::ExtensionStoreError {
            message: "offline".into(),
        });
        assert_eq!(model.extensions.store.error.as_deref(), Some("offline"));
        assert_eq!(model.extensions.store.entries.len(), 1);
        model.apply(BackendEvent::ExtensionStoreBusy {
            id: "deploys".into(),
            busy: true,
        });
        assert!(model.extensions.store.busy.contains("deploys"));
        model.apply(BackendEvent::ExtensionStoreBusy {
            id: "deploys".into(),
            busy: false,
        });
        assert!(!model.extensions.store.busy.contains("deploys"));
    }

    #[test]
    fn session_snapshot_separates_archived_sessions() {
        let model = model(vec![
            session("r1", None, "p1", "/tmp/alpha", false, 10.0, None),
            session("c1", Some("r1"), "p1", "/tmp/alpha", false, 11.0, None),
            session("r4", None, "p3", "/tmp/gamma", true, 15.0, None),
        ]);

        assert_eq!(model.sessions.len(), 3);
        assert_eq!(model.archived_sessions().len(), 1);
    }

    #[test]
    fn project_matching_and_unread_use_session_fields() {
        let mut model = model(vec![
            session("r1", None, "p1", "/tmp/alpha", false, 20.0, Some(10.0)),
            session(
                "c1",
                Some("r1"),
                "p1",
                "/tmp/alpha",
                false,
                21.0,
                Some(21.0),
            ),
        ]);
        let project_id = model
            .workspace_store
            .add_local_project("/tmp/alpha/", Some("Alpha"));

        let owned: Vec<&str> = model
            .sessions_for_project(model.project_by_id(&project_id).unwrap())
            .into_iter()
            .map(|session| session.id.as_str())
            .collect();
        assert_eq!(owned, vec!["r1", "c1"]);
        assert!(model.is_unread(&model.sessions[0]));
        assert!(!model.is_unread(&model.sessions[1]));

        model.mark_viewed_local("r1", 20.0);
        assert!(!model.is_unread(&model.sessions[0]));
        assert_eq!(model.sessions[0].time.viewed, Some(20.0));
    }

    #[test]
    fn metadata_flags_merge_without_dropping_other_keys() {
        let mut first = session("r1", None, "p1", "/tmp/alpha", false, 20.0, None);
        first.metadata = Some(serde_json::json!({"other": 1}));
        let mut model = model(vec![first]);

        model.set_pinned_local("r1", true);
        model.set_work_local("r1", true);
        assert!(model.is_pinned(&model.sessions[0]));
        assert!(model.is_work(&model.sessions[0]));
        assert_eq!(
            model.sessions[0]
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get("other"))
                .and_then(serde_json::Value::as_u64),
            Some(1)
        );

        model.set_pinned_local("r1", false);
        assert!(!model.is_pinned(&model.sessions[0]));
        assert!(model.is_work(&model.sessions[0]));
    }

    #[test]
    fn activating_a_session_opens_and_selects_its_tab() {
        let mut model = model(vec![session(
            "r1",
            None,
            "p1",
            "/tmp/alpha",
            false,
            20.0,
            None,
        )]);

        model.apply(BackendEvent::SessionActivated(Box::new(session(
            "r1",
            None,
            "p1",
            "/tmp/alpha",
            false,
            20.0,
            None,
        ))));

        assert_eq!(model.active_id(), Some("r1"));
    }

    fn extension(id: &str, panel: bool) -> rchamber_ext::InstalledExtension {
        let mut manifest: rchamber_ext::manifest::Manifest =
            serde_json::from_value(serde_json::json!({
                "id": id,
                "name": id,
                "version": "1.0.0"
            }))
            .unwrap();
        if panel {
            manifest.contributes.panel = Some(rchamber_ext::manifest::PanelContribution {
                title: Some(id.into()),
                icon: None,
            });
        }
        rchamber_ext::InstalledExtension {
            manifest,
            root: std::path::PathBuf::from("/tmp/extension"),
            source: rchamber_ext::InstallSource::Builtin,
            enabled: true,
            grants: Vec::new(),
            policy: rchamber_trust::CapabilityPolicy::default(),
            installed_at: 0,
            settings: serde_json::Value::Null,
        }
    }

    #[test]
    fn installing_a_panel_extension_requests_approval() {
        let mut model = AppModel::default();
        model.apply(BackendEvent::Extensions(vec![extension("demo", true)]));
        model.apply(BackendEvent::ExtensionInstalled {
            extension_id: "demo".into(),
        });
        assert_eq!(model.pending_extension_approval.as_deref(), Some("demo"));
    }

    #[test]
    fn a_panel_action_with_no_tree_is_not_an_error() {
        let mut model = AppModel::default();
        model.apply(BackendEvent::ExtensionResult {
            call_id: "panel-action".into(),
            extension_id: "demo".into(),
            method: "command".into(),
            value: serde_json::Value::Null,
        });
        assert!(model.extensions.errors.is_empty());
    }

    #[test]
    fn an_invalid_panel_tree_reports_and_a_valid_tree_clears_it() {
        let mut model = AppModel::default();
        model.apply(BackendEvent::ExtensionResult {
            call_id: "panel".into(),
            extension_id: "demo".into(),
            method: "panel".into(),
            value: serde_json::json!({ "not": "a tree" }),
        });
        assert!(model.extensions.errors.contains_key("demo"));

        model.apply(BackendEvent::ExtensionResult {
            call_id: "panel".into(),
            extension_id: "demo".into(),
            method: "panel".into(),
            value: serde_json::json!([{ "kind": "heading", "text": "Hello" }]),
        });
        assert!(!model.extensions.errors.contains_key("demo"));
    }

    #[test]
    fn extension_failures_and_logs_are_counted_and_capped() {
        let mut model = AppModel::default();
        model.apply(BackendEvent::ExtensionError {
            call_id: "status".into(),
            extension_id: "demo".into(),
            method: "status".into(),
            message: "boom".into(),
        });
        assert_eq!(model.extensions.failure_count("demo"), 1);
        assert!(
            model
                .extensions
                .lines("demo")
                .any(|line| line.level == "error")
        );

        model.apply(BackendEvent::ExtensionLog {
            extension_id: "demo".into(),
            level: "info".into(),
            message: "hello".into(),
        });
        assert_eq!(model.extensions.lines("demo").count(), 2);

        for index in 0..(EXTENSION_LOG_LINES * 2) {
            model
                .extensions
                .log("demo", "info", format!("line {index}"));
        }
        assert_eq!(model.extensions.lines("demo").count(), EXTENSION_LOG_LINES);
        assert_eq!(model.extensions.failure_count("demo"), 1);

        model.extensions.clear_logs("demo");
        assert_eq!(model.extensions.failure_count("demo"), 0);
        assert_eq!(model.extensions.lines("demo").count(), 0);
    }

    #[test]
    fn every_panel_tree_bumps_its_revision() {
        let mut model = AppModel::default();
        assert_eq!(model.extensions.panel_revision("demo"), 0);
        model.apply(BackendEvent::ExtensionResult {
            call_id: "panel".into(),
            extension_id: "demo".into(),
            method: "panel".into(),
            value: serde_json::json!([{ "kind": "heading", "text": "One" }]),
        });
        assert_eq!(model.extensions.panel_revision("demo"), 1);
        model.apply(BackendEvent::ExtensionResult {
            call_id: "panel-action".into(),
            extension_id: "demo".into(),
            method: "command".into(),
            value: serde_json::json!([{ "kind": "heading", "text": "Two" }]),
        });
        assert_eq!(model.extensions.panel_revision("demo"), 2);
        assert_eq!(model.extensions.panel_revision("other"), 0);
    }

    fn native_diff(file: &str, additions: u32) -> rchamber_git::NativeFileDiff {
        rchamber_git::NativeFileDiff {
            file: file.into(),
            old_path: None,
            patch: String::new(),
            additions,
            deletions: 0,
            status: "modified".into(),
            binary: false,
            new_file: false,
            deleted_file: false,
            renamed: false,
            copied: false,
            mode_change: false,
            submodule: false,
            submodule_pointer: None,
            line_stageable: true,
        }
    }

    fn git_snapshot(files: &[&str]) -> rchamber_git::GitSnapshot {
        rchamber_git::GitSnapshot {
            status: rchamber_git::Status::default(),
            unstaged: rchamber_git::DiffResult {
                files: files.iter().map(|file| native_diff(file, 1)).collect(),
                truncated: false,
            },
            staged: rchamber_git::DiffResult::default(),
        }
    }

    #[test]
    fn branch_events_are_stamped_and_a_new_base_resets_cached_blobs() {
        let mut model = AppModel::default();
        let request = model.git_request_branch("/repo", None);
        assert!(model.git.branch.loading);
        assert!(!model.git.branch.loaded);
        let file = native_diff("src/b.txt", 1);

        // A response for another workspace or an older request is discarded.
        model.apply(BackendEvent::GitBranchLoaded {
            workspace: "/other".into(),
            request_id: request,
            upstream: Some("origin/main".into()),
            merge_base: Some("abc".into()),
            branches: vec!["main".into()],
            base: Some("abc".into()),
            label: Some("origin/main".into()),
            files: vec![file.clone()],
            truncated: false,
            error: None,
        });
        assert!(model.git.branch.loading);
        assert!(model.git.branch.files.is_empty());
        model.apply(BackendEvent::GitBranchLoaded {
            workspace: "/repo".into(),
            request_id: request + 99,
            upstream: None,
            merge_base: None,
            branches: Vec::new(),
            base: None,
            label: None,
            files: Vec::new(),
            truncated: false,
            error: None,
        });
        assert!(model.git.branch.loading);

        model.apply(BackendEvent::GitBranchLoaded {
            workspace: "/repo".into(),
            request_id: request,
            upstream: Some("origin/main".into()),
            merge_base: Some("abc".into()),
            branches: vec!["main".into(), "feature".into()],
            base: Some("abc".into()),
            label: Some("origin/main".into()),
            files: vec![file.clone()],
            truncated: false,
            error: None,
        });
        assert!(model.git.branch.loaded);
        assert!(!model.git.branch.loading);
        assert_eq!(model.git.branch.base.as_deref(), Some("abc"));
        assert_eq!(model.git.branch.label.as_deref(), Some("origin/main"));
        assert_eq!(model.git.branch.files.len(), 1);
        let revision = model.git.revision;

        // Picking a different base invalidates cached blobs and revisions.
        model
            .git
            .blobs
            .insert("abc:src/b.txt".into(), GitBlob::Ready(vec![1, 2]));
        let picked = model.git_request_branch("/repo", Some("main"));
        assert_eq!(model.git.branch.label.as_deref(), Some("main"));
        model.apply(BackendEvent::GitBranchLoaded {
            workspace: "/repo".into(),
            request_id: picked,
            upstream: Some("origin/main".into()),
            merge_base: Some("abc".into()),
            branches: vec!["main".into(), "feature".into()],
            base: Some("main".into()),
            label: Some("main".into()),
            files: vec![file],
            truncated: false,
            error: None,
        });
        assert_eq!(model.git.branch.base.as_deref(), Some("main"));
        assert!(model.git.blobs.is_empty());
        assert_eq!(model.git.revision, revision.wrapping_add(1));

        // Reloading the same base keeps blobs.
        model
            .git
            .blobs
            .insert("main:src/b.txt".into(), GitBlob::Ready(vec![3]));
        let again = model.git_request_branch("/repo", Some("main"));
        model.apply(BackendEvent::GitBranchLoaded {
            workspace: "/repo".into(),
            request_id: again,
            upstream: Some("origin/main".into()),
            merge_base: Some("abc".into()),
            branches: vec!["main".into()],
            base: Some("main".into()),
            label: Some("main".into()),
            files: Vec::new(),
            truncated: false,
            error: Some("base is missing".into()),
        });
        assert!(model.git.blobs.contains_key("main:src/b.txt"));
        assert_eq!(model.git.branch.error.as_deref(), Some("base is missing"));
        assert!(model.git.branch.loaded);

        // Switching workspace resets the branch view.
        model.git_sync_workspace("/elsewhere");
        assert!(!model.git.branch.loaded);
        assert!(model.git.branch.files.is_empty());
        assert_eq!(model.git.branch.base, None);
        assert_eq!(model.git.branch.request_id, 0);
    }

    #[test]
    fn walkthrough_events_follow_the_pending_request_and_keep_stale_entries() {
        use crate::walkthrough::{
            Chapter, Importance, Stop, StoredWalkthrough, Walkthrough, WalkthroughError,
            WalkthroughPayload,
        };
        let entry = StoredWalkthrough {
            version: 1,
            target: "working".into(),
            model: "p/m".into(),
            language: "en".into(),
            content_hash: "abc".into(),
            generated_at: 1,
            walkthrough: Walkthrough {
                chapters: vec![Chapter {
                    title: "One".into(),
                    stops: vec![Stop {
                        title: "Stop".into(),
                        prose: "Text.".into(),
                        file: "a.rs".into(),
                        hunk_ids: vec!["a.rs#1".into()],
                        importance: Importance::Context,
                        observations: vec![],
                    }],
                }],
            },
        };
        let payload =
            |entry: Option<StoredWalkthrough>, generated: bool, hash: &str| WalkthroughPayload {
                entry,
                generated,
                target: "working".into(),
                model: "p/m".into(),
                language: "en".into(),
                content_hash: hash.into(),
            };
        let mut model = AppModel::default();
        let first = model.walkthrough.begin_lookup("/repo", "k1".into());
        assert_eq!(model.walkthrough.phase, WalkthroughPhase::Loading);
        model.apply(BackendEvent::WalkthroughLoaded {
            workspace: "/repo".into(),
            request_id: first,
            result: Ok(payload(Some(entry.clone()), false, "abc")),
        });
        assert_eq!(model.walkthrough.phase, WalkthroughPhase::Idle);
        assert!(model.walkthrough.entry.is_some());

        // A lookup miss for an edited diff keeps the displayed entry so the
        // view can mark stale stops instead of blanking out.
        let second = model.walkthrough.begin_lookup("/repo", "k2".into());
        model.apply(BackendEvent::WalkthroughLoaded {
            workspace: "/repo".into(),
            request_id: second,
            result: Ok(payload(None, false, "def")),
        });
        assert!(model.walkthrough.entry.is_some());
        assert!(model.walkthrough.error.is_none());

        // A late answer from an older request is ignored.
        let third = model.walkthrough.begin_generate("/repo", "k3".into());
        model.apply(BackendEvent::WalkthroughLoaded {
            workspace: "/repo".into(),
            request_id: second,
            result: Err(WalkthroughError::NoChanges),
        });
        assert_eq!(model.walkthrough.phase, WalkthroughPhase::Generating);
        assert!(model.walkthrough.error.is_none());

        model.apply(BackendEvent::WalkthroughLoaded {
            workspace: "/repo".into(),
            request_id: third,
            result: Err(WalkthroughError::TooLarge {
                bytes: 10,
                limit: 5,
            }),
        });
        assert_eq!(model.walkthrough.phase, WalkthroughPhase::Idle);
        assert!(matches!(
            model.walkthrough.error,
            Some(WalkthroughError::TooLarge { .. })
        ));
        assert!(model.walkthrough.entry.is_some());

        // Cancel returns to idle and the abandoned result cannot apply.
        let fourth = model.walkthrough.begin_generate("/repo", "k4".into());
        assert_eq!(model.walkthrough.cancel(), Some(fourth));
        assert_eq!(model.walkthrough.phase, WalkthroughPhase::Idle);
        model.apply(BackendEvent::WalkthroughLoaded {
            workspace: "/repo".into(),
            request_id: fourth,
            result: Ok(payload(Some(entry.clone()), true, "xyz")),
        });
        assert_eq!(
            model.walkthrough.entry.as_ref().unwrap().content_hash,
            "abc"
        );
    }

    #[test]
    fn git_responses_from_another_workspace_or_an_older_request_are_discarded() {
        let mut model = AppModel::default();
        let first = model.git_request_refresh("/repo").expect("refresh request");
        assert!(model.git.loading);
        assert_eq!(first, 1);

        // Another workspace's response is ignored.
        model.apply(BackendEvent::GitLoaded {
            workspace: "/elsewhere".into(),
            request_id: first,
            root: Some("/elsewhere".into()),
            snapshot: Ok(git_snapshot(&["wrong.txt"])),
        });
        assert!(model.git.unstaged.is_empty());
        assert!(model.git.loading);

        let second = model.git_request_refresh("/repo").expect("refresh request");
        assert_eq!(second, 2);
        // A stale response for the earlier request is ignored.
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: first,
            root: Some("/repo".into()),
            snapshot: Ok(git_snapshot(&["stale.txt"])),
        });
        assert!(model.git.unstaged.is_empty());
        assert!(model.git.loading);

        let revision = model.git.revision;
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: second,
            root: Some("/repo".into()),
            snapshot: Ok(git_snapshot(&["fresh.txt"])),
        });
        assert!(!model.git.loading);
        assert_eq!(model.git.root.as_deref(), Some("/repo"));
        assert_eq!(model.git.unstaged.len(), 1);
        assert_eq!(model.git.unstaged[0].file, "fresh.txt");
        assert_eq!(model.git.revision, revision + 1);
        assert!(model.git.loaded);
        assert!(model.git.error.is_none());
        assert_eq!(model.git.applied_request, 2);
    }

    #[test]
    fn git_refresh_failure_keeps_the_last_good_snapshot() {
        let mut model = AppModel::default();
        let first = model.git_request_refresh("/repo").expect("refresh request");
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: first,
            root: Some("/repo".into()),
            snapshot: Ok(git_snapshot(&["kept.txt"])),
        });
        let second = model.git_request_refresh("/repo").expect("refresh request");
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: second,
            root: None,
            snapshot: Err("git is unavailable".into()),
        });
        assert!(!model.git.loading);
        assert_eq!(model.git.error.as_deref(), Some("git is unavailable"));
        assert_eq!(model.git.root.as_deref(), Some("/repo"));
        assert_eq!(model.git.unstaged.len(), 1);
        assert_eq!(model.git.unstaged[0].file, "kept.txt");

        let third = model.git_request_refresh("/repo").expect("refresh request");
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: third,
            root: Some("/repo".into()),
            snapshot: Ok(git_snapshot(&["new.txt"])),
        });
        assert!(model.git.error.is_none());
        assert_eq!(model.git.unstaged[0].file, "new.txt");
    }

    #[test]
    fn git_apply_results_toast_and_update_state_only_for_the_current_request() {
        let mut model = AppModel::default();
        let request = model.git_request_apply("/repo");
        assert!(model.git.applying);
        model.apply(BackendEvent::GitApplied {
            workspace: "/repo".into(),
            request_id: request,
            file: "src/lib.rs".into(),
            operation: crate::action::GitAppliedOp::Hunk { reverse: false },
            error: None,
            snapshot: Some(git_snapshot(&["src/lib.rs"])),
        });
        assert!(!model.git.applying);
        assert_eq!(model.git.unstaged.len(), 1);
        assert_eq!(
            model.toasts.last().map(|toast| toast.message.as_str()),
            Some("Staged hunk in src/lib.rs")
        );

        let request = model.git_request_apply("/repo");
        model.apply(BackendEvent::GitApplied {
            workspace: "/repo".into(),
            request_id: request,
            file: "src/lib.rs".into(),
            operation: crate::action::GitAppliedOp::Lines { reverse: true },
            error: Some("patch does not apply".into()),
            snapshot: Some(git_snapshot(&["src/lib.rs", "src/other.rs"])),
        });
        assert!(!model.git.applying);
        assert_eq!(model.git.unstaged.len(), 2);
        assert_eq!(
            model.toasts.last().map(|toast| toast.kind),
            Some(ToastKind::Error)
        );
        assert!(
            model
                .toasts
                .last()
                .is_some_and(|toast| toast.message.contains("Could not unstage"))
        );

        // A late apply response for an older request must not override newer state.
        let stale = request;
        let current = model.git_request_refresh("/repo").expect("refresh request");
        assert_eq!(current, stale + 1);
        model.apply(BackendEvent::GitApplied {
            workspace: "/repo".into(),
            request_id: stale,
            file: "src/lib.rs".into(),
            operation: crate::action::GitAppliedOp::Hunk { reverse: false },
            error: None,
            snapshot: Some(git_snapshot(&[])),
        });
        assert_eq!(model.git.unstaged.len(), 2);
        assert!(model.git.loading);
    }

    #[test]
    fn git_blobs_are_cached_while_loading_and_cleared_by_a_new_snapshot() {
        let mut model = AppModel::default();
        assert!(
            model
                .git_request_blob("/repo", "WORKTREE:logo.png")
                .is_some()
        );
        assert!(
            model
                .git_request_blob("/repo", "WORKTREE:logo.png")
                .is_none()
        );
        model.apply(BackendEvent::GitBlobLoaded {
            workspace: "/repo".into(),
            request_id: 1,
            spec: "WORKTREE:logo.png".into(),
            result: Ok(vec![1, 2, 3]),
        });
        assert!(matches!(
            model.git.blobs.get("WORKTREE:logo.png"),
            Some(GitBlob::Ready(bytes)) if bytes == &vec![1, 2, 3]
        ));

        let request = model.git_request_refresh("/repo").expect("refresh request");
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: request,
            root: Some("/repo".into()),
            snapshot: Ok(git_snapshot(&["logo.png"])),
        });
        assert!(model.git.blobs.is_empty());

        // Blob responses without a pending load (cleared by the snapshot) are ignored.
        model.apply(BackendEvent::GitBlobLoaded {
            workspace: "/repo".into(),
            request_id: 1,
            spec: "WORKTREE:logo.png".into(),
            result: Ok(vec![9]),
        });
        assert!(model.git.blobs.is_empty());

        // A re-request gets a new stamp; an older response cannot fill it.
        let fresh = model
            .git_request_blob("/repo", "WORKTREE:logo.png")
            .expect("blob marked loading");
        assert_eq!(fresh, 2);
        model.apply(BackendEvent::GitBlobLoaded {
            workspace: "/repo".into(),
            request_id: 1,
            spec: "WORKTREE:logo.png".into(),
            result: Ok(vec![9]),
        });
        assert!(matches!(
            model.git.blobs.get("WORKTREE:logo.png"),
            Some(GitBlob::Loading { request_id: 2 })
        ));
        model.apply(BackendEvent::GitBlobLoaded {
            workspace: "/repo".into(),
            request_id: 2,
            spec: "WORKTREE:logo.png".into(),
            result: Ok(vec![5, 6]),
        });
        assert!(matches!(
            model.git.blobs.get("WORKTREE:logo.png"),
            Some(GitBlob::Ready(bytes)) if bytes == &vec![5, 6]
        ));
    }

    #[test]
    fn refresh_requests_are_refused_while_an_apply_is_in_flight() {
        let mut model = AppModel::default();
        let apply = model.git_request_apply("/repo");
        assert!(model.git.applying);
        assert_eq!(model.git_request_refresh("/repo"), None);
        assert!(!model.git.loading);
        assert_eq!(model.git.request_id, apply);
        model.apply(BackendEvent::GitApplied {
            workspace: "/repo".into(),
            request_id: apply,
            file: "src/lib.rs".into(),
            operation: crate::action::GitAppliedOp::Hunk { reverse: false },
            error: None,
            snapshot: Some(git_snapshot(&["src/lib.rs"])),
        });
        assert!(!model.git.applying);
        assert_eq!(model.git.unstaged.len(), 1);
        assert_eq!(
            model.toasts.last().map(|toast| toast.message.as_str()),
            Some("Staged hunk in src/lib.rs")
        );
        assert!(model.git_request_refresh("/repo").is_some());
    }

    #[test]
    fn editing_an_untracked_binary_bumps_revision_and_clears_blob_cache() {
        let mut model = AppModel::default();
        let snapshot_with = |hash: &str| rchamber_git::GitSnapshot {
            status: rchamber_git::Status::default(),
            unstaged: rchamber_git::DiffResult {
                files: vec![rchamber_git::NativeFileDiff {
                    file: "blob.bin".into(),
                    old_path: None,
                    patch: format!(
                        "diff --git a/blob.bin b/blob.bin\nnew file mode 100644\nindex 0000000..{hash}\nBinary files /dev/null and b/blob.bin differ\n"
                    ),
                    additions: 0,
                    deletions: 0,
                    status: "added".into(),
                    binary: true,
                    new_file: true,
                    deleted_file: false,
                    renamed: false,
                    copied: false,
                    mode_change: false,
                    submodule: false,
                    submodule_pointer: None,
                    line_stageable: false,
                }],
                truncated: false,
            },
            staged: rchamber_git::DiffResult::default(),
        };
        let first = model.git_request_refresh("/repo").expect("refresh");
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: first,
            root: Some("/repo".into()),
            snapshot: Ok(snapshot_with(&"a".repeat(40))),
        });
        let revision = model.git.revision;
        let blob_request = model
            .git_request_blob("/repo", "WORKTREE:blob.bin")
            .expect("blob request");
        model.apply(BackendEvent::GitBlobLoaded {
            workspace: "/repo".into(),
            request_id: blob_request,
            spec: "WORKTREE:blob.bin".into(),
            result: Ok(vec![0, 1, 2]),
        });
        assert!(matches!(
            model.git.blobs.get("WORKTREE:blob.bin"),
            Some(GitBlob::Ready(_))
        ));

        // Unchanged poll keeps the revision and cached preview.
        let same = model.git_request_refresh("/repo").expect("refresh");
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: same,
            root: Some("/repo".into()),
            snapshot: Ok(snapshot_with(&"a".repeat(40))),
        });
        assert_eq!(model.git.revision, revision);
        assert!(model.git.blobs.contains_key("WORKTREE:blob.bin"));

        // Edited untracked bytes produce a different synthetic index hash.
        let changed = model.git_request_refresh("/repo").expect("refresh");
        model.apply(BackendEvent::GitLoaded {
            workspace: "/repo".into(),
            request_id: changed,
            root: Some("/repo".into()),
            snapshot: Ok(snapshot_with(&"b".repeat(40))),
        });
        assert_eq!(model.git.revision, revision + 1);
        assert!(model.git.blobs.is_empty());
    }

    #[test]
    fn switching_workspace_resets_git_state_and_queue_compose_appends() {
        let mut model = AppModel::default();
        let request = model.git_request_refresh("/one").expect("refresh request");
        model.apply(BackendEvent::GitLoaded {
            workspace: "/one".into(),
            request_id: request,
            root: Some("/one".into()),
            snapshot: Ok(git_snapshot(&["a.txt"])),
        });
        model.git_sync_workspace("/two");
        assert_eq!(model.git.workspace, "/two");
        assert!(model.git.root.is_none());
        assert!(model.git.unstaged.is_empty());
        assert!(!model.git.loaded);

        model.queue_compose("first");
        model.queue_compose("second");
        assert_eq!(model.pending_compose.as_deref(), Some("first\n\nsecond"));
        model.queue_compose("   ");
        assert_eq!(model.pending_compose.as_deref(), Some("first\n\nsecond"));
    }

    #[test]
    fn extension_context_attachments_use_active_or_home_composer_with_provenance() {
        let mut model = AppModel::default();
        let text = "SQLite Â· data.db Â· table notes Â· rows 1â€“1 of 1 preview rows\n\n```csv\nid,body\n1,one\n```";
        model.apply(BackendEvent::ExtensionContextAttachment {
            text: text.into(),
            name: Some("notes rows 1-1.csv".into()),
            description: Some("SQLite Â· data.db Â· table notes".into()),
        });
        assert_eq!(model.attachments_for("home").len(), 1);
        let item = &model.attachment_items_for("home")[0];
        assert_eq!(item.file.name.as_deref(), Some("notes rows 1-1.csv"));
        assert_eq!(
            item.file.description.as_deref(),
            Some("SQLite Â· data.db Â· table notes")
        );
        assert_eq!(item.file.mime, "text/plain");
        assert_eq!(item.size, text.len() as u64);
        assert_eq!(
            model.toasts.last().map(|toast| toast.kind),
            Some(ToastKind::Info)
        );
        assert!(model.pending_compose.is_none());
        assert!(model.active.is_none());

        // With an active session the attachment goes to that composer, not home.
        model.apply(BackendEvent::SessionActivated(Box::new(session(
            "ses_active",
            None,
            "proj",
            "/work",
            false,
            1.0,
            None,
        ))));
        model.apply(BackendEvent::ExtensionContextAttachment {
            text: "> Source: Word document Â· report.docx Â· Paragraph 1".into(),
            name: None,
            description: None,
        });
        assert_eq!(model.attachments_for("home").len(), 1);
        let active = model.attachments_for("ses_active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].name.as_deref(), Some("context-selection.txt"));
        assert_eq!(
            active[0].description.as_deref(),
            Some("Context attachment from an extension")
        );
        assert!(model.pending_compose.is_none());

        // Pending composer text from other flows is untouched and never sent.
        model.pending_compose = Some("queued draft".into());
        model.apply(BackendEvent::ExtensionContextAttachment {
            text: "more context".into(),
            name: Some("note.txt".into()),
            description: Some("provenance".into()),
        });
        assert_eq!(model.pending_compose.as_deref(), Some("queued draft"));
        assert_eq!(model.attachments_for("ses_active").len(), 2);
        assert_eq!(
            model.active.as_ref().map(|chat| chat.draft.as_str()),
            Some("")
        );
    }

    #[test]
    fn extension_context_attachments_reject_empty_and_oversized_text() {
        let mut model = AppModel::default();
        model.apply(BackendEvent::ExtensionContextAttachment {
            text: "   \n".into(),
            name: Some("empty.txt".into()),
            description: None,
        });
        assert!(!model.has_attachments("home"));
        let last = model.toasts.last().expect("empty toast");
        assert_eq!(last.kind, ToastKind::Error);
        assert!(last.message.contains("Could not attach extension context"));
        assert!(last.message.contains("empty"));

        let oversized = "x".repeat(crate::attachments::MAX_CONTEXT_BYTES + 1);
        model.apply(BackendEvent::ExtensionContextAttachment {
            text: oversized,
            name: Some("big.txt".into()),
            description: None,
        });
        assert!(!model.has_attachments("home"));
        let last = model.toasts.last().expect("size toast");
        assert_eq!(last.kind, ToastKind::Error);
        assert!(last.message.contains("limit is 48 KB"), "{}", last.message);
        assert!(last.message.ends_with('.'), "{}", last.message);

        let exact = "x".repeat(crate::attachments::MAX_CONTEXT_BYTES);
        model.apply(BackendEvent::ExtensionContextAttachment {
            text: exact,
            name: Some("exact.txt".into()),
            description: None,
        });
        assert_eq!(model.attachments_for("home").len(), 1);
        assert_eq!(
            model.attachments_for("home")[0].name.as_deref(),
            Some("exact.txt")
        );
    }

    fn permission(id: &str, session_id: &str, action: &str) -> PermissionRequest {
        PermissionRequest {
            id: id.into(),
            session_id: session_id.into(),
            action: action.into(),
            resources: vec!["src/main.rs".into()],
            save: vec!["src/main.rs".into()],
            metadata: None,
            source: None,
            message: Some(format!("Allow {action}?")),
        }
    }

    fn activate(model: &mut AppModel, id: &str) {
        model.apply(BackendEvent::SessionActivated(Box::new(session(
            id, None, "proj", "/work", false, 1.0, None,
        ))));
    }

    #[test]
    fn pending_permissions_are_tracked_for_active_and_inactive_sessions() {
        let mut model = model(vec![
            session("ses_a", None, "proj", "/work", false, 2.0, None),
            session("ses_b", None, "proj", "/work", false, 3.0, None),
        ]);
        model.sessions[1].title = Some("Review PR".into());
        activate(&mut model, "ses_a");

        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_b", "ses_b", "bash",
        ))));
        assert_eq!(model.active_id(), Some("ses_a"));
        let active = model.active.as_ref().expect("active chat");
        assert!(active.pending.is_empty());
        assert!(!active.awaiting_permission);
        let tracked = model
            .pending_permission("req_b")
            .expect("inactive request is tracked");
        assert_eq!(tracked.session_id, "ses_b");
        assert_eq!(tracked.request_id, "req_b");
        assert_eq!(tracked.action, "bash");
        assert_eq!(tracked.resources, vec!["src/main.rs".to_string()]);
        assert_eq!(tracked.save, vec!["src/main.rs".to_string()]);
        assert_eq!(tracked.title.as_deref(), Some("Allow bash?"));
        assert_eq!(tracked.request().id, "req_b");
        assert_eq!(model.session_title("ses_b"), Some("Review PR"));
        assert!(model.toasts.is_empty());

        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_a", "ses_a", "edit",
        ))));
        assert_eq!(model.pending_permissions.len(), 2);
        let active = model.active.as_ref().expect("active chat");
        assert!(active.awaiting_permission);
        assert_eq!(
            active
                .pending
                .iter()
                .map(|request| request.id.as_str())
                .collect::<Vec<_>>(),
            vec!["req_a"]
        );
        assert_eq!(
            model.toasts.last().map(|toast| toast.message.as_str()),
            Some("Permission requested")
        );
    }

    #[test]
    fn permission_snapshot_replaces_only_its_session_and_derives_active_chat() {
        let mut model = model(vec![
            session("ses_a", None, "proj", "/work", false, 2.0, None),
            session("ses_b", None, "proj", "/work", false, 3.0, None),
        ]);
        activate(&mut model, "ses_a");
        model.apply(BackendEvent::Permissions {
            session_id: "ses_a".into(),
            requests: vec![
                permission("req_1", "", "edit"),
                permission("req_2", "", "bash"),
            ],
        });
        assert_eq!(
            model
                .pending_permission("req_1")
                .map(|permission| permission.session_id.as_str()),
            Some("ses_a")
        );
        let active = model.active.as_ref().expect("active chat");
        assert!(active.awaiting_permission);
        assert_eq!(
            active
                .pending
                .iter()
                .map(|request| request.id.as_str())
                .collect::<Vec<_>>(),
            vec!["req_1", "req_2"]
        );

        // A session activated after its permission arrived shows it right away.
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_b", "ses_b", "read",
        ))));
        activate(&mut model, "ses_b");
        let active = model.active.as_ref().expect("active chat");
        assert_eq!(
            active
                .pending
                .iter()
                .map(|request| request.id.as_str())
                .collect::<Vec<_>>(),
            vec!["req_b"]
        );
        assert!(active.awaiting_permission);

        model.apply(BackendEvent::Permissions {
            session_id: "ses_b".into(),
            requests: vec![
                permission("req_b", "", "read"),
                permission("req_c", "", "bash"),
            ],
        });
        assert_eq!(
            model
                .pending_permissions
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["req_1", "req_2", "req_b", "req_c"]
        );
        assert_eq!(model.active.as_ref().expect("active chat").pending.len(), 2);

        model.apply(BackendEvent::Permissions {
            session_id: "ses_b".into(),
            requests: Vec::new(),
        });
        assert_eq!(
            model
                .pending_permissions
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["req_1", "req_2"]
        );
        let active = model.active.as_ref().expect("active chat");
        assert!(active.pending.is_empty());
        assert!(!active.awaiting_permission);
    }

    #[test]
    fn duplicate_permission_asked_updates_in_place_without_duplicating() {
        let mut model = model(vec![session(
            "ses_a", None, "proj", "/work", false, 2.0, None,
        )]);
        activate(&mut model, "ses_a");
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_1", "ses_a", "edit",
        ))));
        model
            .pending_permissions
            .get_mut("req_1")
            .expect("tracked request")
            .asked_at = 123.0;

        let mut updated = permission("req_1", "ses_a", "bash");
        updated.message = Some("Allow bash now?".into());
        updated.resources = vec!["Cargo.toml".into()];
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(updated)));

        assert_eq!(model.pending_permissions.len(), 1);
        let entry = model.pending_permission("req_1").expect("tracked request");
        assert_eq!(entry.action, "bash");
        assert_eq!(entry.title.as_deref(), Some("Allow bash now?"));
        assert_eq!(entry.resources, vec!["Cargo.toml".to_string()]);
        assert_eq!(entry.asked_at, 123.0);
        let active = model.active.as_ref().expect("active chat");
        assert_eq!(active.pending.len(), 1);
        assert_eq!(active.pending[0].action, "bash");
    }

    #[test]
    fn permission_replies_remove_requests_for_active_and_inactive_sessions() {
        let mut model = model(vec![
            session("ses_a", None, "proj", "/work", false, 2.0, None),
            session("ses_b", None, "proj", "/work", false, 3.0, None),
        ]);
        activate(&mut model, "ses_a");
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_a", "ses_a", "edit",
        ))));
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_b", "ses_b", "bash",
        ))));

        model.apply(BackendEvent::Live(LiveEvent::PermissionReplied {
            session_id: "ses_a".into(),
            request_id: "req_a".into(),
        }));
        assert!(model.pending_permission("req_a").is_none());
        assert!(model.pending_permission("req_b").is_some());
        let active = model.active.as_ref().expect("active chat");
        assert!(active.pending.is_empty());
        assert!(!active.awaiting_permission);

        // A mismatched session id does not drop another session's request.
        model.apply(BackendEvent::Live(LiveEvent::PermissionReplied {
            session_id: "ses_a".into(),
            request_id: "req_b".into(),
        }));
        assert!(model.pending_permission("req_b").is_some());

        model.apply(BackendEvent::Live(LiveEvent::PermissionReplied {
            session_id: "ses_b".into(),
            request_id: "req_b".into(),
        }));
        assert!(model.pending_permissions.is_empty());

        // A partial event without a session id still resolves by request id.
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_c", "ses_b", "read",
        ))));
        model.apply(BackendEvent::Live(LiveEvent::PermissionReplied {
            session_id: String::new(),
            request_id: "req_c".into(),
        }));
        assert!(model.pending_permissions.is_empty());
    }

    #[test]
    fn workspace_change_session_removal_and_reconnect_clear_pending_permissions() {
        let mut model = model(vec![
            session("ses_a", None, "proj", "/work", false, 2.0, None),
            session("ses_b", None, "proj", "/work", false, 3.0, None),
        ]);
        activate(&mut model, "ses_a");
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_a", "ses_a", "edit",
        ))));
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_b", "ses_b", "bash",
        ))));

        model.apply(BackendEvent::WorkspaceChanged("/work/other".into()));
        assert!(model.pending_permissions.is_empty());
        let active = model.active.as_ref().expect("active chat");
        assert!(active.pending.is_empty());
        assert!(!active.awaiting_permission);

        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_a", "ses_a", "edit",
        ))));
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_b", "ses_b", "bash",
        ))));
        model.apply(BackendEvent::SessionRemoved("ses_b".into()));
        assert_eq!(
            model
                .pending_permissions
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["req_a"]
        );

        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_b", "ses_b", "bash",
        ))));
        model.apply(BackendEvent::Live(LiveEvent::SessionDeleted {
            session_id: "ses_a".into(),
        }));
        assert!(model.active.is_none());
        assert_eq!(
            model
                .pending_permissions
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["req_b"]
        );

        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_a", "ses_a", "edit",
        ))));
        model.apply(BackendEvent::Connection(Connection::Reconnecting(
            "transport blip".into(),
        )));
        assert_eq!(model.pending_permissions.len(), 2);
        model.apply(BackendEvent::Connection(Connection::Connecting));
        assert!(model.pending_permissions.is_empty());

        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_a", "ses_a", "edit",
        ))));
        model.apply(BackendEvent::Connection(Connection::Failed("down".into())));
        assert!(model.pending_permissions.is_empty());
    }

    #[test]
    fn clearing_the_active_chat_keeps_pending_permissions_tracked() {
        let mut model = model(vec![
            session("ses_a", None, "proj", "/work", false, 2.0, None),
            session("ses_b", None, "proj", "/work", false, 3.0, None),
        ]);
        activate(&mut model, "ses_a");
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_a", "ses_a", "edit",
        ))));

        model.clear_active();
        assert!(model.active.is_none());
        assert!(model.pending_permission("req_a").is_some());

        activate(&mut model, "ses_b");
        let active = model.active.as_ref().expect("active chat");
        assert!(active.pending.is_empty());
        assert!(!active.awaiting_permission);

        activate(&mut model, "ses_a");
        let active = model.active.as_ref().expect("active chat");
        assert!(active.awaiting_permission);
        assert_eq!(active.pending.len(), 1);
    }

    #[test]
    fn boot_outcome_probe_and_binary_events_update_model_state() {
        let mut model = AppModel::default();
        let target = BootTarget::Connection("conn:1".into());
        assert!(model.boot.begin_request(Some(target.clone())));
        assert!(!model.boot.begin_request(Some(target.clone())));
        assert!(model.boot.begin_request(Some(BootTarget::Local)));
        assert!(model.boot.pending);

        let outcome = BootOutcome {
            target: target.clone(),
            connection: Some(crate::action::BootConnection {
                id: "conn:1".into(),
                name: "Build box".into(),
                kind: ConnectionKind::Endpoint,
                endpoint: Some("https://build.example.com".into()),
                ssh: None,
            }),
            missing: false,
            status: ProbeStatus::Unreachable {
                reason: "connection refused".into(),
            },
            cli: crate::action::CliStatus::Missing,
            server_version: None,
        };
        model.apply(BackendEvent::BootOutcome(Box::new(outcome.clone())));
        assert_eq!(model.boot.outcome.as_ref(), Some(&outcome));
        assert!(!model.boot.pending);
        assert_eq!(model.boot.pending_target, None);

        model.apply(BackendEvent::ProbeResult {
            request_id: 7,
            status: ProbeStatus::Auth,
        });
        let probe = model.boot.probe.as_ref().unwrap();
        assert_eq!(probe.request_id, 7);
        assert_eq!(probe.result, Some(ProbeStatus::Auth));

        model.apply(BackendEvent::BinaryValidated {
            request_id: 9,
            path: "/opt/opencode".into(),
            result: Ok("2.0.1".into()),
        });
        let check = model.boot.binary_check.as_ref().unwrap();
        assert_eq!(check.request_id, 9);
        assert_eq!(check.path, "/opt/opencode");
        assert_eq!(check.result, Ok("2.0.1".into()));

        // A successful outcome is dropped when the connection later fails
        // without a typed boot failure, so the generic failure path wins.
        let ok = BootOutcome {
            status: ProbeStatus::Ok { latency_ms: 12 },
            ..outcome
        };
        model.apply(BackendEvent::BootOutcome(Box::new(ok)));
        assert!(model.boot.outcome.is_some());
        model.apply(BackendEvent::Connection(Connection::Failed(
            "unexpected disconnect".into(),
        )));
        assert!(model.boot.outcome.is_none());
    }

    #[test]
    fn pending_ask_dock_orders_across_sessions_and_clears_at_zero() {
        let mut model = model(vec![
            session("ses_a", None, "proj", "/work", false, 2.0, Some(2.0)),
            session("ses_b", None, "proj", "/work", false, 3.0, Some(3.0)),
        ]);
        assert!(model.pending_asks().is_empty());

        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_b", "ses_b", "bash",
        ))));
        model.apply(BackendEvent::Live(LiveEvent::PermissionAsked(permission(
            "req_a", "ses_a", "edit",
        ))));
        model.pending_permissions.get_mut("req_b").unwrap().asked_at = 10.0;
        model.pending_permissions.get_mut("req_a").unwrap().asked_at = 20.0;
        let asks = model.pending_asks();
        assert_eq!(asks.len(), 2);
        assert_eq!(
            asks.iter()
                .map(|ask| ask.request_id.as_str())
                .collect::<Vec<_>>(),
            vec!["req_b", "req_a"],
            "older request first so the counter stays stable"
        );
        assert_eq!(asks[0].session_id, "ses_b");
        assert_eq!(asks[1].session_id, "ses_a");

        assert_eq!(clamp_dock_index(5, 2), 1);
        assert_eq!(clamp_dock_index(1, 0), 0);
        assert_eq!(step_dock_index(1, 2, 1), 0, "wraps forward");
        assert_eq!(step_dock_index(0, 2, -1), 1, "wraps backward");
        assert_eq!(step_dock_index(0, 0, 1), 0);

        model.apply(BackendEvent::Live(LiveEvent::PermissionReplied {
            session_id: "ses_b".into(),
            request_id: "req_b".into(),
        }));
        assert_eq!(model.pending_asks().len(), 1);
        assert_eq!(model.pending_asks()[0].request_id, "req_a");
        model.apply(BackendEvent::Live(LiveEvent::PermissionReplied {
            session_id: "ses_a".into(),
            request_id: "req_a".into(),
        }));
        assert!(model.pending_asks().is_empty());
    }

    #[test]
    fn explicit_unread_flag_beats_viewed_timestamp_and_clears_on_open() {
        let mut model = model(vec![session(
            "ses_a",
            None,
            "proj",
            "/work",
            false,
            4.0,
            Some(4.0),
        )]);
        assert!(!model.is_unread(&model.sessions[0]));
        model.set_session_unread_local("ses_a", true);
        assert!(model.is_unread(&model.sessions[0]));
        assert!(model.workspace_store.is_marked_unread("ses_a"));
        activate(&mut model, "ses_a");
        assert!(!model.is_unread(&model.sessions[0]));
        assert!(!model.workspace_store.is_marked_unread("ses_a"));
    }

    #[test]
    fn usage_and_quota_events_update_model_views_only() {
        let mut model = AppModel::default();
        assert!(!model.usage.loaded);
        assert!(model.usage.rows.is_empty());
        assert!(!model.quota.loaded);

        let row = crate::usage::UsageRow {
            day: "2026-03-10".into(),
            server_key: "local".into(),
            project_key: "proj".into(),
            provider: "anthropic".into(),
            model: "claude".into(),
            variant: String::new(),
            sessions: 1,
            prompts: 2,
            steps: 3,
            input: 100,
            output: 20,
            reasoning: 0,
            cache_read: 50,
            cache_write: 0,
            cost: 0.25,
        };
        model.apply(BackendEvent::UsageLoaded {
            rows: vec![row.clone()],
            projects: 2,
            error: None,
        });
        assert!(model.usage.loaded);
        assert_eq!(model.usage.rows, vec![row]);
        assert_eq!(model.usage.projects, 2);
        assert!(model.usage.error.is_none());

        model.apply(BackendEvent::UsageLoaded {
            rows: Vec::new(),
            projects: 0,
            error: Some("store unreadable".into()),
        });
        assert!(model.usage.rows.is_empty());
        assert_eq!(model.usage.error.as_deref(), Some("store unreadable"));

        let snapshot = crate::quota::CachedQuota {
            provider: crate::quota::QuotaProvider::Claude,
            status: crate::quota::QuotaStatus::NoWindows,
            fetched_at_ms: 1_780_000_000_000,
        };
        model.apply(BackendEvent::QuotaLoaded {
            snapshots: vec![snapshot],
        });
        assert!(model.quota.loaded);
        assert_eq!(
            model
                .quota
                .snapshot(crate::quota::QuotaProvider::Claude)
                .map(|cached| cached.status.clone()),
            Some(crate::quota::QuotaStatus::NoWindows)
        );
        assert!(
            model
                .quota
                .snapshot(crate::quota::QuotaProvider::Codex)
                .is_none()
        );
    }
}
