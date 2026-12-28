use rchamber_api::ProbeStatus;
use rchamber_api::PromptFile;
use rchamber_api::models::{
    FileDiff, FileEntry, McpServer, Model, ModelRef, PermissionRequest, Project, ServerInfo,
    Session, VcsInfo,
};
use serde_json::Value;

use crate::connections::{ConnectionDraft, ConnectionKind, SavedConnection};
use crate::files::{ContentHit, FileTreeOp};
use crate::search::{SearchHit, SearchIndexStatus, SearchScope};

/// What a boot resolution is trying to connect to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootTarget {
    /// The managed local OpenCode server started by RustChamber.
    Local,
    /// A saved connection id in `connections.json`.
    Connection(String),
}

/// Result of checking for the local OpenCode CLI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CliStatus {
    #[default]
    Missing,
    Found {
        path: String,
        version: String,
    },
    Unsupported {
        path: String,
        version: String,
        major: u64,
    },
    NotRunnable {
        path: String,
        reason: String,
    },
}

/// Identity of a saved connection used by the boot outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootConnection {
    pub id: String,
    pub name: String,
    pub kind: ConnectionKind,
    pub endpoint: Option<String>,
    pub ssh: Option<String>,
}

/// Typed result of one boot attempt. Computed in the backend actor; the UI
/// never performs network or process I/O to derive it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootOutcome {
    pub target: BootTarget,
    pub connection: Option<BootConnection>,
    /// The requested saved connection no longer exists in the store.
    pub missing: bool,
    pub status: ProbeStatus,
    pub cli: CliStatus,
    pub server_version: Option<String>,
}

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
        /// Optional reason passed to the agent when denying a request.
        message: Option<String>,
    },
    /// Create a child session from this session's history before `before`.
    ForkSession {
        session_id: String,
        before: String,
    },
    /// Revert the conversation to before `message_id`, optionally reverting
    /// file changes captured at that boundary.
    RevertSession {
        session_id: String,
        message_id: String,
        files: bool,
    },
    /// Undo a staged revert by clearing the session's revert boundary.
    ClearRevert {
        session_id: String,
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
    /// Save or update a connection draft, make it active, and resolve boot.
    ConnectDraft {
        draft: ConnectionDraft,
    },
    DeleteConnection {
        id: String,
    },
    /// Re-probe, re-launch, or reconnect the given target and emit a fresh
    /// [`BackendEvent::BootOutcome`].
    ResolveBoot {
        target: BootTarget,
    },
    /// Probe a connection draft without saving it.
    ProbeConnection {
        draft: ConnectionDraft,
        request_id: u64,
    },
    /// Validate a user-picked OpenCode binary (`--version` major 2).
    ValidateBinary {
        path: String,
        request_id: u64,
    },
    /// Use (or clear) a custom local OpenCode binary and reconnect.
    SetOpencodeBinary {
        path: Option<String>,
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
    /// Query the local message index.
    SearchMessages {
        query: String,
        scope: SearchScope,
        request_id: u64,
    },
    /// Refresh the indexing status shown in Settings.
    RefreshSearchStatus,
    /// Clear the message index and index every known session again.
    ReindexSearch,
    /// Remove all indexed sessions and messages.
    ClearSearchIndex,
    /// Bounded local content search for the palette `#` mode.
    SearchFileContents {
        root: String,
        query: String,
        include_hidden: bool,
        include_ignored: bool,
        request_id: u64,
    },
    /// One local file-tree mutation (create, rename, delete).
    FileTreeOp {
        workspace: String,
        op: FileTreeOp,
        request_id: u64,
    },
    /// Read-only comparison of `HEAD` against a base branch (`base...HEAD`).
    /// `base: None` auto-detects the upstream merge-base and lists local
    /// branches so the UI can offer a picker when no upstream exists.
    GitBranchDiff {
        workspace: String,
        request_id: u64,
        base: Option<String>,
    },
    /// Draft a commit message from the staged diff only. Runs one explicit
    /// one-shot model request; never called automatically.
    DraftCommitMessage {
        workspace: String,
        request_id: u64,
        model: Option<ModelRef>,
    },
    /// Verify a stored GitHub token by reading the authenticated user.
    GitHubTestConnection {
        request_id: u64,
    },
    /// Look up the pull request for `branch` plus checks and review comments.
    GitHubRefreshPr {
        workspace: String,
        request_id: u64,
        branch: String,
    },
    /// Create a pull request for `branch`. When `push_first` is set the
    /// branch is pushed first and that push is journaled like any other
    /// network operation.
    GitHubCreatePr {
        workspace: String,
        request_id: u64,
        branch: String,
        title: String,
        body: String,
        base: String,
        draft: bool,
        push_first: bool,
    },
    /// List a local repository's worktree checkouts and local branches.
    WorktreeList {
        repo: String,
        request_id: u64,
    },
    /// Validate and create a worktree from a branch. `move_from` names the
    /// source directory whose tree must be clean before moving a session.
    WorktreeCreate {
        repo: String,
        name: String,
        root: Option<String>,
        branch: String,
        existing_branch: bool,
        base: Option<String>,
        move_from: Option<String>,
        request_id: u64,
    },
    /// Remove a worktree checkout; dirty checkouts require `force`.
    WorktreeArchive {
        repo: String,
        path: String,
        force: bool,
        request_id: u64,
    },
    /// Recreate an archived worktree from its branch or saved commit.
    WorktreeRestore {
        repo: String,
        path: String,
        branch: String,
        head_sha: Option<String>,
        request_id: u64,
    },
    /// Check cleanliness and branch of a checkout before moving a session.
    WorktreeCheck {
        path: String,
        request_id: u64,
    },
    /// Append an audit record for a setup/teardown command (flags redacted).
    WorktreeCommandAudit {
        project: String,
        worktree: String,
        phase: String,
        command: String,
        outcome: String,
    },
    /// Create one session per target model and send one prompt to each.
    LaunchMultiRun {
        group_id: String,
        group_title: String,
        shared_directory: String,
        worktree_mode: bool,
        repo: String,
        worktree_root: Option<String>,
        base: Option<String>,
        runs: Vec<MultiRunTarget>,
    },
    /// Stop launching the remaining runs of a group.
    CancelMultiRun {
        group_id: String,
    },
    /// Merge the selected final answers with one explicit judge request.
    FuseRuns {
        request_id: u64,
        group_id: String,
        group_title: String,
        judge: ModelRef,
        directory: String,
        answers: Vec<crate::multirun::FusedAnswer>,
    },
    /// Abandon a fusion request; no fused session is created afterwards.
    CancelFuse {
        request_id: u64,
    },
    /// Read the last assistant answer of a session (final text only) so run
    /// cards can show it and explicit fusion can use it.
    LoadSessionAnswer {
        session_id: String,
    },
    /// Read one cached walkthrough for a target/model/language/content key.
    WalkthroughLookup {
        workspace: String,
        request_id: u64,
        target: String,
        model: ModelRef,
        language: String,
        content_hash: String,
    },
    /// Generate a walkthrough with one explicit model call.
    WalkthroughGenerate {
        workspace: String,
        request_id: u64,
        source: crate::walkthrough::WalkthroughSource,
        model: ModelRef,
        language: String,
    },
    /// Stop waiting for an in-flight walkthrough generation.
    WalkthroughCancel {
        request_id: u64,
    },
    /// Create or update a scheduled task.
    SaveScheduledTask {
        task: Box<crate::scheduled::ScheduledTask>,
    },
    DeleteScheduledTask {
        id: String,
    },
    SetScheduledTaskEnabled {
        id: String,
        enabled: bool,
    },
    /// Run a task immediately (does not consume its next scheduled slot).
    RunScheduledTaskNow {
        id: String,
    },
    /// Remove a queued run for a task if its inbox item is still waiting.
    CancelScheduledTaskQueued {
        id: String,
    },
    /// Approve one loop file at an exact content hash.
    ApproveLoop {
        path: String,
        sha256: String,
    },
    /// Arm a session goal (evaluator continuation loop).
    SetGoal {
        session_id: String,
        objective: String,
        token_budget: Option<u64>,
        eval_model: Option<ModelRef>,
        arm_with_next_message: bool,
    },
    GoalCommand {
        session_id: String,
        command: crate::goals::GoalCommand,
    },
    /// Update helper model settings used for evaluator calls.
    SetHelperSettings {
        housekeeping_model: Option<ModelRef>,
        worktree_root: Option<String>,
    },
    /// Read the local usage roll-up (`usage.sqlite`) and emit `UsageLoaded`.
    UsageLoad,
    /// Clear the local usage roll-up and re-sync known sessions.
    UsageReset,
    /// Schedule a usage sync pass for every known session and reload the roll-up.
    UsageSyncNow,
    /// Read the cached provider quota snapshots without touching the network.
    QuotaLoad,
    /// Fetch quota windows for the listed providers (the ones enabled in
    /// Settings). Only these providers' endpoints are contacted.
    QuotaRefresh {
        providers: Vec<String>,
    },
    /// Install (or replace) a curated remote MCP server in the local OpenCode
    /// config after the user confirmed the consent sheet. Only allowed while
    /// the managed local server is active; project-scope writes require a
    /// current trusted snapshot of the project config.
    InstallMcpServer {
        request_id: u64,
        scope: crate::opencode_config::ConfigScope,
        entry_id: String,
    },
    /// Remove an exact `mcp.<id>` entry from the local OpenCode config after
    /// the user confirmed the removal sheet. Project-scope writes require trust.
    UninstallMcpServer {
        request_id: u64,
        scope: crate::opencode_config::ConfigScope,
        id: String,
    },
    /// Restore a backup of the local OpenCode config by plain backup file name.
    RestoreMcpConfigBackup {
        request_id: u64,
        scope: crate::opencode_config::ConfigScope,
        backup: String,
    },
    /// Record the user's trust decision for the current snapshot of a project's
    /// local OpenCode config. `directory` is the canonical project folder.
    SetProjectConfigTrust {
        directory: String,
        trusted: bool,
        request_id: u64,
    },
    /// Forget a stored project config trust decision.
    RevokeProjectConfigTrust {
        directory: String,
        request_id: u64,
    },
    /// Re-evaluate the active local project's OpenCode config against the
    /// trust store and emit a fresh `ProjectTrust` snapshot (read-only).
    RefreshProjectTrust,
}

/// UI-safe summary of an applied OpenCode config edit. Never carries config
/// values or secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConfigOutcomeView {
    pub path: String,
    pub key: String,
    pub keys: Vec<String>,
    pub operation: String,
    pub before_existed: bool,
    pub backup: Option<String>,
}

