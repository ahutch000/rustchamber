pub mod check;
pub mod link;
pub mod manifest;
pub mod openui;
pub mod registry;
pub mod runtime;
pub mod skill;
pub mod storage;
pub mod store;
pub mod watch;
pub mod widget;
pub mod worker;

pub use check::{CheckReport, check_package};
pub use link::{
    CONNECT_SCHEME, ConnectLink, InstallLink, MAX_CONNECT_LABEL_CHARS, MAX_CONNECT_LINK_BYTES,
    MAX_CONNECT_TOKEN_BYTES, MAX_CONNECT_URL_BYTES, parse_connect_link, parse_install_link,
    parse_session_link,
};
pub use manifest::{
    API_VERSION, ActionContribution, BlockContribution, CommandContribution, Contributes,
    FileEditorContribution, Integration, Manifest, ManifestError, Mentions, PanelContribution,
    Runtime, RuntimeKind, StatusSection, ToolRenderer, capability_label,
};
pub use openui::{ParseError, parse as parse_openui};
pub use registry::{
    InstallSource, InstalledExtension, Registry, RegistryError, default_root, expand_home,
};
pub use runtime::{
    HostBridge, HostCall, HostContext, HostEffect, LuaRuntime, RuntimeError, SessionContext,
};
pub use skill::{AUTHORING_SKILL, materialize_authoring_skill};
pub use storage::{ExtensionStorage, StorageError};
pub use store::{
    DEFAULT_KEY_ID, DEFAULT_STORE_URL, STORE_SCHEMA, StoreEntry, StoreError, StoreIndex,
    TRUSTED_KEYS, entry_signature_payload, sha256_hex, trusted_public_key, verify_entry,
    verify_index,
};
pub use watch::folder_fingerprint;
pub use widget::{
    BlockResponse, ButtonVariant, Cell, ChoiceOption, Direction, KeyValueItem, ListItem, Series,
    StepItem, StepStatus, TabItem, Tone, Widget,
};
pub use worker::{
    ProcessSpawn, WORKER_FLAG, WorkerEvent, WorkerHandle, WorkerRequest, serve_stdio,
    spawn_process, spawn_thread,
};
