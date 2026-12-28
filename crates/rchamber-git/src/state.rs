//! Detection and resolution helpers for in-progress Git operations
//! (merge, rebase, cherry-pick, revert) and conflicted files.

use std::path::{Path, PathBuf};

use crate::GitError;
use crate::repo::{run, run_capture};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoOperation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl RepoOperation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Merge => "Merge in progress",
            Self::Rebase => "Rebase in progress",
            Self::CherryPick => "Cherry-pick in progress",
            Self::Revert => "Revert in progress",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OperationState {
    pub operation: Option<RepoOperation>,
    pub conflicted: Vec<String>,
}

impl OperationState {
    pub fn in_progress(&self) -> bool {
        self.operation.is_some()
    }

    pub fn has_conflicts(&self) -> bool {
        !self.conflicted.is_empty()
    }

    pub fn banner(&self) -> Option<String> {
        match (self.operation, self.conflicted.len()) {
            (Some(operation), 1) => Some(format!("{} · 1 conflicted file", operation.title())),
            (Some(operation), count) if count > 1 => {
                Some(format!("{} · {count} conflicted files", operation.title()))
            }
            (Some(operation), _) => Some(format!("{} · all conflicts resolved", operation.title())),
            (None, 1) => Some("1 conflicted file".to_string()),
            (None, count) if count > 1 => Some(format!("{count} conflicted files")),
            (None, _) => None,
        }
    }
}

fn git_dir(repo: &Path) -> Result<PathBuf, GitError> {
    let output = run(repo, &["rev-parse", "--git-dir"])?;
    let raw = output.trim();
    if raw.is_empty() {
        return Err(GitError::Failed(
            "could not locate the Git directory".into(),
        ));
    }
    let path = PathBuf::from(raw);
    let resolved = if path.is_absolute() {
        path
    } else {
        repo.join(path)
    };
    Ok(resolved)
}

pub fn detect(repo: &Path) -> Result<OperationState, GitError> {
    let dir = git_dir(repo)?;
    let operation = if dir.join("rebase-merge").is_dir() || dir.join("rebase-apply").is_dir() {
        Some(RepoOperation::Rebase)
    } else if dir.join("CHERRY_PICK_HEAD").exists() {
        Some(RepoOperation::CherryPick)
    } else if dir.join("REVERT_HEAD").exists() {
        Some(RepoOperation::Revert)
    } else if dir.join("MERGE_HEAD").exists() {
        Some(RepoOperation::Merge)
    } else {
        None
    };
    let output = run(
        repo,
        &["diff", "--name-only", "--diff-filter=U", "--no-color"],
    )
    .unwrap_or_default();
    let mut conflicted: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    conflicted.sort();
    conflicted.dedup();
    Ok(OperationState {
        operation,
        conflicted,
    })
}

/// Continue is only enabled once every conflict is resolved (zero unmerged).
pub fn can_continue(state: &OperationState) -> bool {
    state.operation.is_some() && state.conflicted.is_empty()
}

pub fn continue_operation(repo: &Path, operation: RepoOperation) -> Result<(), GitError> {
    if !detect(repo)?.conflicted.is_empty() {
        return Err(GitError::Failed(
            "Resolve and stage every conflicted file before continuing.".into(),
        ));
    }
    let args: &[&str] = match operation {
        RepoOperation::Merge => &["-c", "core.editor=true", "merge", "--continue"],
        RepoOperation::Rebase => &["-c", "core.editor=true", "rebase", "--continue"],
        RepoOperation::CherryPick => &["-c", "core.editor=true", "cherry-pick", "--continue"],
        RepoOperation::Revert => &["-c", "core.editor=true", "revert", "--continue"],
    };
    run(repo, args).map(|_| ())
}

pub fn abort_operation(repo: &Path, operation: RepoOperation) -> Result<(), GitError> {
    let args: &[&str] = match operation {
        RepoOperation::Merge => &["merge", "--abort"],
        RepoOperation::Rebase => &["rebase", "--abort"],
        RepoOperation::CherryPick => &["cherry-pick", "--abort"],
        RepoOperation::Revert => &["revert", "--abort"],
    };
    run(repo, args).map(|_| ())
}

