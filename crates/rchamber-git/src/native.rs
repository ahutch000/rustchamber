//! Native diff loading, patch application and blob reads.

use std::ffi::OsString;
use std::path::{Component, Path};

use crate::patch::{FilePatch, parse_file_patch, parse_patch, quote_git_path};
use crate::repo::{
    Captured, DEFAULT_CAPTURE_BYTES, GitError, Status, run_capture, status, valid_path,
};

pub const DIFF_BYTE_LIMIT: usize = 16 * 1024 * 1024;
pub const BLOB_BYTE_LIMIT: usize = 16 * 1024 * 1024;
const UNTRACKED_LIST_LIMIT: usize = 4 * 1024 * 1024;
const UNTRACKED_FILE_LIMIT: usize = 8 * 1024 * 1024;
const CONTEXT_LINES: u32 = 3;

/// From→to gitlink (submodule) pointer summary. Subjects are looked up from
/// local git history only; when a commit is not fetched locally the subject is
/// `None` and the UI shows the short SHA with an honest note.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubmodulePointer {
    pub old_sha: Option<String>,
    pub new_sha: Option<String>,
    pub old_subject: Option<String>,
    pub new_subject: Option<String>,
    /// The worktree submodule reports uncommitted changes (`-dirty` in diff).
    pub dirty: bool,
}

impl SubmodulePointer {
    pub fn short_old(&self) -> Option<String> {
        self.old_sha.as_deref().map(short_sha)
    }

    pub fn short_new(&self) -> Option<String> {
        self.new_sha.as_deref().map(short_sha)
    }
}

pub fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// Parses `-Subproject commit` / `+Subproject commit` lines from a gitlink
/// patch. Returns `None` when the patch has no pointer lines.
pub fn parse_submodule_pointer(patch: &str) -> Option<SubmodulePointer> {
    let mut pointer = SubmodulePointer::default();
    let mut found = false;
    for line in patch.lines() {
        for (prefix, old) in [
            ("-Subproject commit ", true),
            ("+Subproject commit ", false),
        ] {
            if let Some(rest) = line.strip_prefix(prefix) {
                found = true;
                let mut text = rest.trim();
                if let Some(stripped) = text.strip_suffix("-dirty") {
                    pointer.dirty = true;
                    text = stripped.trim();
                }
                let sha = text.split_whitespace().next().unwrap_or("");
                let valid = (4..=64).contains(&sha.len())
                    && sha.chars().all(|character| character.is_ascii_hexdigit());
                if valid {
                    let sha = sha.to_ascii_lowercase();
                    if old {
                        pointer.old_sha = Some(sha);
                    } else {
                        pointer.new_sha = Some(sha);
                    }
                }
            }
        }
    }
    found.then_some(pointer)
}

fn submodule_subject(repo: &Path, path: &str, sha: &str) -> Option<String> {
    const MAX_SUBJECT_CHARS: usize = 120;
    if !(4..=64).contains(&sha.len())
        || !sha.chars().all(|character| character.is_ascii_hexdigit())
        || sha.starts_with('-')
    {
        return None;
    }
    let _ = valid_path(path).ok()?;
    let mut candidates: Vec<&Path> = vec![repo];
    let submodule_path = repo.join(path);
    if submodule_path.is_dir() {
        candidates.insert(0, submodule_path.as_path());
    }
    for candidate in candidates {
        if let Ok(captured) = run_capture(candidate, &["log", "-1", "--format=%s", sha], None, 4096)
        {
            let text = String::from_utf8_lossy(&captured.stdout);
            let subject = text.lines().next().unwrap_or("").trim();
            if !subject.is_empty() {
                return Some(subject.chars().take(MAX_SUBJECT_CHARS).collect());
            }
        }
    }
    None
}

