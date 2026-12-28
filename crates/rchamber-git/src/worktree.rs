//! Local Git worktrees: planning/validation, add, list, remove and restore.
//!
//! Worktrees live next to the repository by default in
//! `../<repo>-worktrees/<name>` so the repository itself stays clean. All
//! validation returns plain, user-facing messages so dialogs can show inline
//! reasons without parsing git errors.

use std::path::{Path, PathBuf};

use crate::repo::{self, GitError};

/// Conservative path budget that keeps `git worktree add` reliable on Windows
/// installations where long paths are not enabled (MAX_PATH is 260 and Git
/// appends `.git`, `index` and lock-file suffixes inside the checkout).
pub const MAX_WORKTREE_PATH: usize = 240;

/// Suffix appended to the repository folder name for the default root.
pub const DEFAULT_ROOT_SUFFIX: &str = "-worktrees";

/// One checkout reported by `git worktree list --porcelain`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeCheckout {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
    /// The repository's main working tree (the first porcelain record).
    pub is_main: bool,
}

impl WorktreeCheckout {
    pub fn label(&self) -> String {
        self.branch.clone().unwrap_or_else(|| {
            self.path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_string()
        })
    }
}

/// Validated, side-effect-free plan for creating a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddPlan {
    pub name: String,
    pub path: PathBuf,
    pub branch: String,
    /// Base revision for a new branch (`None` uses the repository `HEAD`).
    pub base: Option<String>,
    /// When true the branch must already exist; when false it is created.
    pub existing_branch: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirtySummary {
    pub count: usize,
    pub branch: Option<String>,
}

impl DirtySummary {
    pub fn is_dirty(&self) -> bool {
        self.count > 0
    }
}

/// Default root for a repository's worktrees: a sibling folder named
/// `<repo>-worktrees`.
pub fn default_root(repo: &Path) -> PathBuf {
    let repo = repo::discover(repo).unwrap_or_else(|| repo.to_path_buf());
    let name = repo
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "repo".to_string());
    let parent = repo.parent().map(Path::to_path_buf).unwrap_or_default();
    parent.join(format!("{name}{DEFAULT_ROOT_SUFFIX}"))
}

/// Resolves the folder for `name` under `root` (or the default sibling root).
pub fn worktree_path(repo: &Path, root: Option<&Path>, name: &str) -> PathBuf {
    let root = match root {
        Some(root) => root.to_path_buf(),
        None => default_root(repo),
    };
    root.join(name.trim())
}

/// Validates a worktree folder name. Returns the trimmed name.
pub fn validate_worktree_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a folder name for the worktree.".into());
    }
    if name.chars().count() > 64 {
        return Err("Worktree names are limited to 64 characters.".into());
    }
    if name.starts_with('-') {
        return Err("Worktree names cannot start with '-'.".into());
    }
    if name == "." || name == ".." || name.contains("..") {
        return Err("Worktree names cannot contain '..'.".into());
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("Worktree names cannot end with a dot or space.".into());
    }
    if name.chars().any(|ch| {
        ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return Err(
            "Worktree names cannot contain path separators or any of : * ? \" < > |.".into(),
        );
    }
    let upper = name.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or("");
    let reserved = matches!(
        stem,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        return Err(format!(
            "\"{name}\" is a reserved device name on Windows. Choose another name."
        ));
    }
    Ok(name.to_string())
}

/// Rejects paths that would exceed the conservative worktree path budget.
pub fn validate_path_length(path: &Path) -> Result<(), String> {
    let length = path.to_string_lossy().chars().count();
    if length > MAX_WORKTREE_PATH {
        return Err(format!(
            "The worktree path is {length} characters long (limit {MAX_WORKTREE_PATH}). Choose a shorter folder name or worktree root to stay within Windows path limits."
        ));
    }
    Ok(())
}

