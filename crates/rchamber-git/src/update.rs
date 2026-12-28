//! Update the current branch from another branch, with auto-stash and
//! optional stash restore after success.

use std::path::Path;

use crate::state::{RepoOperation, detect};
use crate::{GitError, MutationOutcome, merge_branch, rebase_onto, stash};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateMode {
    Merge,
    Rebase,
}

impl UpdateMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateOutcome {
    Completed { stashed: bool, restored: bool },
    Conflict { operation: RepoOperation },
    StashRestoreFailed { stashed: bool, error: String },
}

/// Runs an update of the checked-out branch from `source`. Dirty changes are
/// stashed first (including untracked files) and restored after a successful
/// update when `restore_stash` is set. Conflicts leave the operation in
/// progress for the conflict workbench.
pub fn update_branch_from(
    repo: &Path,
    source: &str,
    mode: UpdateMode,
    restore_stash: bool,
) -> Result<UpdateOutcome, GitError> {
    let source = source.trim();
    if source.is_empty() {
        return Err(GitError::Failed("Choose a source branch.".into()));
    }
    let status = crate::status(repo)?;
    if detect(repo)?.operation.is_some() {
        return Err(GitError::Failed(
            "Finish or abort the current operation first.".into(),
        ));
    }
    if status.branch.as_deref() == Some(source) {
        return Err(GitError::Failed(
            "Choose a branch other than the current branch.".into(),
        ));
    }
    let dirty = !status.is_clean();
    let mut stashed = false;
    if dirty {
        stashed = stash::push(
            repo,
            &format!("RustChamber: auto-stash before updating from {source}"),
            true,
        )?;
    }
    let outcome = match mode {
        UpdateMode::Merge => merge_branch(repo, source),
        UpdateMode::Rebase => rebase_onto(repo, source),
    };
    match outcome {
        Ok(MutationOutcome::Completed) => {}
        Ok(MutationOutcome::Conflict) => {
            let state = detect(repo)?;
            return Ok(UpdateOutcome::Conflict {
                operation: state.operation.unwrap_or(RepoOperation::Merge),
            });
        }
        Err(error) => {
            if stashed {
                let _ = stash::pop(repo, 0);
            }
            return Err(error);
        }
    }
    if stashed && restore_stash {
        match stash::pop(repo, 0) {
            Ok(()) => Ok(UpdateOutcome::Completed {
                stashed,
                restored: true,
            }),
            Err(error) => Ok(UpdateOutcome::StashRestoreFailed {
                stashed,
                error: error.to_string(),
            }),
        }
    } else {
        Ok(UpdateOutcome::Completed {
            stashed,
            restored: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    fn git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn repo_with_branches() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();
        git(&repo, &["init", "--quiet", "-b", "main"]);
        git(&repo, &["config", "user.name", "Tester"]);
        git(&repo, &["config", "user.email", "tester@example.com"]);
        std::fs::write(repo.join("shared.txt"), "base\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        git(&repo, &["checkout", "-b", "feature"]);
        std::fs::write(repo.join("feature.txt"), "feature\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "feature"]);
        git(&repo, &["checkout", "main"]);
        std::fs::write(repo.join("main.txt"), "main\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "main update"]);
        git(&repo, &["checkout", "feature"]);
        (dir, repo)
    }

    #[test]
    fn merge_update_auto_stashes_and_restores_dirty_changes() {
        let (_dir, repo) = repo_with_branches();
        std::fs::write(repo.join("feature.txt"), "dirty edit\n").unwrap();
        let outcome = update_branch_from(&repo, "main", UpdateMode::Merge, true).unwrap();
        assert_eq!(
            outcome,
            UpdateOutcome::Completed {
                stashed: true,
                restored: true
            }
        );
        assert!(repo.join("main.txt").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("feature.txt"))
                .unwrap()
                .trim(),
            "dirty edit"
        );
        assert!(stash::list(&repo).unwrap().is_empty());
    }

    #[test]
    fn merge_update_can_keep_changes_in_stash_when_restore_is_off() {
        let (_dir, repo) = repo_with_branches();
        std::fs::write(repo.join("feature.txt"), "dirty edit\n").unwrap();
        let outcome = update_branch_from(&repo, "main", UpdateMode::Merge, false).unwrap();
        assert_eq!(
            outcome,
            UpdateOutcome::Completed {
                stashed: true,
                restored: false
            }
        );
        assert_eq!(stash::list(&repo).unwrap().len(), 1);
        assert_eq!(
            std::fs::read_to_string(repo.join("feature.txt"))
                .unwrap()
                .trim(),
            "feature"
        );
    }

    #[test]
    fn rebase_update_completes_cleanly() {
        let (_dir, repo) = repo_with_branches();
        let outcome = update_branch_from(&repo, "main", UpdateMode::Rebase, true).unwrap();
        assert_eq!(
            outcome,
            UpdateOutcome::Completed {
                stashed: false,
                restored: false
            }
        );
        assert!(repo.join("main.txt").exists());
        assert!(repo.join("feature.txt").exists());
    }

    #[test]
    fn update_conflict_leaves_operation_for_workbench() {
        let (dir, _) = repo_with_branches();
        let repo = dir.path();
        git(repo, &["checkout", "main"]);
        std::fs::write(repo.join("shared.txt"), "main edit\n").unwrap();
        git(repo, &["commit", "-am", "main edit"]);
        git(repo, &["checkout", "feature"]);
        std::fs::write(repo.join("shared.txt"), "feature edit\n").unwrap();
        git(repo, &["commit", "-am", "feature edit"]);
        std::fs::write(repo.join("feature.txt"), "dirty\n").unwrap();
        let outcome = update_branch_from(repo, "main", UpdateMode::Merge, true).unwrap();
        assert_eq!(
            outcome,
            UpdateOutcome::Conflict {
                operation: RepoOperation::Merge
            }
        );
        let state = detect(repo).unwrap();
        assert_eq!(state.operation, Some(RepoOperation::Merge));
        assert_eq!(state.conflicted, vec!["shared.txt".to_string()]);
        // The auto-stash is still available while the operation is unresolved.
        assert_eq!(stash::list(repo).unwrap().len(), 1);
    }
}