/// Extracts conflict hunks (from `<<<<<<<` through `>>>>>>>`) from a file that
/// contains inline conflict markers.
pub fn extract_conflict_hunks(content: &str) -> Vec<String> {
    let mut hunks = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in content.lines() {
        if line.starts_with("<<<<<<<") {
            if let Some(existing) = current.take() {
                hunks.push(existing.join("\n"));
            }
            current = Some(vec![line]);
        } else if let Some(buffer) = current.as_mut() {
            buffer.push(line);
            if line.starts_with(">>>>>>>")
                && let Some(done) = current.take()
            {
                hunks.push(done.join("\n"));
            }
        }
    }
    if let Some(open) = current {
        hunks.push(open.join("\n"));
    }
    hunks
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictFile {
    pub path: String,
    pub hunks: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictReport {
    pub operation: Option<RepoOperation>,
    pub files: Vec<ConflictFile>,
    pub text: String,
    pub truncated: bool,
}

pub const CONFLICT_CONTEXT_LIMIT: usize = 48 * 1024;

fn truncate_bytes(text: &mut String, limit: usize) -> bool {
    if text.len() <= limit {
        return false;
    }
    let mut boundary = limit;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    text.truncate(boundary);
    true
}

/// Patch or inline conflict markers for one conflicted file, bounded.
pub fn conflict_patch(repo: &Path, path: &str, max_bytes: usize) -> Result<String, GitError> {
    let path = crate::native::resolve_repo_path(repo, path)?;
    let captured = run_capture(
        repo,
        &["diff", "--no-color", "--no-ext-diff", "--", &path],
        None,
        max_bytes.max(1024),
    )?;
    let mut text = String::from_utf8_lossy(&captured.stdout).to_string();
    if text.trim().is_empty() {
        let file = repo.join(&path);
        if let Ok(content) = std::fs::read_to_string(&file) {
            let hunks = extract_conflict_hunks(&content);
            text = if hunks.is_empty() {
                content
            } else {
                hunks.join("\n\n")
            };
        }
    }
    let truncated = captured.truncated || truncate_bytes(&mut text, max_bytes.max(1024));
    let _ = truncated;
    Ok(text)
}

/// Builds the bounded attachment text used by "Resolve with AI": conflicted
/// paths plus their conflict hunks, capped at 48 KiB.
pub fn conflict_report(repo: &Path, max_bytes: usize) -> Result<ConflictReport, GitError> {
    let state = detect(repo)?;
    let mut text = String::new();
    let header = match state.operation {
        Some(operation) => format!(
            "Git conflicts · {} in progress · {} conflicted file(s)\n",
            operation.label(),
            state.conflicted.len()
        ),
        None => format!(
            "Git conflicts · {} conflicted file(s)\n",
            state.conflicted.len()
        ),
    };
    text.push_str(&header);
    if state.conflicted.is_empty() {
        return Ok(ConflictReport {
            operation: state.operation,
            files: Vec::new(),
            text,
            truncated: false,
        });
    }
    let mut files = Vec::new();
    let mut truncated = false;
    for (index, path) in state.conflicted.iter().enumerate() {
        if text.len() >= max_bytes {
            truncated = true;
            break;
        }
        let patch = conflict_patch(repo, path, max_bytes.min(16 * 1024)).unwrap_or_default();
        let mut section = format!("\n--- {} ---\n", path);
        if !patch.trim().is_empty() {
            section.push_str(patch.trim_end());
            section.push('\n');
        }
        let remaining = max_bytes.saturating_sub(text.len());
        if section.len() > remaining {
            let mut clipped = section;
            truncate_bytes(&mut clipped, remaining);
            text.push_str(&clipped);
            truncated = true;
            if index + 1 < state.conflicted.len() {
                text.push_str("\n[conflict context truncated at 48 KiB]\n");
            }
            break;
        }
        text.push_str(&section);
        files.push(ConflictFile {
            path: path.clone(),
            hunks: patch,
        });
    }
    if truncated && !text.contains("[conflict context truncated") {
        let notice = "\n[conflict context truncated at 48 KiB]\n";
        let remaining = max_bytes.saturating_sub(text.len());
        let mut clipped = notice.to_string();
        truncate_bytes(&mut clipped, remaining);
        text.push_str(&clipped);
    }
    Ok(ConflictReport {
        operation: state.operation,
        files,
        text,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn repo_with_conflict() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "--quiet", "-b", "main"]);
        git(repo, &["config", "user.name", "Tester"]);
        git(repo, &["config", "user.email", "tester@example.com"]);
        std::fs::write(repo.join("file.txt"), "base\n").unwrap();
        git(repo, &["add", "file.txt"]);
        git(repo, &["commit", "-m", "base"]);
        git(repo, &["checkout", "-b", "feature"]);
        std::fs::write(repo.join("file.txt"), "feature\n").unwrap();
        git(repo, &["commit", "-am", "feature"]);
        git(repo, &["checkout", "main"]);
        std::fs::write(repo.join("file.txt"), "main\n").unwrap();
        git(repo, &["commit", "-am", "main"]);
        dir
    }

    #[test]
    fn detects_merge_conflict_continue_and_abort() {
        let dir = repo_with_conflict();
        let repo = dir.path();
        let outcome = crate::merge_branch(repo, "feature").unwrap();
        assert_eq!(outcome, crate::MutationOutcome::Conflict);
        let state = detect(repo).unwrap();
        assert_eq!(state.operation, Some(RepoOperation::Merge));
        assert_eq!(state.conflicted, vec!["file.txt".to_string()]);
        assert!(!can_continue(&state));
        assert!(continue_operation(repo, RepoOperation::Merge).is_err());
        let report = conflict_report(repo, CONFLICT_CONTEXT_LIMIT).unwrap();
        assert!(report.text.contains("file.txt"));
        assert!(report.text.contains("main"));
        assert!(report.text.contains("feature"));
        abort_operation(repo, RepoOperation::Merge).unwrap();
        let state = detect(repo).unwrap();
        assert_eq!(state.operation, None);
        assert!(state.conflicted.is_empty());
    }

    #[test]
    fn detects_rebase_conflict_and_continues_after_resolution() {
        let dir = repo_with_conflict();
        let repo = dir.path();
        git(repo, &["checkout", "feature"]);
        let outcome = crate::rebase_onto(repo, "main").unwrap();
        assert_eq!(outcome, crate::MutationOutcome::Conflict);
        let state = detect(repo).unwrap();
        assert_eq!(state.operation, Some(RepoOperation::Rebase));
        assert_eq!(state.conflicted, vec!["file.txt".to_string()]);
        std::fs::write(repo.join("file.txt"), "resolved\n").unwrap();
        git(repo, &["add", "file.txt"]);
        let state = detect(repo).unwrap();
        assert!(state.conflicted.is_empty());
        assert!(can_continue(&state));
        continue_operation(repo, RepoOperation::Rebase).unwrap();
        let state = detect(repo).unwrap();
        assert_eq!(state.operation, None);
    }

    #[test]
    fn detects_cherry_pick_conflict_and_abort() {
        let dir = repo_with_conflict();
        let repo = dir.path();
        let feature_sha = git(repo, &["rev-parse", "feature"]).trim().to_string();
        let outcome = crate::cherry_pick_commit(repo, &feature_sha).unwrap();
        assert_eq!(outcome, crate::MutationOutcome::Conflict);
        let state = detect(repo).unwrap();
        assert_eq!(state.operation, Some(RepoOperation::CherryPick));
        assert_eq!(state.conflicted, vec!["file.txt".to_string()]);
        abort_operation(repo, RepoOperation::CherryPick).unwrap();
        assert_eq!(detect(repo).unwrap().operation, None);
    }

    #[test]
    fn conflict_report_is_bounded_to_the_limit() {
        let dir = repo_with_conflict();
        let repo = dir.path();
        crate::merge_branch(repo, "feature").unwrap();
        let report = conflict_report(repo, 2048).unwrap();
        assert!(report.text.len() <= 2048);
        assert!(!report.files.is_empty());
    }

    #[test]
    fn extracts_inline_conflict_hunks() {
        let text = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> other\nb\n";
        let hunks = extract_conflict_hunks(text);
        assert_eq!(hunks.len(), 1);
        assert!(hunks[0].starts_with("<<<<<<< HEAD"));
    }
}