/// Validates a branch name using Git's own ref rules.
pub fn validate_branch_name(repo: &Path, branch: &str) -> Result<String, String> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err("Enter a branch name.".into());
    }
    if branch.starts_with('-') {
        return Err("Branch names cannot start with '-'.".into());
    }
    if branch.chars().count() > 200 {
        return Err("Branch names are limited to 200 characters.".into());
    }
    match repo::run(repo, &["check-ref-format", "--branch", branch]) {
        Ok(_) => Ok(branch.to_string()),
        Err(_) => Err(format!("\"{branch}\" is not a valid Git branch name.")),
    }
}

pub fn local_branches(repo: &Path) -> Result<Vec<String>, GitError> {
    repo::branches(repo)
}

/// Checks whether `rev` resolves to a commit in `repo`.
pub fn revision_exists(repo: &Path, rev: &str) -> bool {
    let rev = rev.trim();
    if rev.is_empty() || rev.starts_with('-') {
        return false;
    }
    let spec = format!("{rev}^{{commit}}");
    repo::run(repo, &["rev-parse", "--verify", "--quiet", &spec]).is_ok()
}

/// Lists every checkout registered with the repository.
pub fn list(repo: &Path) -> Result<Vec<WorktreeCheckout>, GitError> {
    let root = repo::discover(repo)
        .ok_or_else(|| GitError::NotRepository(repo.to_string_lossy().to_string()))?;
    let output = repo::run(&root, &["worktree", "list", "--porcelain"])?;
    let mut result: Vec<WorktreeCheckout> = Vec::new();
    let mut current: Option<WorktreeCheckout> = None;
    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if let Some(entry) = current.take() {
                result.push(entry);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(entry) = current.take() {
                result.push(entry);
            }
            current = Some(WorktreeCheckout {
                path: path.to_string(),
                ..WorktreeCheckout::default()
            });
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = Some(head.to_string());
        } else if let Some(branch) = line.strip_prefix("branch ") {
            let name = branch.strip_prefix("refs/heads/").unwrap_or(branch);
            entry.branch = Some(name.to_string());
        } else if line == "bare" {
            entry.bare = true;
        } else if line == "detached" {
            entry.detached = true;
        } else if line == "locked" || line.starts_with("locked ") {
            entry.locked = true;
        } else if line == "prunable" || line.starts_with("prunable ") {
            entry.prunable = true;
        }
    }
    if let Some(entry) = current.take() {
        result.push(entry);
    }
    for (index, entry) in result.iter_mut().enumerate() {
        entry.is_main = index == 0;
    }
    Ok(result)
}

/// Returns the checkout path that currently has `branch` checked out, if any.
pub fn branch_checkout(repo: &Path, branch: &str) -> Result<Option<String>, GitError> {
    Ok(list(repo)?
        .into_iter()
        .find(|checkout| checkout.branch.as_deref() == Some(branch))
        .map(|checkout| checkout.path))
}

/// Validates every precondition for creating a worktree without touching the
/// filesystem. `registered_names` are folder names already present in the
/// workspace registry so duplicates are rejected even when the folder is gone.
pub fn plan_add(
    repo: &Path,
    name: &str,
    branch: &str,
    existing_branch: bool,
    base: Option<&str>,
    root: Option<&Path>,
    registered_names: &[String],
) -> Result<AddPlan, String> {
    let root_repo = repo::discover(repo).ok_or_else(|| {
        "Worktrees are only available in local Git repositories on this machine.".to_string()
    })?;
    let name = validate_worktree_name(name)?;
    if registered_names
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&name))
    {
        return Err(format!(
            "A worktree named \"{name}\" is already registered for this repository."
        ));
    }
    let path = worktree_path(&root_repo, root, &name);
    validate_path_length(&path)?;
    if path.exists() {
        return Err(format!(
            "A folder already exists at {}. Choose a different folder name or worktree root.",
            path.display()
        ));
    }
    let branch = validate_branch_name(&root_repo, branch)?;
    let branches = local_branches(&root_repo).map_err(|error| error.to_string())?;
    if existing_branch && !branches.iter().any(|candidate| candidate == &branch) {
        return Err(format!(
            "Branch \"{branch}\" does not exist. Create a new branch instead."
        ));
    }
    if !existing_branch && branches.iter().any(|candidate| candidate == &branch) {
        return Err(format!(
            "Branch \"{branch}\" already exists. Pick it as an existing branch or choose another name."
        ));
    }
    if let Some(checkout) =
        branch_checkout(&root_repo, &branch).map_err(|error| error.to_string())?
    {
        return Err(format!(
            "Branch \"{branch}\" is already checked out at {checkout}. Use another branch."
        ));
    }
    let base = base
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let base = if existing_branch {
        None
    } else {
        match base {
            Some(base) => {
                validate_branch_name(&root_repo, &base)?;
                if !revision_exists(&root_repo, &base) {
                    return Err(format!("Base branch \"{base}\" was not found."));
                }
                Some(base)
            }
            None => None,
        }
    };
    Ok(AddPlan {
        name,
        path,
        branch,
        base,
        existing_branch,
    })
}

