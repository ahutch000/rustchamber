pub mod client;
pub mod models;
pub mod probe;
pub mod process;
pub mod ssh;

pub use client::{
    ApiError, Client, ClientConfig, PromptFile, PromptFileSource, PromptMention, RawEvent,
    Subscription, SystemEvent,
};
pub use models::{SessionCursor, SessionPage};
pub use probe::{ProbeStatus, probe};
pub use process::{LaunchOptions, ServerHandle, launch};
pub use ssh::{SshError, SshLaunchOptions, SshTarget, parse_target};

pub const MAX_PAGE: u32 = 100;
