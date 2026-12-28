use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);
const CLONE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git failed: {0}")]
    Failed(String),
    #[error("not a git repository: {0}")]
    NotRepository(String),
    #[error("git timed out after {0}s")]
    Timeout(u64),
    #[error("{0} exceeds the {1} byte output limit")]
    TooLarge(&'static str, usize),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub files: Vec<FileStatus>,
}

impl Status {
    pub fn is_clean(&self) -> bool {
        self.files.is_empty()
    }

    pub fn staged(&self) -> impl Iterator<Item = &FileStatus> {
        self.files.iter().filter(|file| file.staged)
    }

    pub fn unstaged(&self) -> impl Iterator<Item = &FileStatus> {
        self.files.iter().filter(|file| file.has_worktree_changes())
    }

    pub fn staged_count(&self) -> usize {
        self.staged().count()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStatus {
    pub path: String,
    pub index: char,
    pub worktree: char,
    pub staged: bool,
    pub additions: u32,
    pub deletions: u32,
}

impl Default for FileStatus {
    fn default() -> Self {
        Self {
            path: String::new(),
            index: '.',
            worktree: '.',
            staged: false,
            additions: 0,
            deletions: 0,
        }
    }
}

impl FileStatus {
    pub fn has_worktree_changes(&self) -> bool {
        self.index == '?' || (self.worktree != '.' && self.worktree != ' ')
    }

    pub fn letter(&self, staged: bool) -> char {
        let letter = if staged { self.index } else { self.worktree };
        match letter {
            '.' | ' ' => '·',
            '?' => 'U',
            other => other,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct FileDiff {
    pub file: String,
    pub patch: String,
    pub additions: u32,
    pub deletions: u32,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Commit {
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub time: i64,
}

pub fn discover(start: &Path) -> Option<PathBuf> {
    let mut current = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(start)
    };
    if current.is_file() {
        current = current.parent()?.to_path_buf();
    }
    loop {
        if current.join(".git").exists() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

pub fn is_repo(path: &Path) -> bool {
    discover(path).is_some()
}

pub fn init(repo: &Path) -> Result<(), GitError> {
    if repo.as_os_str().is_empty() {
        return Err(GitError::Failed("path is empty".into()));
    }
    if !repo.is_dir() {
        return Err(GitError::Failed(format!(
            "directory does not exist: {}",
            repo.display()
        )));
    }
    run(repo, &["init", "--quiet"]).map(|_| ())
}

pub fn status(repo: &Path) -> Result<Status, GitError> {
    let output = run(
        repo,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
            "-z",
        ],
    )?;
    let mut status = Status::default();
    let mut fields = output.split('\0').collect::<Vec<_>>().into_iter();
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        if let Some(rest) = field.strip_prefix("# branch.head ") {
            let name = rest.trim();
            status.branch = (!name.is_empty() && name != "(detached)").then(|| name.to_string());
        } else if let Some(rest) = field.strip_prefix("# branch.upstream ") {
            let name = rest.trim();
            if !name.is_empty() {
                status.upstream = Some(name.to_string());
            }
        } else if let Some(rest) = field.strip_prefix("# branch.ab ") {
            for token in rest.split_whitespace() {
                if let Some(value) = token.strip_prefix('+') {
                    status.ahead = value.parse().unwrap_or(0);
                } else if let Some(value) = token.strip_prefix('-') {
                    status.behind = value.parse().unwrap_or(0);
                }
            }
        } else if let Some(rest) = field.strip_prefix("1 ") {
            if let Some(file) = parse_ordinary(rest) {
                status.files.push(file);
            }
        } else if let Some(rest) = field.strip_prefix("2 ") {
            if let Some(file) = parse_renamed(rest, &mut fields) {
                status.files.push(file);
            }
        } else if let Some(rest) = field.strip_prefix("u ") {
            if let Some(file) = parse_unmerged(rest) {
                status.files.push(file);
            }
        } else if let Some(rest) = field.strip_prefix("? ") {
            status.files.push(FileStatus {
                path: rest.to_string(),
                index: '?',
                worktree: '?',
                staged: false,
                additions: 0,
                deletions: 0,
            });
        }
    }
    status
        .files
        .sort_by(|left, right| left.path.cmp(&right.path));
    apply_stats(repo, &mut status);
    Ok(status)
}

pub fn diff(
    repo: &Path,
    path: Option<&str>,
    staged: bool,
    context: u32,
) -> Result<Vec<FileDiff>, GitError> {
    let unified = format!("--unified={}", context.min(500));
    let mut args = vec!["diff", "--no-color", "--no-ext-diff", unified.as_str()];
    if staged {
        args.push("--cached");
    }
    let path = path.map(str::trim).filter(|value| !value.is_empty());
    if let Some(path) = path {
        args.push("--");
        args.push(path);
    }
    let output = run(repo, &args)?;
    Ok(parse_diff(&output))
}

pub fn log(repo: &Path, limit: usize) -> Result<Vec<Commit>, GitError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let limit = limit.clamp(1, 500);
    let count = format!("--max-count={limit}");
    let output = match run(
        repo,
        &[
            "log",
            "--no-color",
            &count,
            "--pretty=format:%H%x1f%s%x1f%an%x1f%at",
        ],
    ) {
        Ok(output) => output,
        Err(error) if is_empty_history(&error) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut commits = Vec::new();
    for line in output.lines() {
        let mut parts = line.splitn(4, '\u{1f}');
        let (Some(hash), Some(subject), Some(author), Some(time)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if hash.is_empty() {
            continue;
        }
        commits.push(Commit {
            hash: hash.to_string(),
            subject: subject.to_string(),
            author: author.to_string(),
            time: time.parse().unwrap_or(0),
        });
    }
    Ok(commits)
}

pub fn branches(repo: &Path) -> Result<Vec<String>, GitError> {
    let output = run(
        repo,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )?;
    let mut names = output
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    Ok(names)
}

pub fn checkout(repo: &Path, branch: &str) -> Result<(), GitError> {
    let branch = valid_name(branch, "branch")?;
    run(repo, &["checkout", branch]).map(|_| ())
}

pub fn create_branch(repo: &Path, name: &str) -> Result<(), GitError> {
    let name = valid_name(name, "branch")?;
    run(repo, &["branch", name]).map(|_| ())
}

pub fn stage(repo: &Path, path: &str) -> Result<(), GitError> {
    let path = crate::native::resolve_repo_path(repo, path)?;
    run(repo, &["add", "--", path.as_str()]).map(|_| ())
}

pub fn unstage(repo: &Path, path: &str) -> Result<(), GitError> {
    let path = crate::native::resolve_repo_path(repo, path)?;
    match run(repo, &["reset", "--quiet", "HEAD", "--", path.as_str()]) {
        Ok(_) => Ok(()),
        Err(error) => match run(repo, &["rm", "--cached", "--quiet", "--", path.as_str()]) {
            Ok(_) => Ok(()),
            Err(_) => Err(error),
        },
    }
}

pub fn discard(repo: &Path, path: &str, staged: bool) -> Result<(), GitError> {
    let path = crate::native::resolve_repo_path(repo, path)?;
    let path = path.as_str();
    if !is_tracked(repo, path) {
        return run(repo, &["clean", "-f", "-d", "--quiet", "--", path]).map(|_| ());
    }
    if staged {
        match run(
            repo,
            &[
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                path,
            ],
        ) {
            Ok(_) => Ok(()),
            Err(_) => run(repo, &["rm", "--force", "--quiet", "--", path]).map(|_| ()),
        }
    } else {
        run(repo, &["restore", "--worktree", "--", path]).map(|_| ())
    }
}

pub fn commit(repo: &Path, message: &str) -> Result<(), GitError> {
    let message = message.trim();
    if message.is_empty() {
        return Err(GitError::Failed("commit message is empty".into()));
    }
    run(repo, &["commit", "-m", message]).map(|_| ())
}

/// Stages every tracked and untracked change, then commits. Used by the
/// dirty-switch modal when the user chooses "Commit and switch".
pub fn commit_all(repo: &Path, message: &str) -> Result<(), GitError> {
    let message = message.trim();
    if message.is_empty() {
        return Err(GitError::Failed("commit message is empty".into()));
    }
    run(repo, &["add", "-A"])?;
    run(repo, &["commit", "-m", message]).map(|_| ())
}

pub fn push(repo: &Path) -> Result<(), GitError> {
    run(repo, &["push"]).map(|_| ())
}

pub fn pull(repo: &Path) -> Result<(), GitError> {
    run(repo, &["pull", "--no-edit"]).map(|_| ())
}

pub fn fetch(repo: &Path) -> Result<(), GitError> {
    run(repo, &["fetch", "--all", "--prune"]).map(|_| ())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AheadBehind {
    pub ahead: u32,
    pub behind: u32,
}

impl AheadBehind {
    pub fn is_synced(&self) -> bool {
        self.ahead == 0 && self.behind == 0
    }

    pub fn label(&self) -> String {
        format!("{}↓ {}↑", self.behind, self.ahead)
    }
}

/// Parses `git rev-list --left-right --count A...B` output: the left count is
/// commits only in `A` (ahead), the right count is commits only in `B`
/// (behind), separated by a tab.
pub fn parse_left_right(text: &str) -> Result<AheadBehind, GitError> {
    let mut tokens = text.split_whitespace();
    let left = tokens
        .next()
        .ok_or_else(|| GitError::Failed("empty rev-list count".into()))?
        .parse::<u32>()
        .map_err(|_| GitError::Failed(format!("invalid rev-list count: {text:?}")))?;
    let right = tokens
        .next()
        .ok_or_else(|| GitError::Failed("incomplete rev-list count".into()))?
        .parse::<u32>()
        .map_err(|_| GitError::Failed(format!("invalid rev-list count: {text:?}")))?;
    Ok(AheadBehind {
        ahead: left,
        behind: right,
    })
}

/// Ahead/behind counts for `HEAD` relative to `@{upstream}`.
pub fn rev_list_upstream(repo: &Path) -> Result<AheadBehind, GitError> {
    let output = run(
        repo,
        &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    )?;
    parse_left_right(&output)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
}

pub fn parse_remotes(text: &str) -> Vec<Remote> {
    let mut remotes: Vec<Remote> = Vec::new();
    for line in text.lines() {
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let url = rest
            .trim()
            .strip_suffix("(fetch)")
            .unwrap_or(rest)
            .trim()
            .to_string();
        if let Some(existing) = remotes.iter_mut().find(|remote| remote.name == name) {
            if existing.url.is_empty() {
                existing.url = url;
            }
            continue;
        }
        remotes.push(Remote {
            name: name.to_string(),
            url,
        });
    }
    remotes
}

pub fn remotes(repo: &Path) -> Result<Vec<Remote>, GitError> {
    let output = run(repo, &["remote", "-v"])?;
    Ok(parse_remotes(&output))
}

pub fn remote_url(repo: &Path, name: &str) -> Result<Option<String>, GitError> {
    let name = valid_name(name, "remote")?;
    match run(repo, &["remote", "get-url", name]) {
        Ok(url) => Ok(Some(url.trim().to_string())),
        Err(_) => Ok(None),
    }
}

fn default_remote(repo: &Path) -> Result<String, GitError> {
    let list = remotes(repo)?;
    if list.iter().any(|remote| remote.name == "origin") {
        return Ok("origin".to_string());
    }
    list.first()
        .map(|remote| remote.name.clone())
        .ok_or_else(|| GitError::Failed("This repository has no remotes.".into()))
}

pub fn fetch_remote(repo: &Path, remote: Option<&str>) -> Result<(), GitError> {
    let name = match remote.map(str::trim).filter(|value| !value.is_empty()) {
        Some(name) => valid_name(name, "remote")?.to_string(),
        None => default_remote(repo)?,
    };
    run(repo, &["fetch", "--prune", &name]).map(|_| ())
}

pub fn pull_rebase(repo: &Path, remote: &str, branch: &str) -> Result<MutationOutcome, GitError> {
    let remote = valid_name(remote, "remote")?;
    let branch = valid_name(branch, "branch")?;
    run_mutation(repo, &["pull", "--rebase", "--no-edit", remote, branch])
}

pub fn push_remote_branch(
    repo: &Path,
    remote: &str,
    branch: &str,
    set_upstream: bool,
) -> Result<(), GitError> {
    let remote = valid_name(remote, "remote")?;
    let branch = valid_name(branch, "branch")?;
    if set_upstream {
        run(repo, &["push", "--set-upstream", remote, branch]).map(|_| ())
    } else {
        run(repo, &["push", remote, branch]).map(|_| ())
    }
}

/// Connectivity check that never changes local or remote state.
pub fn ls_remote(repo: &Path, remote: Option<&str>) -> Result<usize, GitError> {
    let name = match remote.map(str::trim).filter(|value| !value.is_empty()) {
        Some(name) => valid_name(name, "remote")?.to_string(),
        None => default_remote(repo)?,
    };
    let output = run(repo, &["ls-remote", "--heads", &name])?;
    Ok(output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationOutcome {
    Completed,
    Conflict,
}

fn run_mutation(repo: &Path, args: &[&str]) -> Result<MutationOutcome, GitError> {
    match run(repo, args) {
        Ok(_) => Ok(MutationOutcome::Completed),
        Err(error) => {
            let in_progress = crate::state::detect(repo)
                .map(|state| state.operation.is_some() || !state.conflicted.is_empty())
                .unwrap_or(false);
            if in_progress {
                Ok(MutationOutcome::Conflict)
            } else {
                Err(error)
            }
        }
    }
}

pub fn merge_branch(repo: &Path, source: &str) -> Result<MutationOutcome, GitError> {
    let source = valid_name(source, "branch")?;
    run_mutation(repo, &["merge", "--no-edit", source])
}

pub fn rebase_onto(repo: &Path, source: &str) -> Result<MutationOutcome, GitError> {
    let source = valid_name(source, "branch")?;
    run_mutation(repo, &["rebase", source])
}

pub fn revert_commit(repo: &Path, commit: &str) -> Result<MutationOutcome, GitError> {
    let commit = valid_revision(commit)?;
    run_mutation(repo, &["revert", "--no-edit", commit])
}

pub fn cherry_pick_commit(repo: &Path, commit: &str) -> Result<MutationOutcome, GitError> {
    let commit = valid_revision(commit)?;
    run_mutation(repo, &["cherry-pick", commit])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

impl ResetMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Soft => "soft",
            Self::Mixed => "mixed",
            Self::Hard => "hard",
        }
    }
}

pub fn reset_to(repo: &Path, commit: &str, mode: ResetMode) -> Result<(), GitError> {
    let commit = valid_revision(commit)?;
    run(repo, &["reset", &format!("--{}", mode.as_str()), commit]).map(|_| ())
}

pub fn create_branch_at(repo: &Path, name: &str, start_point: &str) -> Result<(), GitError> {
    let name = valid_name(name, "branch")?;
    let start = valid_revision(start_point)?;
    run(repo, &["branch", name, start]).map(|_| ())
}

pub fn checkout_new_branch_at(
    repo: &Path,
    name: &str,
    start_point: Option<&str>,
) -> Result<(), GitError> {
    let name = valid_name(name, "branch")?;
    match start_point {
        Some(start) => {
            let start = valid_revision(start)?;
            run(repo, &["checkout", "-b", name, start]).map(|_| ())
        }
        None => run(repo, &["checkout", "-b", name]).map(|_| ()),
    }
}

pub fn commit_subjects_between(
    repo: &Path,
    base: &str,
    head: &str,
    limit: usize,
) -> Result<Vec<String>, GitError> {
    let base = valid_revision(base)?;
    let head = valid_revision(head)?;
    let limit = limit.clamp(1, 200);
    let range = format!("{base}..{head}");
    let count = format!("--max-count={limit}");
    let output = run(repo, &["log", "--no-color", &count, "--format=%s", &range])?;
    Ok(output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

pub fn head_sha(repo: &Path) -> Result<String, GitError> {
    let output = run(repo, &["rev-parse", "HEAD"])?;
    Ok(output.trim().to_string())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StagedDiff {
    pub text: String,
    pub truncated: bool,
    pub files: Vec<String>,
}

/// Reads only the staged diff, capped at `max_bytes` of unified patch text.
pub fn staged_diff_bounded(repo: &Path, max_bytes: usize) -> Result<StagedDiff, GitError> {
    let max_bytes = max_bytes.max(1024);
    let captured = run_capture(
        repo,
        &["diff", "--cached", "--no-color", "--no-ext-diff"],
        None,
        max_bytes,
    )?;
    let mut text = String::from_utf8_lossy(&captured.stdout).to_string();
    let mut truncated = captured.truncated;
    if text.len() > max_bytes {
        if let Some(boundary) = text
            .char_indices()
            .map(|(index, _)| index)
            .take_while(|index| *index <= max_bytes)
            .last()
            .filter(|index| text.is_char_boundary(*index))
        {
            text.truncate(boundary);
        }
        truncated = true;
    }
    let names = run(repo, &["diff", "--cached", "--name-only"])?;
    let files = names
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    Ok(StagedDiff {
        text,
        truncated,
        files,
    })
}

fn valid_revision(revision: &str) -> Result<&str, GitError> {
    let revision = revision.trim();
    if revision.is_empty() {
        return Err(GitError::Failed("commit reference is empty".into()));
    }
    if revision.starts_with('-')
        || revision.contains('\0')
        || revision.contains('\n')
        || revision.contains('\r')
        || revision.chars().any(char::is_whitespace)
    {
        return Err(GitError::Failed("commit reference is invalid".into()));
    }
    Ok(revision)
}

pub fn clone_repo(url: &str, destination: &Path) -> Result<(), GitError> {
    let url = url.trim();
    if url.is_empty() {
        return Err(GitError::Failed("repository URL is empty".into()));
    }
    if url.starts_with('-') || url.contains('\0') || url.contains('\n') || url.contains('\r') {
        return Err(GitError::Failed("repository URL is invalid".into()));
    }
    if url.starts_with("http://") || url.starts_with("file://") {
        return Err(GitError::Failed(
            "repository URL must use HTTPS or SSH".into(),
        ));
    }
    if let Some(rest) = url.strip_prefix("https://")
        && rest
            .split('/')
            .next()
            .is_some_and(|authority| authority.contains('@'))
    {
        return Err(GitError::Failed(
            "repository URL must not contain credentials".into(),
        ));
    }
    if destination.as_os_str().is_empty() {
        return Err(GitError::Failed("clone destination is empty".into()));
    }
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Err(GitError::Failed(format!(
            "clone destination parent does not exist: {}",
            parent.display()
        )));
    }
    if std::fs::symlink_metadata(destination)
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(GitError::Failed(
            "clone destination must not be a symlink".into(),
        ));
    }
    if destination.exists() {
        if !destination.is_dir() {
            return Err(GitError::Failed(format!(
                "clone destination is not a directory: {}",
                destination.display()
            )));
        }
        if std::fs::read_dir(destination)?.next().is_some() {
            return Err(GitError::Failed(format!(
                "clone destination is not empty: {}",
                destination.display()
            )));
        }
    }

    let mut command = Command::new("git");
    command
        .args(["clone", "--"])
        .arg(url)
        .arg(destination)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command
        .spawn()
        .map_err(|error| GitError::Failed(format!("could not start git: {error}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| GitError::Failed("git stdout is unavailable".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| GitError::Failed("git stderr is unavailable".into()))?;
    let out_reader = std::thread::spawn(move || read_capped(stdout, DEFAULT_CAPTURE_BYTES).0);
    let err_reader = std::thread::spawn(move || read_capped(stderr, DEFAULT_CAPTURE_BYTES).0);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= CLONE_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_reader.join();
                    let _ = err_reader.join();
                    return Err(GitError::Timeout(CLONE_TIMEOUT.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError::Failed(format!("git process error: {error}")));
            }
        }
    };
    let stdout = String::from_utf8_lossy(&out_reader.join().unwrap_or_default()).to_string();
    let stderr = String::from_utf8_lossy(&err_reader.join().unwrap_or_default()).to_string();
    if status.success() {
        return Ok(());
    }
    let message = if stderr.trim().is_empty() {
        stdout.trim().to_string()
    } else {
        stderr.trim().to_string()
    };
    let message = redact_url(&message, url);
    Err(GitError::Failed(if message.is_empty() {
        "git clone failed".into()
    } else {
        message
    }))
}

fn redact_url(message: &str, url: &str) -> String {
    let redacted = if let Some((scheme, rest)) = url.split_once("://") {
        match rest.split_once('@') {
            Some((_, host)) if !host.is_empty() => format!("{scheme}://***@{host}"),
            _ => url.to_string(),
        }
    } else {
        url.to_string()
    };
    if redacted == url {
        return message.to_string();
    }
    message.replace(url, &redacted)
}

pub(crate) const DEFAULT_CAPTURE_BYTES: usize = 256 * 1024;

pub(crate) struct Captured {
    pub stdout: Vec<u8>,
    pub truncated: bool,
}

/// Runs a git command with prompts and pagers disabled, optional stdin, capped stdout
/// capture and a hard timeout. Stdin is written on a helper thread so large patches cannot
/// deadlock against stdout.
pub(crate) fn run_capture(
    repo: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    stdout_limit: usize,
) -> Result<Captured, GitError> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .arg("--no-optional-locks")
        .args([
            "-c",
            "core.pager=cat",
            "-c",
            "color.ui=false",
            "-c",
            "core.quotepath=false",
        ])
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("GIT_EDITOR", "true")
        .env("EDITOR", "true")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command
        .spawn()
        .map_err(|error| GitError::Failed(format!("could not start git: {error}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| GitError::Failed("git stdout is unavailable".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| GitError::Failed("git stderr is unavailable".into()))?;
    let out_reader = std::thread::spawn(move || read_capped(stdout, stdout_limit));
    let err_reader = std::thread::spawn(move || read_capped(stderr, DEFAULT_CAPTURE_BYTES));
    let in_writer = match (stdin, child.stdin.take()) {
        (Some(payload), Some(mut pipe)) => {
            let payload = payload.to_vec();
            Some(std::thread::spawn(move || {
                // A fast failure may close the pipe before the patch is fully written.
                let _ = pipe.write_all(&payload);
                let _ = pipe.flush();
            }))
        }
        (Some(_), None) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(GitError::Failed("git stdin is unavailable".into()));
        }
        _ => None,
    };

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(writer) = in_writer {
                        let _ = writer.join();
                    }
                    let _ = out_reader.join();
                    let _ = err_reader.join();
                    return Err(GitError::Timeout(TIMEOUT.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(writer) = in_writer {
                    let _ = writer.join();
                }
                return Err(GitError::Failed(format!("git process error: {error}")));
            }
        }
    };
    if let Some(writer) = in_writer {
        let _ = writer.join();
    }
    let (stdout, truncated) = out_reader.join().unwrap_or_default();
    let (stderr, _) = err_reader.join().unwrap_or_default();
    if status.success() {
        return Ok(Captured { stdout, truncated });
    }
    let stderr = String::from_utf8_lossy(&stderr);
    let stdout = String::from_utf8_lossy(&stdout);
    let message = if stderr.trim().is_empty() {
        stdout.trim().to_string()
    } else {
        stderr.trim().to_string()
    };
    if message.contains("not a git repository") {
        return Err(GitError::NotRepository(repo.display().to_string()));
    }
    if message.is_empty() {
        let name = args.first().copied().unwrap_or("git");
        return Err(GitError::Failed(format!("git {name} failed")));
    }
    Err(GitError::Failed(message))
}

pub(crate) fn run(repo: &Path, args: &[&str]) -> Result<String, GitError> {
    let captured = run_capture(repo, args, None, DEFAULT_CAPTURE_BYTES)?;
    Ok(String::from_utf8_lossy(&captured.stdout).to_string())
}

fn read_capped(mut stream: impl Read, limit: usize) -> (Vec<u8>, bool) {
    let mut stored = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                if stored.len() < limit {
                    let take = read.min(limit - stored.len());
                    stored.extend_from_slice(&chunk[..take]);
                    if take < read {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (stored, truncated)
}

pub(crate) fn valid_path(path: &str) -> Result<&str, GitError> {
    let path = path.trim();
    if path.is_empty() {
        return Err(GitError::Failed("file path is empty".into()));
    }
    if path.starts_with('-') || path.contains('\0') || path.contains('\n') || path.contains('\r') {
        return Err(GitError::Failed("file path is invalid".into()));
    }
    Ok(path)
}

pub(crate) fn valid_name<'a>(name: &'a str, kind: &str) -> Result<&'a str, GitError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(GitError::Failed(format!("{kind} name is empty")));
    }
    if name.starts_with('-') || name.contains('\0') || name.contains('\n') || name.contains('\r') {
        return Err(GitError::Failed(format!("{kind} name is invalid")));
    }
    Ok(name)
}

/// Reads all values for a key from the repository-local config only.
pub fn local_config_values(repo: &Path, key: &str) -> Result<Vec<String>, GitError> {
    let key = valid_name(key, "config key")?;
    match run(repo, &["config", "--local", "--get-all", key]) {
        Ok(output) => Ok(output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect()),
        Err(_) => Ok(Vec::new()),
    }
}

/// Writes one repository-local config value (`git config --local`). Never
/// touches global or system config.
pub fn set_local_config(repo: &Path, key: &str, value: &str) -> Result<(), GitError> {
    let key = valid_name(key, "config key")?;
    run(repo, &["config", "--local", key, value]).map(|_| ())
}

/// Removes every repository-local value for a key.
pub fn clear_local_config(repo: &Path, key: &str) -> Result<(), GitError> {
    let key = valid_name(key, "config key")?;
    match run(repo, &["config", "--local", "--unset-all", key]) {
        Ok(_) => Ok(()),
        Err(_) => Ok(()),
    }
}

/// True when this repository has an opt-in RustChamber credential helper set
/// in its own `.git/config`.
pub fn credential_helper_enabled(repo: &Path) -> Result<bool, GitError> {
    let values = local_config_values(repo, "credential.helper")?;
    Ok(values
        .iter()
        .any(|value| value.contains("credential-helper")))
}

fn is_tracked(repo: &Path, path: &str) -> bool {
    run(repo, &["ls-files", "--error-unmatch", "--", path]).is_ok()
}

fn apply_stats(repo: &Path, status: &mut Status) {
    let index_stats = numstat(repo, true).unwrap_or_default();
    let worktree_stats = numstat(repo, false).unwrap_or_default();
    for file in &mut status.files {
        let mut additions = 0;
        let mut deletions = 0;
        if file.staged
            && let Some((added, removed)) = index_stats.get(&file.path)
        {
            additions += added;
            deletions += removed;
        }
        if file.has_worktree_changes()
            && file.index != '?'
            && let Some((added, removed)) = worktree_stats.get(&file.path)
        {
            additions += added;
            deletions += removed;
        }
        file.additions = additions;
        file.deletions = deletions;
    }
}

fn numstat(repo: &Path, staged: bool) -> Result<HashMap<String, (u32, u32)>, GitError> {
    let mut args = vec!["diff", "--numstat", "--no-renames", "--no-color"];
    if staged {
        args.push("--cached");
    }
    args.push("--");
    let output = run(repo, &args)?;
    let mut stats = HashMap::new();
    for line in output.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        stats.insert(
            path.to_string(),
            (added.parse().unwrap_or(0), removed.parse().unwrap_or(0)),
        );
    }
    Ok(stats)
}

fn parse_ordinary(rest: &str) -> Option<FileStatus> {
    let mut parts = rest.splitn(8, ' ');
    let xy = parts.next()?;
    let path = parts.nth(6)?;
    Some(file_status(xy, path))
}

fn parse_renamed(rest: &str, fields: &mut std::vec::IntoIter<&str>) -> Option<FileStatus> {
    let mut parts = rest.splitn(9, ' ');
    let xy = parts.next()?;
    let path = parts.nth(7)?;
    let _original = fields.next();
    Some(file_status(xy, path))
}

fn parse_unmerged(rest: &str) -> Option<FileStatus> {
    let mut parts = rest.splitn(10, ' ');
    let xy = parts.next()?;
    let path = parts.nth(8)?;
    let (index, worktree) = xy_pair(xy);
    Some(FileStatus {
        path: path.to_string(),
        index,
        worktree,
        staged: false,
        additions: 0,
        deletions: 0,
    })
}

fn file_status(xy: &str, path: &str) -> FileStatus {
    let (index, worktree) = xy_pair(xy);
    FileStatus {
        path: path.to_string(),
        index,
        worktree,
        staged: index != '.' && index != ' ' && index != '?',
        additions: 0,
        deletions: 0,
    }
}

fn xy_pair(xy: &str) -> (char, char) {
    let mut chars = xy.chars();
    (chars.next().unwrap_or('.'), chars.next().unwrap_or('.'))
}

fn parse_diff(text: &str) -> Vec<FileDiff> {
    let mut files = Vec::new();
    let mut current: Option<FileDiff> = None;
    let mut in_hunk = false;

    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        if line.starts_with("diff --git ") {
            if let Some(file) = current.take()
                && !file.patch.trim().is_empty()
            {
                files.push(file);
            }
            let mut file = FileDiff {
                status: Some("modified".to_string()),
                ..FileDiff::default()
            };
            file.file = header_path(line.trim_start_matches("diff --git "));
            current = Some(file);
            in_hunk = false;
        }

        let Some(file) = current.as_mut() else {
            continue;
        };
        file.patch.push_str(raw);

        if in_hunk {
            if line.starts_with('+') {
                file.additions += 1;
            } else if line.starts_with('-') {
                file.deletions += 1;
            }
            continue;
        }

        if line.starts_with("@@") {
            in_hunk = true;
        } else if line.starts_with("new file mode") {
            file.status = Some("added".to_string());
        } else if line.starts_with("deleted file mode") {
            file.status = Some("deleted".to_string());
        } else if line.starts_with("rename from ") {
            file.status = Some("renamed".to_string());
        } else if let Some(name) = line.strip_prefix("--- ") {
            if name.trim() == "/dev/null" {
                file.status = Some("added".to_string());
            } else if file.file.is_empty() {
                file.file = strip_prefix_path(name);
            }
        } else if let Some(name) = line.strip_prefix("+++ ") {
            if name.trim() == "/dev/null" {
                file.status = Some("deleted".to_string());
            } else {
                file.file = strip_prefix_path(name);
            }
        }
    }

    if let Some(file) = current.take()
        && !file.patch.trim().is_empty()
    {
        files.push(file);
    }
    files
}

fn header_path(rest: &str) -> String {
    if let Some(index) = rest.rfind(" b/") {
        return strip_prefix_path(&rest[index + 1..]);
    }
    rest.split_whitespace()
        .last()
        .map(strip_prefix_path)
        .unwrap_or_default()
}

fn strip_prefix_path(value: &str) -> String {
    let value = value.trim();
    let value = if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        &value[1..value.len() - 1]
    } else {
        value
    };
    value
        .strip_prefix("a/")
        .or_else(|| value.strip_prefix("b/"))
        .unwrap_or(value)
        .to_string()
}

fn is_empty_history(error: &GitError) -> bool {
    let GitError::Failed(message) = error else {
        return false;
    };
    message.contains("does not have any commits yet")
        || message.contains("unknown revision")
        || message.contains("bad revision")
        || message.contains("bad default revision")
        || message.contains("ambiguous argument 'HEAD'")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "rchamber-git-{label}-{}-{stamp}",
            std::process::id()
        ))
    }

    #[test]
    fn clone_rejects_invalid_arguments() {
        let target = temp_dir("invalid");
        std::fs::create_dir_all(&target).unwrap();
        assert!(matches!(
            clone_repo("", &target.join("repo")),
            Err(GitError::Failed(message)) if message.contains("empty")
        ));
        assert!(matches!(
            clone_repo("--upload-pack=evil", &target.join("repo")),
            Err(GitError::Failed(message)) if message.contains("invalid")
        ));
        std::fs::remove_dir_all(&target).unwrap();
    }

    #[test]
    fn clone_rejects_non_empty_destination() {
        let target = temp_dir("non-empty");
        let destination = target.join("repo");
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("file.txt"), "content").unwrap();
        assert!(matches!(
            clone_repo("https://example.com/owner/repo.git", &destination),
            Err(GitError::Failed(message)) if message.contains("not empty")
        ));
        std::fs::remove_dir_all(&target).unwrap();
    }

    #[test]
    fn left_right_parser_reads_ahead_and_behind() {
        assert_eq!(
            parse_left_right("3\t2\n").unwrap(),
            AheadBehind {
                ahead: 3,
                behind: 2
            }
        );
        assert_eq!(
            parse_left_right(" 0 5 ").unwrap(),
            AheadBehind {
                ahead: 0,
                behind: 5
            }
        );
        assert_eq!(
            AheadBehind {
                ahead: 2,
                behind: 1
            }
            .label(),
            "1↓ 2↑"
        );
        assert!(parse_left_right("").is_err());
        assert!(parse_left_right("abc\t1").is_err());
    }

    #[test]
    fn remotes_parser_dedupes_and_strips_roles() {
        let fixture = "origin\thttps://github.com/o/r.git (fetch)\norigin\thttps://github.com/o/r.git (push)\nupstream\tgit@github.com:o/r.git (fetch)\n";
        let remotes = parse_remotes(fixture);
        assert_eq!(remotes.len(), 2);
        assert_eq!(remotes[0].name, "origin");
        assert_eq!(remotes[0].url, "https://github.com/o/r.git");
        assert_eq!(remotes[1].name, "upstream");
    }

    fn test_git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("LC_ALL", "C")
            .env("GIT_EDITOR", "true")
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

    fn history_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        test_git(repo, &["init", "--quiet", "-b", "main"]);
        test_git(repo, &["config", "user.name", "Tester"]);
        test_git(repo, &["config", "user.email", "tester@example.com"]);
        std::fs::write(repo.join("file.txt"), "one\n").unwrap();
        test_git(repo, &["add", "."]);
        test_git(repo, &["commit", "-m", "first"]);
        std::fs::write(repo.join("file.txt"), "two\n").unwrap();
        test_git(repo, &["commit", "-am", "second"]);
        dir
    }