impl From<&crate::opencode_config::ConfigEditOutcome> for McpConfigOutcomeView {
    fn from(outcome: &crate::opencode_config::ConfigEditOutcome) -> Self {
        Self {
            path: outcome.path.to_string_lossy().into_owned(),
            key: outcome.key.clone(),
            keys: outcome.keys.clone(),
            operation: outcome.operation.label().to_string(),
            before_existed: outcome.existed_before,
            backup: outcome
                .backup
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
        }
    }
}

/// One model selected in the parallel launch dialog.
#[derive(Clone, Debug)]
pub struct MultiRunTarget {
    pub model: ModelRef,
    /// Model key (`provider/id`) recorded in session metadata.
    pub model_key: String,
    /// Prompt sent to this run (shared prompt or this run's variant).
    pub prompt: String,
    /// Prompt variant index (0 = shared prompt).
    pub variant: usize,
    pub agent: Option<String>,
    /// Worktree folder/branch names used when each run gets its own worktree.
    pub worktree_name: Option<String>,
    pub worktree_branch: Option<String>,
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
    BootOutcome(Box<BootOutcome>),
    ProbeResult {
        request_id: u64,
        status: ProbeStatus,
    },
    BinaryValidated {
        request_id: u64,
        path: String,
        result: Result<String, String>,
    },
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
    SearchResults {
        request_id: u64,
        query: String,
        scope: SearchScope,
        hits: Vec<SearchHit>,
    },
    SearchStatus(SearchIndexStatus),
    FileContentSearch {
        request_id: u64,
        query: String,
        hits: Vec<ContentHit>,
        done: bool,
        truncated: bool,
        error: Option<String>,
    },
    FileTreeApplied {
        workspace: String,
        request_id: u64,
        message: String,
        path: Option<String>,
        removed_prefix: Option<String>,
        renamed_from: Option<String>,
        refresh: Vec<String>,
        error: Option<String>,
    },
    GitBranchLoaded {
        workspace: String,
        request_id: u64,
        upstream: Option<String>,
        merge_base: Option<String>,
        branches: Vec<String>,
        /// Base revision the diff was computed against (`None` when waiting
        /// for the user to pick one).
        base: Option<String>,
        /// Human label for the base ("origin/main" or the picked branch).
        label: Option<String>,
        files: Vec<rchamber_git::NativeFileDiff>,
        truncated: bool,
        error: Option<String>,
    },
    CommitMessageDrafted {
        workspace: String,
        request_id: u64,
        result: Result<crate::commit_message::CommitDraft, String>,
        model: Option<ModelRef>,
        /// The staged diff exceeded the 32 KiB bound and was truncated.
        truncated: bool,
    },
    GitHubConnectionTested {
        request_id: u64,
        result: Result<String, String>,
    },
    GitHubPrLoaded {
        workspace: String,
        request_id: u64,
        branch: String,
        result: Result<Option<crate::github::PullStatus>, String>,
        checked_at_ms: i64,
    },
    GitHubPrCreated {
        workspace: String,
        request_id: u64,
        branch: String,
        result: Result<crate::github::PullStatus, String>,
    },
    WorktreesLoaded {
        repo: String,
        request_id: u64,
        result: Result<crate::worktree::WorktreeListing, String>,
    },
    WorktreeCreated {
        request_id: u64,
        repo: String,
        result: Result<crate::worktree::WorktreeCreatedInfo, String>,
    },
    WorktreeArchived {
        request_id: u64,
        repo: String,
        path: String,
        result: Result<crate::worktree::WorktreeArchiveInfo, String>,
    },
    WorktreeRestored {
        request_id: u64,
        repo: String,
        path: String,
        result: Result<crate::worktree::WorktreeCreatedInfo, String>,
    },
    WorktreeChecked {
        request_id: u64,
        path: String,
        result: Result<crate::worktree::WorktreeCheckInfo, String>,
    },
    /// A parallel run group finished launching (or was cancelled).
    MultiRunLaunchDone {
        group_id: String,
        cancelled: bool,
        launched: usize,
        total: usize,
        sessions: Vec<String>,
        errors: Vec<String>,
    },
    RunsFuseStarted {
        request_id: u64,
        group_id: String,
        judge: String,
    },
    /// Result of an explicit fusion request. `cancelled` with no session and
    /// no error means the user cancelled before the result arrived.
    RunsFused {
        request_id: u64,
        group_id: String,
        cancelled: bool,
        session: Option<Box<Session>>,
        error: Option<String>,
        judge: String,
        cost_note: String,
    },
    /// Final assistant text of a session requested via `LoadSessionAnswer`.
    SessionAnswerLoaded {
        session_id: String,
        text: Option<String>,
        error: Option<String>,
    },
    WalkthroughLoaded {
        workspace: String,
        request_id: u64,
        result:
            Result<crate::walkthrough::WalkthroughPayload, crate::walkthrough::WalkthroughError>,
    },
    /// Full scheduled-task state after any change or scheduler tick.
    ScheduledTasks {
        tasks: Vec<crate::scheduled::ScheduledTask>,
        runs: Vec<crate::scheduled::ScheduledRun>,
        loops: Vec<crate::scheduled::LoopApproval>,
        leader: bool,
    },
    /// Full goal map after any change.
    Goals(std::collections::BTreeMap<String, crate::goals::Goal>),
    /// Full usage roll-up read from the local store.
    UsageLoaded {
        rows: Vec<crate::usage::UsageRow>,
        projects: usize,
        error: Option<String>,
    },
    /// Cached quota snapshots (last-known values), keyed by provider id.
    QuotaLoaded {
        snapshots: Vec<crate::quota::CachedQuota>,
    },
    /// Project OpenCode config trust snapshot: the active local project's
    /// status (for the trust prompt) plus every stored decision (for Settings
    /// → Trust). Remote/SSH targets emit `active: None` without reading files.
    ProjectTrust {
        active: Option<crate::state::ActiveProjectConfigTrust>,
        entries: Vec<crate::state::ProjectTrustEntry>,
    },
    /// Result of a confirmed MCP config install/uninstall/backup restore.
    McpConfigResult {
        request_id: u64,
        operation: String,
        entry_id: String,
        label: String,
        scope: crate::opencode_config::ConfigScope,
        result: Result<McpConfigOutcomeView, String>,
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
    pub opencode_binary: Option<String>,
    pub audit_enabled: bool,
    /// Small model used for evaluator and walkthrough-style helper calls.
    pub housekeeping_model: Option<ModelRef>,
    /// Optional root for per-run worktrees.
    pub worktree_root: Option<String>,
}