fn resolve_submodule_pointer(repo: &Path, path: &str, patch: &str) -> Option<SubmodulePointer> {
    let mut pointer = parse_submodule_pointer(patch).unwrap_or_default();
    if let Some(old) = pointer.old_sha.clone() {
        pointer.old_subject = submodule_subject(repo, path, &old);
    }
    if let Some(new) = pointer.new_sha.clone() {
        pointer.new_subject = submodule_subject(repo, path, &new);
    }
    Some(pointer)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeFileDiff {
    pub file: String,
    pub old_path: Option<String>,
    pub patch: String,
    pub additions: u32,
    pub deletions: u32,
    pub status: String,
    pub binary: bool,
    pub new_file: bool,
    pub deleted_file: bool,
    pub renamed: bool,
    pub copied: bool,
    pub mode_change: bool,
    pub submodule: bool,
    pub submodule_pointer: Option<SubmodulePointer>,
    pub line_stageable: bool,
}

impl From<&FilePatch> for NativeFileDiff {
    fn from(file: &FilePatch) -> Self {
        let mut patch = file.preamble.clone();
        for hunk in &file.hunks {
            patch.push_str(&hunk.raw);
        }
        Self {
            file: file.path.clone(),
            old_path: file.old_path.clone(),
            patch,
            additions: file.additions,
            deletions: file.deletions,
            status: file.status.clone(),
            binary: file.binary,
            new_file: file.new_file,
            deleted_file: file.deleted_file,
            renamed: file.rename,
            copied: file.copy,
            mode_change: file.mode_change,
            submodule: file.submodule,
            submodule_pointer: None,
            line_stageable: file.line_stageable(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffResult {
    pub files: Vec<NativeFileDiff>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitSnapshot {
    pub status: Status,
    pub unstaged: DiffResult,
    pub staged: DiffResult,
}

fn run_args(
    repo: &Path,
    args: &[String],
    stdin: Option<&[u8]>,
    limit: usize,
) -> Result<Captured, GitError> {
    let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    run_capture(repo, &refs, stdin, limit)
}

fn diff_command(staged: bool, path: Option<&str>) -> Result<Vec<String>, GitError> {
    let mut args = vec![
        "diff".to_string(),
        "--no-color".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
        format!("--unified={CONTEXT_LINES}"),
        "--src-prefix=a/".into(),
        "--dst-prefix=b/".into(),
        "--find-renames".into(),
    ];
    if staged {
        args.push("--cached".into());
    }
    if let Some(path) = path {
        let path = valid_repo_path(path)?;
        args.push("--".into());
        args.push(path.to_string());
    }
    Ok(args)
}

fn parse_diff_output(repo: &Path, captured: &Captured) -> DiffResult {
    let text = String::from_utf8_lossy(&captured.stdout);
    let parsed = parse_patch(&text);
    let mut files: Vec<NativeFileDiff> = parsed.files.iter().map(NativeFileDiff::from).collect();
    // A capped capture can stop mid-hunk; drop the last (possibly incomplete) file.
    if captured.truncated {
        files.pop();
    }
    for file in &mut files {
        if file.submodule {
            file.submodule_pointer = resolve_submodule_pointer(repo, &file.file, &file.patch);
        }
    }
    DiffResult {
        files,
        truncated: captured.truncated,
    }
}

/// Unstaged changes (worktree against index), including untracked files as new-file
/// patches. `path`, when given, is a repository-relative path.
pub fn worktree_diff(repo: &Path, path: Option<&str>) -> Result<DiffResult, GitError> {
    let args = diff_command(false, path)?;
    let captured = run_args(repo, &args, None, DIFF_BYTE_LIMIT)?;
    let mut result = parse_diff_output(repo, &captured);
    let filter = match path {
        Some(path) => Some(valid_repo_path(path)?.to_string()),
        None => None,
    };
    let untracked = untracked_paths(repo, filter.as_deref(), &mut result.truncated)?;
    let mut total = result
        .files
        .iter()
        .map(|file| file.patch.len())
        .sum::<usize>();
    for path in untracked {
        match untracked_patch(repo, &path) {
            UntrackedOutcome::Patch(patch) => {
                if total.saturating_add(patch.len()) > DIFF_BYTE_LIMIT {
                    result.truncated = true;
                    break;
                }
                total += patch.len();
                if let Some(file) = parse_file_patch(&patch) {
                    result.files.push(NativeFileDiff::from(&file));
                }
            }
            UntrackedOutcome::TooLarge => result.truncated = true,
            UntrackedOutcome::Skip => {}
        }
    }
    result
        .files
        .sort_by(|left, right| left.file.cmp(&right.file));
    Ok(result)
}

/// Read-only branch comparison metadata: the upstream of the checked-out
/// branch (when one is configured), its merge-base with `HEAD`, and the list
/// of local branches that can be picked as a base.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchBaseInfo {
    pub upstream: Option<String>,
    pub merge_base: Option<String>,
    pub branches: Vec<String>,
}

fn valid_revision(revision: &str) -> Result<&str, GitError> {
    let revision = revision.trim();
    if revision.is_empty() {
        return Err(GitError::Failed("branch base is empty".into()));
    }
    if revision.starts_with('-')
        || revision
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(GitError::Failed("branch base is invalid".into()));
    }
    Ok(revision)
}

/// Computes the merge-base of two revisions. Returns `None` when the history
/// is unrelated or either revision is missing.
pub fn merge_base(repo: &Path, left: &str, right: &str) -> Result<Option<String>, GitError> {
    let left = valid_revision(left)?;
    let right = valid_revision(right)?;
    let args = vec![
        "merge-base".to_string(),
        left.to_string(),
        right.to_string(),
    ];
    match run_args(repo, &args, None, DEFAULT_CAPTURE_BYTES) {
        Ok(captured) => {
            let text = String::from_utf8_lossy(&captured.stdout).trim().to_string();
            Ok((!text.is_empty()).then_some(text))
        }
        Err(GitError::Failed(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Detects the checked-out branch's upstream and lists local branches.
pub fn branch_base_info(repo: &Path) -> Result<BranchBaseInfo, GitError> {
    let branches = crate::repo::branches(repo)?;
    let upstream = {
        let args = vec![
            "rev-parse".to_string(),
            "--abbrev-ref".into(),
            "--symbolic-full-name".into(),
            "@{upstream}".into(),
        ];
        match run_args(repo, &args, None, DEFAULT_CAPTURE_BYTES) {
            Ok(captured) => {
                let name = String::from_utf8_lossy(&captured.stdout).trim().to_string();
                (!name.is_empty()).then_some(name)
            }
            Err(_) => None,
        }
    };
    let merge_base = match upstream.as_deref() {
        Some(upstream) => merge_base(repo, upstream, "HEAD")?,
        None => None,
    };
    Ok(BranchBaseInfo {
        upstream,
        merge_base,
        branches,
    })
}

/// Read-only diff of the current branch against the merge-base with `base`:
/// equivalent to `git diff <base>...HEAD`.
pub fn branch_diff(repo: &Path, base: &str) -> Result<DiffResult, GitError> {
    let base = valid_revision(base)?;
    let mut args = diff_command(false, None)?;
    // Drop the empty `--`-less command shape: replace the staged flag with the
    // three-dot range. `diff_command(false, None)` never adds `--cached`.
    args.push(format!("{base}...HEAD"));
    let captured = run_args(repo, &args, None, DIFF_BYTE_LIMIT)?;
    Ok(parse_diff_output(repo, &captured))
}

/// Staged changes (index against `HEAD`). Works on an unborn branch.
pub fn cached_diff(repo: &Path, path: Option<&str>) -> Result<DiffResult, GitError> {
    let args = diff_command(true, path)?;
    let captured = run_args(repo, &args, None, DIFF_BYTE_LIMIT)?;
    Ok(parse_diff_output(repo, &captured))
}

pub fn load_snapshot(repo: &Path) -> Result<GitSnapshot, GitError> {
    let status = status(repo)?;
    let unstaged = worktree_diff(repo, None)?;
    let staged = cached_diff(repo, None)?;
    Ok(GitSnapshot {
        status,
        unstaged,
        staged,
    })
}

/// Applies a patch to the index. `reverse` unstages the change described by the
/// patch. `git apply` is atomic: a stale index rejects the whole patch.
pub fn apply_cached(repo: &Path, patch: &str, reverse: bool) -> Result<(), GitError> {
    if patch.trim().is_empty() {
        return Err(GitError::Failed("patch is empty".into()));
    }
    let mut payload = patch.as_bytes().to_vec();
    if !payload.ends_with(b"\n") {
        payload.push(b'\n');
    }
    let mut args = vec![
        "apply".to_string(),
        "--cached".into(),
        "--whitespace=nowarn".into(),
        "--recount".into(),
        // Selected lines are trimmed down to their change block, which can leave
        // a hunk without context lines.
        "--unidiff-zero".into(),
    ];
    if reverse {
        args.push("-R".into());
    }
    args.push("-".into());
    run_args(repo, &args, Some(&payload), DEFAULT_CAPTURE_BYTES)?;
    Ok(())
}

/// Reads a blob. Specs are `HEAD:path` or another `rev:path`, `:path` for the
/// index, or `WORKTREE:path` for the file on disk. Missing revisions or paths
/// fall back to the worktree file when it exists.
pub fn blob(repo: &Path, spec: &str) -> Result<Vec<u8>, GitError> {
    if spec.is_empty() {
        return Err(GitError::Failed("blob spec is empty".into()));
    }
    if spec.starts_with('-') || spec.contains('\0') || spec.contains('\n') || spec.contains('\r') {
        return Err(GitError::Failed("blob spec is invalid".into()));
    }
    if let Some(path) = spec.strip_prefix("WORKTREE:") {
        return read_worktree_bytes(repo, path, BLOB_BYTE_LIMIT);
    }
    let args = vec!["cat-file".to_string(), "-p".into(), spec.to_string()];
    let captured = run_args(repo, &args, None, BLOB_BYTE_LIMIT);
    match captured {
        Ok(captured) => {
            if captured.truncated {
                return Err(GitError::TooLarge("blob", BLOB_BYTE_LIMIT));
            }
            Ok(captured.stdout)
        }
        Err(error) => {
            if let Some((_, path)) = spec.rsplit_once(':')
                && !path.is_empty()
                && let Ok(bytes) = read_worktree_bytes(repo, path, BLOB_BYTE_LIMIT)
            {
                return Ok(bytes);
            }
            Err(error)
        }
    }
}

/// Validates a repository-relative path: rejects leading `-`, control separators,
/// absolute paths and parent-directory traversal. The validated string is kept
/// as-is so literal backslashes in Unix file names survive.
pub fn valid_repo_path(path: &str) -> Result<&str, GitError> {
    let path = valid_path(path)?;
    let bytes = path.as_bytes();
    if path.starts_with('/')
        || path.starts_with('\\')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return Err(GitError::Failed(
            "file path must be relative to the repository".into(),
        ));
    }
    for part in path.split(['/', '\\']) {
        if part == ".." {
            return Err(GitError::Failed(
                "file path must stay inside the repository".into(),
            ));
        }
    }
    Ok(path)
}

/// Converts a filesystem path inside `repo` to a forward-slash repository path.
pub fn repo_relative_path(repo: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(repo).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn lexical_names(path: &Path, absolute: bool) -> Result<Vec<OsString>, GitError> {
    let mut names = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                if !absolute {
                    return Err(GitError::Failed("file path is invalid".into()));
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(GitError::Failed(
                    "file path must stay inside the repository".into(),
                ));
            }
            Component::Normal(name) => names.push(name.to_os_string()),
        }
    }
    if names.is_empty() {
        return Err(GitError::Failed("file path is invalid".into()));
    }
    Ok(names)
}

/// Resolves an absolute candidate through its parent chain, canonicalizing the
/// deepest existing ancestor (following symlinks and junctions) and requiring it
/// to stay under the canonical repository root. The final component is not
/// followed so a symlink entry inside the repository can still be addressed.
fn absolute_relative_names(root: &Path, candidate: &Path) -> Result<Vec<OsString>, GitError> {
    let outside = || GitError::Failed("file path is outside the repository".into());
    let parent = candidate.parent().ok_or_else(outside)?;
    let file_name = candidate.file_name().ok_or_else(outside)?.to_os_string();
    let mut probe = parent.to_path_buf();
    let mut trailing: Vec<OsString> = Vec::new();
    loop {
        if std::fs::symlink_metadata(&probe).is_ok() {
            break;
        }
        let Some(name) = probe.file_name().map(|name| name.to_os_string()) else {
            return Err(outside());
        };
        let Some(next) = probe.parent() else {
            return Err(outside());
        };
        trailing.push(name);
        probe = next.to_path_buf();
    }
    let canonical = std::fs::canonicalize(&probe).map_err(|_| outside())?;
    if !canonical.starts_with(root) {
        return Err(outside());
    }
    if !std::fs::metadata(&canonical).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(GitError::Failed(
            "file path parent is not a directory".into(),
        ));
    }
    let relative = canonical.strip_prefix(root).map_err(|_| outside())?;
    let mut names = Vec::new();
    for component in relative.components() {
        if let Component::Normal(name) = component {
            names.push(name.to_os_string());
        }
    }
    names.extend(trailing.into_iter().rev());
    names.push(file_name);
    Ok(names)
}

/// Validates that the parent chain of `names` stays inside `root` after
/// canonicalizing the deepest existing ancestor. Missing trailing components
/// (deleted files or directories) are allowed as long as the existing ancestor
/// is a real directory inside the repository.
fn validate_relative_names(root: &Path, names: &[OsString]) -> Result<(), GitError> {
    let Some((file_name, parent_names)) = names.split_last() else {
        return Err(GitError::Failed("file path is invalid".into()));
    };
    if file_name.is_empty() {
        return Err(GitError::Failed("file path is invalid".into()));
    }
    let mut depth = parent_names.len();
    loop {
        let mut probe = root.to_path_buf();
        for name in &parent_names[..depth] {
            probe.push(name);
        }
        if std::fs::symlink_metadata(&probe).is_ok() {
            let canonical = std::fs::canonicalize(&probe).map_err(|_| {
                GitError::Failed("file path must stay inside the repository".into())
            })?;
            if !canonical.starts_with(root) {
                return Err(GitError::Failed(
                    "file path must stay inside the repository".into(),
                ));
            }
            if !std::fs::metadata(&canonical).is_ok_and(|metadata| metadata.is_dir()) {
                return Err(GitError::Failed(
                    "file path parent is not a directory".into(),
                ));
            }
            let mut resolved = canonical;
            for name in &parent_names[depth..] {
                resolved.push(name);
            }
            resolved.push(file_name);
            if !resolved.starts_with(root) {
                return Err(GitError::Failed(
                    "file path must stay inside the repository".into(),
                ));
            }
            return Ok(());
        }
        if depth == 0 {
            return Err(GitError::Failed("repository path is unavailable".into()));
        }
        depth -= 1;
    }
}

/// Validates a repository-relative or absolute path for mutating worktree
/// operations and returns a normalized forward-slash repository-relative path.
///
/// The parent chain is canonicalized so symlinks or junctions that escape the
/// repository are rejected even when the lexical path looks contained. The final
/// component is intentionally not followed: Git operates on the entry itself for
/// staging, unstaging, restoring and cleaning, including symlink entries.
pub fn resolve_repo_path(repo: &Path, path: &str) -> Result<String, GitError> {
    let raw = valid_path(path)?;
    let root = std::fs::canonicalize(repo)
        .map_err(|_| GitError::Failed("repository path is unavailable".into()))?;
    if !std::fs::metadata(&root).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(GitError::Failed(
            "repository path is not a directory".into(),
        ));
    }
    let candidate = Path::new(raw);
    let names = if candidate.is_absolute() {
        lexical_names(candidate, true)?;
        absolute_relative_names(&root, candidate)?
    } else {
        valid_repo_path(raw)?;
        lexical_names(candidate, false)?
    };
    validate_relative_names(&root, &names)?;
    Ok(names
        .iter()
        .map(|name| name.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/"))
}

fn read_worktree_bytes(repo: &Path, path: &str, limit: usize) -> Result<Vec<u8>, GitError> {
    let path = valid_repo_path(path)?;
    let base = std::fs::canonicalize(repo)?;
    // Reject symlinks anywhere along the relative path.
    let mut probe = base.clone();
    for part in Path::new(path).components() {
        let Component::Normal(part) = part else {
            return Err(GitError::Failed("file path is invalid".into()));
        };
        probe.push(part);
        let metadata = std::fs::symlink_metadata(&probe)?;
        if metadata.file_type().is_symlink() {
            return Err(GitError::Failed(format!(
                "{path} is a symbolic link and cannot be previewed"
            )));
        }
    }
    let metadata = std::fs::metadata(&probe)?;
    if !metadata.is_file() {
        return Err(GitError::Failed(format!("{path} is not a regular file")));
    }
    if metadata.len() > limit as u64 {
        return Err(GitError::TooLarge("file", limit));
    }
    let canonical = std::fs::canonicalize(&probe)?;
    if !canonical.starts_with(&base) {
        return Err(GitError::Failed(
            "file path must stay inside the repository".into(),
        ));
    }
    let bytes = std::fs::read(&canonical)?;
    if bytes.len() > limit {
        return Err(GitError::TooLarge("file", limit));
    }
    Ok(bytes)
}

fn untracked_paths(
    repo: &Path,
    filter: Option<&str>,
    truncated: &mut bool,
) -> Result<Vec<String>, GitError> {
    let mut args = vec![
        "ls-files".to_string(),
        "--others".into(),
        "--exclude-standard".into(),
        "-z".into(),
    ];
    if let Some(filter) = filter {
        args.push("--".into());
        args.push(filter.to_string());
    }
    let captured = run_args(repo, &args, None, UNTRACKED_LIST_LIMIT)?;
    if captured.truncated {
        *truncated = true;
    }
    let text = String::from_utf8_lossy(&captured.stdout);
    let mut paths: Vec<String> = text
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect();
    paths.sort();
    Ok(paths)
}

enum UntrackedOutcome {
    Patch(String),
    TooLarge,
    Skip,
}

fn file_mode(repo: &Path, path: &str) -> &'static str {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(repo.join(path))
            && metadata.permissions().mode() & 0o111 != 0
        {
            return "100755";
        }
    }
    let _ = (repo, path);
    "100644"
}

/// First 20 bytes of the SHA-256 of `bytes` as 40 lowercase hex characters, so
/// synthetic index lines look like git object ids and change with the content.
fn content_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(40);
    for byte in digest.iter().take(20) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn untracked_patch(repo: &Path, path: &str) -> UntrackedOutcome {
    let path = match valid_repo_path(path) {
        Ok(path) => path,
        Err(_) => return UntrackedOutcome::Skip,
    };
    let metadata = match std::fs::symlink_metadata(repo.join(path)) {
        Ok(metadata) => metadata,
        Err(_) => return UntrackedOutcome::Skip,
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return UntrackedOutcome::Skip;
    }
    if metadata.len() > UNTRACKED_FILE_LIMIT as u64 {
        return UntrackedOutcome::TooLarge;
    }
    let bytes = match read_worktree_bytes(repo, path, UNTRACKED_FILE_LIMIT) {
        Ok(bytes) => bytes,
        Err(GitError::TooLarge(..)) => return UntrackedOutcome::TooLarge,
        Err(_) => return UntrackedOutcome::Skip,
    };
    let mode = file_mode(repo, path);
    let a = quote_git_path("a/", path);
    let b = quote_git_path("b/", path);
    let mut patch = format!("diff --git {a} {b}\nnew file mode {mode}\n");
    let binary =
        bytes.iter().take(8000).any(|byte| *byte == 0) || std::str::from_utf8(&bytes).is_err();
    if binary {
        // Hash the bytes into the index line so an edit to an untracked binary
        // produces a different DiffResult; the UI uses snapshot equality to
        // decide whether preview blobs and the revision are stale.
        patch.push_str(&format!("index 0000000..{}\n", content_digest(&bytes)));
        patch.push_str(&format!("Binary files /dev/null and {b} differ\n"));
        return UntrackedOutcome::Patch(patch);
    }
    patch.push_str("--- /dev/null\n");
    patch.push_str(&format!("+++ {b}\n"));
    if bytes.is_empty() {
        return UntrackedOutcome::Patch(patch);
    }
    let text = String::from_utf8_lossy(&bytes);
    let ends_with_newline = text.ends_with('\n');
    let mut lines: Vec<&str> = text.split('\n').collect();
    if ends_with_newline {
        lines.pop();
    }
    patch.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
    for line in &lines {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
    }
    if !ends_with_newline {
        patch.push_str("\\ No newline at end of file\n");
    }
    UntrackedOutcome::Patch(patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_reject_traversal_and_absolute_paths() {
        assert!(valid_repo_path("src/lib.rs").is_ok());
        assert!(valid_repo_path("-rf").is_err());
        assert!(valid_repo_path("../outside").is_err());
        assert!(valid_repo_path("a/../../b").is_err());
        assert!(valid_repo_path("/etc/passwd").is_err());
        assert!(valid_repo_path("C:/Windows/win.ini").is_err());
        assert!(valid_repo_path("bad\npath").is_err());
        assert!(valid_repo_path("bad\0path").is_err());
        assert!(valid_repo_path("..\\outside").is_err());
    }

    #[test]
    fn repo_relative_paths_use_forward_slashes() {
        let repo = Path::new("repo");
        let nested = repo.join("src").join("main.rs");
        assert_eq!(
            repo_relative_path(repo, &nested).as_deref(),
            Some("src/main.rs")
        );
        assert!(repo_relative_path(repo, Path::new("other/main.rs")).is_none());
    }
}
