//! Dirty working-tree guard for branch switches.

use std::path::Path;

use crate::{GitError, Status, checkout, checkout_new_branch_at};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchChoice {
    Cancel,
    CommitAndSwitch,
    StashAndSwitch,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirtySwitchPrompt {
    pub target: String,
    pub start_point: Option<String>,
    pub current_branch: Option<String>,
    pub file_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchPlan {
    Clean,
    Prompt(DirtySwitchPrompt),
}

/// Decides whether a switch can run immediately or needs the dirty-switch
/// modal naming the file count and target branch.
pub fn plan_switch(status: &Status, target: &str, start_point: Option<&str>) -> SwitchPlan {
    if status.is_clean() {
        SwitchPlan::Clean
    } else {
        SwitchPlan::Prompt(DirtySwitchPrompt {
            target: target.to_string(),
            start_point: start_point.map(str::to_string),
            current_branch: status.branch.clone(),
            file_count: status.files.len(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchOutcome {
    pub stashed: bool,
    pub committed: bool,
}

/// Applies a user choice from the dirty-switch modal. `Cancel` never touches
/// the working tree. `CommitAndSwitch` requires a non-empty commit message;
/// `StashAndSwitch` stashes tracked and untracked files before switching.
pub fn apply_switch(
    repo: &Path,
    plan: &DirtySwitchPrompt,
    choice: SwitchChoice,
    commit_message: &str,
) -> Result<SwitchOutcome, GitError> {
    match choice {
        SwitchChoice::Cancel => Ok(SwitchOutcome {
            stashed: false,
            committed: false,
        }),
        SwitchChoice::CommitAndSwitch => {
            let message = commit_message.trim();
            if message.is_empty() {
                return Err(GitError::Failed(
                    "Enter a commit message to commit and switch.".into(),
                ));
            }
            crate::commit_all(repo, message)?;
            finish_switch(repo, &plan.target, plan.start_point.as_deref())?;
            Ok(SwitchOutcome {
                stashed: false,
                committed: true,
            })
        }
        SwitchChoice::StashAndSwitch => {
            let message = if commit_message.trim().is_empty() {
                format!("WIP before switching to {}", plan.target)
            } else {
                commit_message.trim().to_string()
            };
            let stashed = crate::stash::push(repo, &message, true)?;
            if let Err(error) = finish_switch(repo, &plan.target, plan.start_point.as_deref()) {
                // Restore the working tree when the switch itself is rejected
                // (for example an invalid branch name) so nothing is lost.
                if stashed {
                    let _ = crate::stash::pop(repo, 0);
                }
                return Err(error);
            }
            Ok(SwitchOutcome {
                stashed,
                committed: false,
            })
        }
    }
}

fn finish_switch(repo: &Path, target: &str, start_point: Option<&str>) -> Result<(), GitError> {
    match start_point {
        Some(start) => checkout_new_branch_at(repo, target, Some(start)),
        None => checkout(repo, target),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileStatus;
    use std::process::Command;

    fn status(dirty: bool) -> Status {
        Status {
            branch: Some("main".into()),
            files: if dirty {
                vec![
                    FileStatus {
                        path: "a.txt".into(),
                        ..FileStatus::default()
                    },
                    FileStatus {
                        path: "b.txt".into(),
                        ..FileStatus::default()
                    },
                ]
            } else {
                Vec::new()
            },
            ..Status::default()
        }
    }

    fn git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "--quiet", "-b", "main"]);
        git(repo, &["config", "user.name", "Tester"]);
        git(repo, &["config", "user.email", "tester@example.com"]);
        std::fs::write(repo.join("base.txt"), "base\n").unwrap();
        git(repo, &["add", "."]);
        git(repo, &["commit", "-m", "base"]);
        git(repo, &["branch", "other"]);
        dir
    }

    #[test]
    fn state_machine_clean_switches_immediately() {
        assert_eq!(
            plan_switch(&status(false), "other", None),
            SwitchPlan::Clean
        );
    }

    #[test]
    fn state_machine_dirty_opens_prompt_with_count_and_target() {
        let SwitchPlan::Prompt(prompt) = plan_switch(&status(true), "other", None) else {
            panic!("expected prompt");
        };
        assert_eq!(prompt.file_count, 2);
        assert_eq!(prompt.target, "other");
        assert_eq!(prompt.current_branch.as_deref(), Some("main"));
        // Cancel leaves the state unchanged.
        let repo = repo();
        std::fs::write(repo.path().join("base.txt"), "dirty\n").unwrap();
        let outcome = apply_switch(repo.path(), &prompt, SwitchChoice::Cancel, "").unwrap();
        assert!(!outcome.stashed && !outcome.committed);
        assert_eq!(
            crate::status(repo.path()).unwrap().branch.as_deref(),
            Some("main")
        );
    }

    #[test]
    fn commit_and_switch_requires_message_and_switches() {
        let dir = repo();
        let repo = dir.path();
        std::fs::write(repo.join("base.txt"), "dirty\n").unwrap();
        let status = crate::status(repo).unwrap();
        let SwitchPlan::Prompt(prompt) = plan_switch(&status, "other", None) else {
            panic!("expected prompt");
        };
        assert!(apply_switch(repo, &prompt, SwitchChoice::CommitAndSwitch, "  ").is_err());
        assert_eq!(crate::status(repo).unwrap().branch.as_deref(), Some("main"));
        let outcome =
            apply_switch(repo, &prompt, SwitchChoice::CommitAndSwitch, "save work").unwrap();
        assert!(outcome.committed);
        let status = crate::status(repo).unwrap();
        assert_eq!(status.branch.as_deref(), Some("other"));
        assert!(status.is_clean());
    }

    #[test]
    fn stash_and_switch_preserves_changes_in_stash() {
        let dir = repo();
        let repo = dir.path();
        std::fs::write(repo.join("base.txt"), "dirty\n").unwrap();
        std::fs::write(repo.join("untracked.txt"), "new\n").unwrap();
        let status = crate::status(repo).unwrap();
        let SwitchPlan::Prompt(prompt) = plan_switch(&status, "other", None) else {
            panic!("expected prompt");
        };
        let outcome = apply_switch(repo, &prompt, SwitchChoice::StashAndSwitch, "").unwrap();
        assert!(outcome.stashed);
        let status = crate::status(repo).unwrap();
        assert_eq!(status.branch.as_deref(), Some("other"));
        assert!(status.is_clean());
        assert!(!repo.join("untracked.txt").exists());
        assert_eq!(crate::stash::list(repo).unwrap().len(), 1);
    }
}
