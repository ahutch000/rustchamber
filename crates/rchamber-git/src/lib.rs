pub mod identity;
pub mod journal;
pub mod native;
pub mod patch;
pub mod repo;
pub mod stash;
pub mod state;
pub mod switch;
pub mod update;
pub mod worktree;
pub use identity::*;
pub use journal::*;
pub use native::*;
pub use patch::*;
pub use repo::*;
pub use stash::{StashEntry, parse_numstat_file_count, parse_stash_list};
pub use state::*;
pub use switch::*;
pub use update::{UpdateMode, UpdateOutcome, update_branch_from};
pub use worktree::*;

#[cfg(test)]
mod native_tests;
