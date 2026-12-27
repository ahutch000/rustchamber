use rchamber_api::PromptFile;
use rchamber_api::models::{
    FileDiff, FileEntry, McpServer, Model, ModelRef, PermissionRequest, Project, ServerInfo,
    Session, VcsInfo,
};
use serde_json::Value;

use crate::connections::{ConnectionDraft, SavedConnection};

#[derive(Clone, Debug)]
pub struct TrackedProject {
    pub directory: String,
    pub since: f64,
}

/// Pending per-project capability prompt shown in the UI modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityPrompt {
    pub extension_id: String,
    pub capability: String,
    /// Project display path (canonical directory).
    pub project: String,
    /// Grant scope key (full project id, or the directory until the app sends context).
    pub project_id: String,
    pub request_id: u64,
}

#[derive(Clone, Debug)]
pub enum Action {
    SetTrackedProjects(Vec<TrackedProject>),
    /// Active project directory/key used to resolve project-scoped extension grants.
    /// Legacy form: the value is used as both scope key and display path.
    SetActiveProject(Option<String>),
    /// Preferred form: full project id (e.g. `dir:<server>:<canonical>`) used
    /// as the grant scope key plus the canonical directory shown to the user.
    SetActiveProjectContext {
        id: Option<String>,
        directory: Option<String>,
    },
    /// Enable or pause backend audit logging.
    SetAuditEnabled(bool),
    /// Latest viewer selection snapshot (`ViewerSelection` JSON), or `None`
    /// when the selection was cleared.
    SetViewerSelection(Option<Value>),
    SelectSession(String),
    CreateSession {
        directory: String,
        prompt: Option<String>,
        files: Vec<PromptFile>,
        model: Option<ModelRef>,
        agent: Option<String>,
        allow_all: bool,
    },
    Send {
        session_id: String,
        text: String,
        files: Vec<PromptFile>,
        delivery: String,
    },
    RunShell {
        session_id: String,
        command: String,
    },
    BackgroundSession(String),
    LoadInbox(String),
    CancelInbox {
        session_id: String,
        inbox_id: String,
    },
    SetInboxDelivery {
        session_id: String,
        inbox_id: String,
        delivery: String,
    },
    ReorderInbox {
        session_id: String,
        inbox_ids: Vec<String>,
    },
    Interrupt(String),
    RenameSession {
        id: String,
        title: String,
    },
    DeleteSession(String),
    ArchiveSession {
        id: String,
        archived: bool,
    },
    SetSessionPinned {
        id: String,
        pinned: bool,
    },
    SetSessionWork {
        id: String,
        work: bool,
    },
    SetSessionPermissions {
        id: String,
        allow_all: bool,
    },
    MarkSessionViewed(String),
    MarkAllSessionsViewed(Vec<String>),
    MoveSession {
        id: String,
        directory: String,
    },
    ArchiveSessions {
        ids: Vec<String>,
        archived: bool,
    },
    DeleteSessions(Vec<String>),
    SwitchModel {
        session_id: String,
        model: ModelRef,
    },
    SwitchAgent {
        session_id: String,
        agent: String,
    },
    ReplyPermission {
        session_id: String,
        request_id: String,
        decision: String,
    },
    ReplyForm {
        session_id: String,
        form_id: String,
        answer: Value,
    },
    CancelForm {
        session_id: String,
        form_id: String,
    },
    SetWorkspace(String),
    LoadOlder(String),
    LoadSessionPreview(String),
    LoadDiff(String),
    LoadContextUsage(String),
    LoadDirectory(String),
    LoadFile(String),
    SearchFiles(String),
    ConnectServer {
        id: Option<String>,
    },
    SaveConnection {
        draft: ConnectionDraft,
    },
    DeleteConnection {
        id: String,
    },
    InstallExtension {
        path: String,
    },
    InstallExtensionUrl {
        url: String,
    },
    ApproveExtension {
        id: String,
        grants: Vec<String>,
    },
    /// Approve one requested capability for one project, or everywhere.
    ApproveExtensionCapability {
        extension_id: String,
        capability: String,
        project: String,
        global: bool,
    },
    /// Decline a capability prompt; the capability stays denied until asked again.
    DenyExtensionCapability {
        extension_id: String,
        capability: String,
        project: String,
    },
    /// Revoke a global (`project: None`) or project-scoped grant.
    RevokeExtensionGrant {
        extension_id: String,
        capability: String,
        project: Option<String>,
    },
    SetExtensionEnabled {
        id: String,
        enabled: bool,
    },
    RemoveExtension(String),
    ReloadExtension(String),
    ExtensionCall {
        id: String,
        call_id: String,
        method: String,
        args: Vec<Value>,
    },
    ExtensionMentions {
        query: String,
    },
    ExtensionBlock {
        name: String,
        args: Vec<String>,
    },
    ExtensionCommand {
        id: String,
        name: String,
        args: String,
    },
    ExtensionAction {
        id: String,
        action: String,
        item: Value,
    },
    ExtensionStatusRefresh,
    SetExtensionAppearance {
        theme: String,
        locale: String,
    },
    LoadExtensionStore {
        force: bool,
    },
    InstallStoreExtension {
        id: String,
    },
    UpdateStoreExtension {
        id: String,
    },
    Reconnect,
    Shutdown,
    GitRefresh {
        workspace: String,
        request_id: u64,
    },
    GitApplyHunk {
        workspace: String,
        request_id: u64,
        file: String,
        patch: String,
        reverse: bool,
    },
    GitApplyLines {
        workspace: String,
        request_id: u64,
        file: String,
        patch: String,
        reverse: bool,
    },
    GitApplyPatch {
        workspace: String,
        request_id: u64,
        file: String,
        patch: String,
        reverse: bool,
    },
    GitFileAction {
        workspace: String,
        request_id: u64,
        paths: Vec<String>,
        operation: GitFileOp,
    },
    GitBlob {
        workspace: String,
        request_id: u64,
        spec: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitFileOp {
    Stage,
    Unstage,
    Discard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitAppliedOp {
    Hunk { reverse: bool },
    Lines { reverse: bool },
    Patch { reverse: bool },
    File(GitFileOp),
}

#[derive(Clone, Debug)]
pub enum BackendEvent {
    Connection(Connection),
    Server(Box<ServerInfo>),
    Sessions(Vec<Session>),
    SessionUpsert(Box<Session>),
    SessionActivated(Box<Session>),
    SessionRemoved(String),
    Messages {
        session_id: String,
        messages: Vec<rchamber_api::models::Message>,
    },
    OlderMessages {
        session_id: String,
        messages: Vec<rchamber_api::models::Message>,
        next: Option<String>,
    },
    Live(LiveEvent),
    Models(Vec<Model>),
    Providers(Vec<rchamber_api::models::Provider>),
    Agents(Vec<rchamber_api::models::Agent>),
    Commands(Vec<rchamber_api::models::Command>),
    Projects {
        connection: Option<String>,
        projects: Vec<Project>,
    },
    SessionMetadataUpdated(Box<Session>),
    SessionViewed {
        id: String,
        idle: f64,
    },
    SessionPreview {
        id: String,
        text: String,
    },
    Permissions {
        session_id: String,
        requests: Vec<PermissionRequest>,
    },
    Forms {
        session_id: String,
        forms: Vec<rchamber_api::models::FormRequest>,
    },
    Diff {
        session_id: String,
        files: Vec<FileDiff>,
    },
    ContextUsage {
        session_id: String,
        usage: Option<Value>,
    },
    Vcs(Option<VcsInfo>),
    Files {
        path: String,
        entries: Vec<FileEntry>,
    },
    FileContents {
        path: String,
        bytes: Vec<u8>,
    },
    FileSearch {
        query: String,
        entries: Vec<FileEntry>,
    },
    Skills(Vec<rchamber_api::models::Skill>),
    Mcp(Vec<McpServer>),
    Snippets(Vec<crate::snippets::Snippet>),
    Toast {
        kind: ToastKind,
        message: String,
    },
    PromptQueued {
        session_id: String,
    },
    Inbox {
        session_id: String,
        items: Vec<serde_json::Value>,
    },
    WorkspaceChanged(String),
    Connections {
        connections: Vec<SavedConnection>,
        active: Option<String>,
    },
    Extensions(Vec<rchamber_ext::InstalledExtension>),
    ExtensionInstalled {
        extension_id: String,
    },
    ExtensionResult {
        call_id: String,
        extension_id: String,
        method: String,
        value: serde_json::Value,
    },
    ExtensionBlock {
        key: String,
        widgets: Vec<rchamber_ext::Widget>,
    },
    ExtensionMentions {
        extension_id: String,
        rows: Vec<crate::extensions::MentionRow>,
    },
    ExtensionError {
        call_id: String,
        extension_id: String,
        method: String,
        message: String,
    },
    ExtensionLog {
        extension_id: String,
        level: String,
        message: String,
    },
    ExtensionCompose {
        text: String,
        send: bool,
    },
    ExtensionAttach {
        provider_id: String,
        id: String,
        title: String,
        url: Option<String>,
    },
    ExtensionBadge {
        id: String,
        count: Option<i64>,
    },
    ExtensionOpenSession(String),
    ExtensionClipboard(String),
    ExtensionContextAttachment {
        text: String,
        name: Option<String>,
        description: Option<String>,
    },
    ExtensionOpenUrl(String),
    ExtensionStoreLoading,
    ExtensionStore {
        entries: Vec<rchamber_ext::StoreEntry>,
        index_url: String,
    },
    ExtensionStoreError {
        message: String,
    },
    ExtensionStoreBusy {
        id: String,
        busy: bool,
    },
    /// An extension needs a capability that is not covered by a global or
    /// active-project grant. The triggering call was denied until the user
    /// answers with ApproveExtensionCapability / DenyExtensionCapability.
    CapabilityRequest {
        extension_id: String,
        capability: String,
        /// Project display path (canonical directory) for the prompt UI.
        project: String,
        /// Grant scope key (full project id) that approvals/denials target.
        project_id: String,
        request_id: u64,
    },
    GitLoaded {
        workspace: String,
        request_id: u64,
        root: Option<String>,
        snapshot: Result<rchamber_git::GitSnapshot, String>,
    },
    GitApplied {
        workspace: String,
        request_id: u64,
        file: String,
        operation: GitAppliedOp,
        error: Option<String>,
        snapshot: Option<rchamber_git::GitSnapshot>,
    },
    GitBlobLoaded {
        workspace: String,
        request_id: u64,
        spec: String,
        result: Result<Vec<u8>, String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Ready,
    Reconnecting(String),
    Failed(String),
    Disconnected,
}

#[derive(Clone, Debug)]
pub enum LiveEvent {
    TransportConnected,
    TransportDisconnected(String),
    SessionsDirty,
    SessionRenamed {
        session_id: String,
        title: String,
    },
    SessionDeleted {
        session_id: String,
    },
    SessionViewed {
        session_id: String,
        idle: f64,
    },
    SessionPermissions {
        session_id: String,
        permissions: Value,
    },
    SessionModel {
        session_id: String,
        model: ModelRef,
    },
    SessionAgent {
        session_id: String,
        agent: String,
    },
    Execution {
        session_id: String,
        state: ExecutionState,
        error: Option<rchamber_api::models::StructuredError>,
    },
    StepStarted {
        session_id: String,
        message_id: String,
        agent: Option<String>,
        model: Option<ModelRef>,
    },
    StepEnded {
        session_id: String,
        message_id: String,
        cost: f64,
        tokens: Option<rchamber_api::models::TokenUsage>,
        finish: Option<String>,
    },
    StepFailed {
        session_id: String,
        message_id: String,
        error: Option<rchamber_api::models::StructuredError>,
    },
    TextDelta {
        session_id: String,
        message_id: String,
        ordinal: usize,
        delta: String,
    },
    TextEnded {
        session_id: String,
        message_id: String,
        ordinal: usize,
        text: String,
    },
    ReasoningDelta {
        session_id: String,
        message_id: String,
        ordinal: usize,
        delta: String,
    },
    ReasoningEnded {
        session_id: String,
        message_id: String,
        ordinal: usize,
        text: String,
    },
    ToolInputStarted {
        session_id: String,
        message_id: String,
        tool_id: String,
        name: String,
    },
    ToolInputDelta {
        session_id: String,
        message_id: String,
        tool_id: String,
        delta: String,
    },
    ToolInputEnded {
        session_id: String,
        message_id: String,
        tool_id: String,
        text: String,
    },
    ToolCalled {
        session_id: String,
        message_id: String,
        tool_id: String,
        name: String,
        input: serde_json::Value,
        executed: bool,
    },
    ToolProgress {
        session_id: String,
        message_id: String,
        tool_id: String,
        metadata: serde_json::Value,
    },
    ToolSuccess {
        session_id: String,
        message_id: String,
        tool_id: String,
        content: Vec<rchamber_api::models::ToolContent>,
        executed: bool,
    },
    ToolFailed {
        session_id: String,
        message_id: String,
        tool_id: String,
        error: Option<rchamber_api::models::StructuredError>,
        content: Vec<rchamber_api::models::ToolContent>,
    },
    PermissionAsked(PermissionRequest),
    PermissionReplied {
        session_id: String,
        request_id: String,
    },
    FormAsked(rchamber_api::models::FormRequest),
    FormReplied {
        session_id: String,
        form_id: String,
    },
    MessagesDirty {
        session_id: String,
    },
    InboxDelivered {
        session_id: String,
    },
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionState {
    Started,
    Succeeded,
    Failed,
    Interrupted,
}

#[derive(Clone, Debug, Default)]
pub struct LaunchConfig {
    pub workspace: Option<String>,
    pub endpoint: Option<String>,
    pub password: Option<String>,
    pub ssh: Option<String>,
    pub ssh_directory: Option<String>,
    pub audit_enabled: bool,
}