/// Creates the checkout described by a validated plan.
pub fn add(repo: &Path, plan: &AddPlan) -> Result<WorktreeCheckout, GitError> {
    let root = repo::discover(repo)
        .ok_or_else(|| GitError::NotRepository(repo.to_string_lossy().to_string()))?;
    if let Some(parent) = plan.path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let path = plan.path.to_string_lossy().to_string();
    let mut args: Vec<&str> = vec!["worktree", "add"];
    if !plan.existing_branch {
        args.push("-b");
        args.push(&plan.branch);
    }
    args.push(&path);
    if plan.existing_branch {
        args.push(&plan.branch);
    } else if let Some(base) = plan.base.as_deref() {
        args.push(base);
    }
    repo::run(&root, &args)?;
    let wanted = crate::worktree::canonical_key(&plan.path);
    let checkout = list(&root)?
        .into_iter()
        .find(|checkout| canonical_key(Path::new(&checkout.path)) == wanted)
        .unwrap_or(WorktreeCheckout {
            path,
            branch: Some(plan.branch.clone()),
            ..WorktreeCheckout::default()
        });
    Ok(checkout)
}

/// Convenience wrapper: validates and creates in one call.
pub fn add_auto(
    repo: &Path,
    name: &str,
    branch: &str,
    existing_branch: bool,
    base: Option<&str>,
    root: Option<&Path>,
    registered_names: &[String],
) -> Result<(AddPlan, WorktreeCheckout), String> {
    let plan = plan_add(
        repo,
        name,
        branch,
        existing_branch,
        base,
        root,
        registered_names,
    )?;
    let checkout = add(repo, &plan).map_err(|error| error.to_string())?;
    Ok((plan, checkout))
}

fn canonical_key(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().to_string();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
    if cfg!(windows) {
        text.replace('/', "\\").to_ascii_lowercase()
    } else {
        text
    }
}

/// Counts uncommitted changes in a checkout.
pub fn dirty_summary(path: &Path) -> Result<DirtySummary, GitError> {
    let status = repo::status(path)?;
    Ok(DirtySummary {
        count: status.files.len(),
        branch: status.branch,
    })
}

/// Removes a worktree checkout. A dirty checkout requires `force = true`; the
/// UI must only set it after an explicit confirmation naming the change count.
pub fn remove(repo: &Path, path: &Path, force: bool) -> Result<(), String> {
    let root = repo::discover(repo).ok_or_else(|| {
        "Worktrees are only available in local Git repositories on this machine.".to_string()
    })?;
    if !path.exists() {
        repo::run(&root, &["worktree", "prune"]).map_err(|error| error.to_string())?;
        return Ok(());
    }
    if !force {
        let summary = dirty_summary(path).map_err(|error| error.to_string())?;
        if summary.is_dirty() {
            return Err(format!(
                "The worktree at {} has {} uncommitted change{}. Confirm to remove it anyway.",
                path.display(),
                summary.count,
                if summary.count == 1 { "" } else { "s" }
            ));
        }
    }
    let path_text = path.to_string_lossy().to_string();
    let mut args: Vec<&str> = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&path_text);
    repo::run(&root, &args).map_err(|error| error.to_string())?;
    Ok(())
}