    #[test]
    fn history_actions_work_in_a_temp_repo() {
        let dir = history_repo();
        let repo = dir.path();
        let commits = log(repo, 10).unwrap();
        let second = commits[0].hash.clone();
        let first = commits[1].hash.clone();
        assert!(
            commit_subjects_between(repo, &first, "HEAD", 10)
                .unwrap()
                .contains(&"second".to_string())
        );

        // Branch at commit, then switch back.
        create_branch_at(repo, "at-first", &first).unwrap();
        assert!(branches(repo).unwrap().contains(&"at-first".to_string()));
        checkout_new_branch_at(repo, "at-first-checkout", Some(&first)).unwrap();
        assert_eq!(
            status(repo).unwrap().branch.as_deref(),
            Some("at-first-checkout")
        );
        checkout(repo, "main").unwrap();

        // Revert the second commit and cherry-pick it onto a branch.
        assert_eq!(
            revert_commit(repo, &second).unwrap(),
            MutationOutcome::Completed
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt"))
                .unwrap()
                .trim(),
            "one"
        );
        checkout_new_branch_at(repo, "pick", Some(&first)).unwrap();
        assert_eq!(
            cherry_pick_commit(repo, &second).unwrap(),
            MutationOutcome::Completed
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt"))
                .unwrap()
                .trim(),
            "two"
        );

        // Reset modes: hard moves back and discards worktree edits.
        std::fs::write(repo.join("file.txt"), "dirty\n").unwrap();
        reset_to(repo, &first, ResetMode::Hard).unwrap();
        assert_eq!(head_sha(repo).unwrap(), first);
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt"))
                .unwrap()
                .trim(),
            "one"
        );
    }

    #[test]
    fn reset_mixed_keeps_worktree_changes() {
        let dir = history_repo();
        let repo = dir.path();
        let commits = log(repo, 10).unwrap();
        let first = commits[1].hash.clone();
        reset_to(repo, &first, ResetMode::Mixed).unwrap();
        assert_eq!(head_sha(repo).unwrap(), first);
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt"))
                .unwrap()
                .trim(),
            "two"
        );
        assert_eq!(status(repo).unwrap().staged_count(), 0);
    }

    #[test]
    fn staged_diff_is_bounded_and_only_contains_staged_changes() {
        let dir = history_repo();
        let repo = dir.path();
        std::fs::write(repo.join("file.txt"), "staged change\n").unwrap();
        stage(repo, "file.txt").unwrap();
        std::fs::write(repo.join("other.txt"), "untracked\n").unwrap();
        let diff = staged_diff_bounded(repo, 4096).unwrap();
        assert!(!diff.truncated);
        assert!(diff.text.contains("+staged change"));
        assert!(!diff.text.contains("untracked"));
        assert_eq!(diff.files, vec!["file.txt".to_string()]);
        std::fs::write(repo.join("big.txt"), "x".repeat(16_000)).unwrap();
        stage(repo, "big.txt").unwrap();
        let bounded = staged_diff_bounded(repo, 1024).unwrap();
        assert!(bounded.truncated);
        assert!(bounded.text.len() <= 1024);
    }

    #[test]
    fn local_config_helpers_never_touch_global_config() {
        let dir = history_repo();
        let repo = dir.path();
        set_local_config(repo, "credential.helper", "!rchamber credential-helper").unwrap();
        assert!(credential_helper_enabled(repo).unwrap());
        assert_eq!(
            local_config_values(repo, "credential.helper").unwrap(),
            vec!["!rchamber credential-helper".to_string()]
        );
        assert!(
            local_config_values(repo, "credential.username")
                .unwrap()
                .is_empty()
        );
        clear_local_config(repo, "credential.helper").unwrap();
        assert!(!credential_helper_enabled(repo).unwrap());
    }

    #[test]
    fn clone_creates_a_local_repository() {
        let target = temp_dir("local");
        let source = target.join("source");
        std::fs::create_dir_all(&source).unwrap();
        init(&source).unwrap();
        let destination = target.join("cloned");
        clone_repo(&source.to_string_lossy(), &destination).unwrap();
        assert!(destination.join(".git").exists());
        std::fs::remove_dir_all(&target).unwrap();
    }
}