/// Recreates an archived checkout at `path` from its branch, or from the
/// archived `head_sha` when the branch no longer exists. Explains conflicts
/// (existing folder, branch checked out elsewhere, missing refs) in plain text.
pub fn restore(
    repo: &Path,
    path: &Path,
    branch: &str,
    head_sha: Option<&str>,
) -> Result<WorktreeCheckout, String> {
    let root = repo::discover(repo).ok_or_else(|| {
        "Worktrees are only available in local Git repositories on this machine.".to_string()
    })?;
    validate_path_length(path)?;
    if path.exists() {
        return Err(format!(
            "A folder already exists at {}. Move it away or delete it before restoring.",
            path.display()
        ));
    }
    let branch = validate_branch_name(&root, branch)?;
    if let Some(checkout) = branch_checkout(&root, &branch).map_err(|error| error.to_string())? {
        return Err(format!(
            "Branch \"{branch}\" is already checked out at {checkout}. Restore is not possible while that worktree is open."
        ));
    }
    let branches = local_branches(&root).map_err(|error| error.to_string())?;
    let branch_exists = branches.iter().any(|candidate| candidate == &branch);
    let restore_sha = if branch_exists {
        None
    } else {
        let Some(sha) = head_sha.map(str::trim).filter(|sha| !sha.is_empty()) else {
            return Err(format!(
                "Branch \"{branch}\" no longer exists and the archive has no saved commit, so the worktree cannot be restored."
            ));
        };
        if !revision_exists(&root, sha) {
            return Err(format!(
                "Branch \"{branch}\" no longer exists and commit {sha} is not in this repository, so the worktree cannot be restored."
            ));
        }
        Some(sha.to_string())
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    let path_text = path.to_string_lossy().to_string();
    // Branch exists: `git worktree add <path> <branch>`.
    // Branch missing: recreate it from the archived commit.
    let refs: Vec<&str> = if let Some(sha) = restore_sha.as_deref() {
        vec!["worktree", "add", "-b", &branch, &path_text, sha]
    } else {
        vec!["worktree", "add", &path_text, &branch]
    };
    repo::run(&root, &refs).map_err(|error| error.to_string())?;
    let wanted = canonical_key(path);
    Ok(list(&root)
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|checkout| canonical_key(Path::new(&checkout.path)) == wanted)
        .unwrap_or(WorktreeCheckout {
            path: path_text,
            branch: Some(branch),
            ..WorktreeCheckout::default()
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn repo_with_commit() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "test@example.com"]);
        git(&root, &["config", "user.name", "Test"]);
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "init"]);
        // Make the initial branch name deterministic across Git versions.
        git(&root, &["branch", "-M", "main"]);
        (dir, root)
    }

    #[test]
    fn add_list_and_remove_roundtrip() {
        let (dir, repo) = repo_with_commit();
        let root = default_root(&repo);
        assert_eq!(root, dir.path().join("repo-worktrees"));

        let plan = plan_add(
            &repo,
            "feature-auth",
            "worktree-auth",
            false,
            Some("main"),
            None,
            &[],
        )
        .expect("valid plan");
        assert_eq!(plan.path, root.join("feature-auth"));
        let checkout = add(&repo, &plan).expect("add worktree");
        assert!(plan.path.is_dir());
        assert_eq!(checkout.branch.as_deref(), Some("worktree-auth"));

        let listed = list(&repo).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed[0].is_main);
        assert!(
            listed
                .iter()
                .any(|worktree| worktree.branch.as_deref() == Some("worktree-auth"))
        );

        // A new branch in the worktree is independent from the main checkout.
        std::fs::write(plan.path.join("b.txt"), "two\n").unwrap();
        git(&plan.path, &["add", "-A"]);
        git(&plan.path, &["commit", "-qm", "worktree commit"]);
        let main_status = repo::status(&repo).unwrap();
        assert!(main_status.is_clean());

        remove(&repo, &plan.path, false).expect("clean remove");
        assert!(!plan.path.exists());
        assert_eq!(list(&repo).unwrap().len(), 1);
    }

    #[test]
    fn existing_branch_can_be_checked_out_in_a_worktree() {
        let (_dir, repo) = repo_with_commit();
        git(&repo, &["branch", "feature"]);
        let (plan, checkout) =
            add_auto(&repo, "feat", "feature", true, None, None, &[]).expect("existing branch");
        assert_eq!(plan.branch, "feature");
        assert_eq!(checkout.branch.as_deref(), Some("feature"));
        assert!(plan.path.is_dir());
    }

    #[test]
    fn branch_and_folder_collisions_are_rejected_with_reasons() {
        let (_dir, repo) = repo_with_commit();
        git(&repo, &["branch", "taken"]);

        // New branch that already exists.
        let error = plan_add(&repo, "one", "taken", false, None, None, &[]).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        // Existing branch that does not exist.
        let error = plan_add(&repo, "one", "missing", true, None, None, &[]).unwrap_err();
        assert!(error.contains("does not exist"), "{error}");
        // Branch checked out in the main worktree.
        let error = plan_add(&repo, "one", "main", true, None, None, &[]).unwrap_err();
        assert!(error.contains("already checked out"), "{error}");
        // Folder collision on disk.
        let root = default_root(&repo);
        std::fs::create_dir_all(root.join("exists")).unwrap();
        let error = plan_add(&repo, "exists", "fresh", false, None, None, &[]).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        // Registry collision.
        let error = plan_add(
            &repo,
            "registered",
            "fresh",
            false,
            None,
            None,
            &["registered".to_string()],
        )
        .unwrap_err();
        assert!(error.contains("already registered"), "{error}");
        // Missing base branch.
        let error = plan_add(&repo, "base", "fresh", false, Some("nope"), None, &[]).unwrap_err();
        assert!(error.contains("was not found"), "{error}");
    }

    #[test]
    fn names_and_long_paths_are_validated() {
        assert!(validate_worktree_name("").is_err());
        assert!(validate_worktree_name("a/b").is_err());
        assert!(validate_worktree_name("..").is_err());
        assert!(validate_worktree_name("-flag").is_err());
        assert!(validate_worktree_name("CON").is_err());
        assert!(validate_worktree_name("ok-name_1.2").is_ok());

        let long = PathBuf::from(format!("C:/{}", "a".repeat(MAX_WORKTREE_PATH)));
        let error = validate_path_length(&long).unwrap_err();
        assert!(error.contains("limit 240"), "{error}");

        let (_dir, repo) = repo_with_commit();
        let root = PathBuf::from(format!("C:/{}", "x".repeat(MAX_WORKTREE_PATH)));
        let error =
            plan_add(&repo, "feature", "wt-branch", false, None, Some(&root), &[]).unwrap_err();
        assert!(error.contains("limit 240"), "{error}");
    }

    #[test]
    fn dirty_worktree_needs_force_to_remove() {
        let (_dir, repo) = repo_with_commit();
        let (plan, _) = add_auto(&repo, "dirty", "wt-dirty", false, None, None, &[]).unwrap();
        std::fs::write(plan.path.join("untracked.txt"), "dirt\n").unwrap();
        let summary = dirty_summary(&plan.path).unwrap();
        assert!(summary.is_dirty());

        let error = remove(&repo, &plan.path, false).unwrap_err();
        assert!(error.contains("uncommitted"), "{error}");
        assert!(plan.path.exists());

        remove(&repo, &plan.path, true).expect("forced remove");
        assert!(!plan.path.exists());
    }

    #[test]
    fn restore_recreates_from_branch_or_saved_commit() {
        let (_dir, repo) = repo_with_commit();
        let (plan, _) =
            add_auto(&repo, "restore-me", "wt-restore", false, None, None, &[]).unwrap();
        std::fs::write(plan.path.join("work.txt"), "work\n").unwrap();
        git(&plan.path, &["add", "-A"]);
        git(&plan.path, &["commit", "-qm", "work"]);
        let sha = repo::head_sha(&plan.path).unwrap();
        remove(&repo, &plan.path, false).unwrap();

        // Branch still exists: restore checks it out.
        let restored = restore(&repo, &plan.path, "wt-restore", Some(&sha)).unwrap();
        assert_eq!(restored.branch.as_deref(), Some("wt-restore"));
        assert!(plan.path.join("work.txt").is_file());

        // Restore while the path exists is a conflict with a clear reason.
        let error = restore(&repo, &plan.path, "wt-restore", Some(&sha)).unwrap_err();
        assert!(error.contains("already exists"), "{error}");

        // Delete the branch and the checkout, then restore from the saved commit.
        remove(&repo, &plan.path, false).unwrap();
        git(&repo, &["branch", "-D", "wt-restore"]);
        let restored = restore(&repo, &plan.path, "wt-restore", Some(&sha)).unwrap();
        assert_eq!(restored.branch.as_deref(), Some("wt-restore"));
        assert!(plan.path.join("work.txt").is_file());

        // Without a branch and without a reachable commit the reason explains why.
        remove(&repo, &plan.path, false).unwrap();
        git(&repo, &["branch", "-D", "wt-restore"]);
        let error = restore(
            &repo,
            &plan.path,
            "wt-restore",
            Some("0000000000000000000000000000000000000000"),
        )
        .unwrap_err();
        assert!(error.contains("not in this repository"), "{error}");
    }

    #[test]
    fn multiple_run_worktrees_are_isolated_and_dirty_removal_is_skipped_without_force() {
        let (_dir, repo) = repo_with_commit();
        let mut paths = Vec::new();
        for index in 0..3 {
            let name = format!("multi-7-run-{:02}", index + 1);
            let branch = format!("wt/{name}");
            let (plan, checkout) = add_auto(&repo, &name, &branch, false, Some("main"), None, &[])
                .expect("run worktree");
            assert_eq!(checkout.branch.as_deref(), Some(branch.as_str()));
            assert_eq!(plan.path, default_root(&repo).join(&name));
            paths.push(plan.path);
        }
        let listed = list(&repo).unwrap();
        assert_eq!(listed.len(), 4);
        assert_eq!(local_branches(&repo).unwrap().len(), 4);

        // Run 1 and run 2 stay clean; run 3 has uncommitted work.
        std::fs::write(paths[2].join("dirty.txt"), "work in progress\n").unwrap();
        let mut kept = Vec::new();
        for path in &paths {
            match remove(&repo, path, false) {
                Ok(()) => {}
                Err(reason) => {
                    assert!(reason.contains("uncommitted change"), "{reason}");
                    kept.push(path.clone());
                }
            }
        }
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0], paths[2]);
        assert!(!paths[0].exists());
        assert!(!paths[1].exists());
        assert!(paths[2].exists());
        // Cleanup report reason names the dirty checkout; forcing removes it.
        remove(&repo, &paths[2], true).expect("forced remove after confirmation");
        assert!(!paths[2].exists());
    }

    #[test]
    fn restore_refuses_when_branch_is_checked_out_elsewhere() {
        let (_dir, repo) = repo_with_commit();
        git(&repo, &["branch", "shared"]);
        let (plan, _) = add_auto(&repo, "first", "shared", true, None, None, &[]).unwrap();
        let other = default_root(&repo).join("second");
        let error = restore(&repo, &other, "shared", None).unwrap_err();
        assert!(error.contains("already checked out"), "{error}");
        remove(&repo, &plan.path, false).unwrap();
    }
}
