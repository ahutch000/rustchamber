//! Local file-tree operations and bounded content search.
//!
//! Everything here is pure filesystem logic with no UI dependency so it can be
//! unit tested in temp directories. The UI hides these operations for remote
//! and SSH workspaces; the backend refuses them there as well.

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use crate::search::snippet_around;

/// Files larger than this are skipped by content search.
pub const MAX_CONTENT_FILE_BYTES: u64 = 1024 * 1024;
/// Maximum content-search hits returned to the palette.
pub const MAX_CONTENT_RESULTS: usize = 100;
/// Content search stops after this many seconds.
pub const MAX_CONTENT_SECONDS: f64 = 3.0;
const MAX_WALK_DEPTH: usize = 24;
const BATCH_SIZE: usize = 8;
const SKIPPED_DIRS: [&str; 3] = [".git", "target", "node_modules"];
const BINARY_SNIFF_BYTES: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentHit {
    /// Absolute path on disk.
    pub path: String,
    /// 1-based line number.
    pub line: usize,
    /// 1-based character column of the first match on the line.
    pub column: usize,
    /// One-line excerpt around the match.
    pub preview: String,
}

#[derive(Clone, Debug)]
pub struct ContentSearchOptions {
    pub root: PathBuf,
    pub query: String,
    pub include_hidden: bool,
    pub include_ignored: bool,
    pub max_file_bytes: u64,
    pub max_results: usize,
    pub max_seconds: f64,
}

impl ContentSearchOptions {
    pub fn new(root: PathBuf, query: impl Into<String>) -> Self {
        Self {
            root,
            query: query.into(),
            include_hidden: false,
            include_ignored: false,
            max_file_bytes: MAX_CONTENT_FILE_BYTES,
            max_results: MAX_CONTENT_RESULTS,
            max_seconds: MAX_CONTENT_SECONDS,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContentSearchOutcome {
    pub hits: Vec<ContentHit>,
    pub truncated: bool,
    /// Files skipped because they looked binary.
    pub skipped_binary: usize,
    /// The time cap was reached.
    pub timed_out: bool,
    /// The file-size cap skipped at least one file.
    pub skipped_large: usize,
}

/// Walks `options.root` and reports cumulative hit batches through `progress`.
/// The final callback has `done = true`. Results are capped by count, file
/// size, and elapsed time.
pub fn search_contents(
    options: &ContentSearchOptions,
    progress: &mut dyn FnMut(&[ContentHit], bool, bool),
) -> ContentSearchOutcome {
    let query = options.query.trim().to_lowercase();
    let mut outcome = ContentSearchOutcome::default();
    let root = options.root.clone();
    if query.is_empty() || !root.is_dir() {
        progress(&outcome.hits, true, false);
        return outcome;
    }
    let rules = IgnoreRules::load(&root);
    let max_results = options.max_results.max(1);
    let started = Instant::now();
    let deadline = Duration::from_secs_f64(options.max_seconds.max(0.01));
    let mut timed_out = false;
    let mut truncated = false;

    let mut stack: Vec<(PathBuf, usize)> = vec![(root.clone(), 0)];
    'walk: while let Some((dir, depth)) = stack.pop() {
        if started.elapsed() >= deadline {
            timed_out = true;
            truncated = true;
            break;
        }
        if depth > MAX_WALK_DEPTH {
            continue;
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = read
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        entries.sort();
        // Push directories in reverse so sorted order pops alphabetically.
        let mut child_dirs: Vec<PathBuf> = Vec::new();
        for path in entries {
            if started.elapsed() >= deadline {
                timed_out = true;
                truncated = true;
                break 'walk;
            }
            let Some(name) = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
            else {
                continue;
            };
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            let is_dir = metadata.is_dir();
            if !options.include_hidden && name.starts_with('.') {
                continue;
            }
            if is_dir && SKIPPED_DIRS.contains(&name.as_str()) {
                continue;
            }
            let relative = relative_slash_path(&root, &path);
            if !options.include_ignored && rules.is_ignored(&relative, is_dir) {
                continue;
            }
            if is_dir {
                child_dirs.push(path);
                continue;
            }
            if !metadata.is_file() {
                continue;
            }
            if metadata.len() > options.max_file_bytes {
                outcome.skipped_large += 1;
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let sniff = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
            if sniff.contains(&0) {
                outcome.skipped_binary += 1;
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let path_string = path.to_string_lossy().to_string();
            for (index, line) in text.lines().enumerate() {
                let line = line.strip_suffix('\r').unwrap_or(line);
                let Some(column) = find_ignore_case(line, &query) else {
                    continue;
                };
                outcome.hits.push(ContentHit {
                    path: path_string.clone(),
                    line: index + 1,
                    column: column + 1,
                    preview: snippet_around(line, &query, 140),
                });
                if outcome.hits.len() >= max_results {
                    truncated = true;
                    break 'walk;
                }
                if outcome.hits.len() % BATCH_SIZE == 0 {
                    progress(&outcome.hits, false, truncated);
                }
            }
        }
        for child in child_dirs.into_iter().rev() {
            stack.push((child, depth + 1));
        }
    }
    outcome.truncated = truncated;
    outcome.timed_out = timed_out;
    progress(&outcome.hits, true, truncated || timed_out);
    outcome
}

fn relative_slash_path(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// Returns the 0-based character column of the first case-insensitive match.
fn find_ignore_case(line: &str, lowercase_query: &str) -> Option<usize> {
    if lowercase_query.is_empty() {
        return None;
    }
    let lower: Vec<char> = line.to_lowercase().chars().collect();
    let needle: Vec<char> = lowercase_query.chars().collect();
    if needle.len() > lower.len() {
        return None;
    }
    lower
        .windows(needle.len())
        .position(|window| window == needle.as_slice())
}

/// Minimal `.gitignore` matcher used by both content search and the file tree
/// filter. Supports comments, negation (`!`), directory-only patterns
/// (trailing `/`), root anchoring (leading `/`), `*`, `**`, and `?`.
#[derive(Clone, Debug, Default)]
pub struct IgnoreRules {
    patterns: Vec<IgnorePattern>,
}

#[derive(Clone, Debug)]
struct IgnorePattern {
    pattern: String,
    negated: bool,
    dir_only: bool,
    anchored: bool,
}

impl IgnoreRules {
    pub fn from_gitignore_text(text: &str) -> Self {
        let mut patterns = Vec::new();
        for raw in text.lines() {
            let line = raw.trim_end();
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            let mut pattern = line.trim_start();
            let negated = if let Some(rest) = pattern.strip_prefix('!') {
                pattern = rest;
                true
            } else {
                false
            };
            let dir_only = pattern.ends_with('/');
            let pattern = pattern.trim_end_matches('/');
            if pattern.is_empty() {
                continue;
            }
            let anchored =
                pattern.starts_with('/') || pattern.trim_start_matches('/').contains('/');
            let pattern = pattern.trim_start_matches('/').to_string();
            patterns.push(IgnorePattern {
                pattern,
                negated,
                dir_only,
                anchored,
            });
        }
        Self { patterns }
    }

    /// Loads `<root>/.gitignore` when present.
    pub fn load(root: &Path) -> Self {
        std::fs::read_to_string(root.join(".gitignore"))
            .map(|text| Self::from_gitignore_text(&text))
            .unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// `relative` uses `/` separators and never starts with one.
    pub fn is_ignored(&self, relative: &str, is_dir: bool) -> bool {
        if relative.is_empty() || self.patterns.is_empty() {
            return false;
        }
        let mut ignored = false;
        for pattern in &self.patterns {
            if pattern.dir_only && !is_dir {
                // A directory-only pattern still ignores files inside that
                // directory, which the directory check handles when walking.
                continue;
            }
            if pattern.matches(relative) {
                ignored = !pattern.negated;
            }
        }
        ignored
    }
}

impl IgnorePattern {
    fn matches(&self, relative: &str) -> bool {
        if !self.anchored {
            // Match against the basename at any depth.
            let name = relative.rsplit('/').next().unwrap_or(relative);
            return glob_match(&self.pattern, name);
        }
        if glob_match(&self.pattern, relative) {
            return true;
        }
        // Anchored directory prefix (e.g. `build/` or `vendor/**`).
        if !self.pattern.contains('*')
            && let Some(rest) = relative.strip_prefix(self.pattern.as_str())
            && rest.starts_with('/')
        {
            return true;
        }
        false
    }
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let mut memo = vec![vec![None; text.len() + 1]; pattern.len() + 1];
    glob_match_at(&pattern, &text, 0, 0, &mut memo)
}

fn glob_match_at(
    pattern: &[char],
    text: &[char],
    mut p: usize,
    mut t: usize,
    memo: &mut [Vec<Option<bool>>],
) -> bool {
    loop {
        if p == pattern.len() {
            return t == text.len();
        }
        if p + 1 < pattern.len() && pattern[p] == '*' && pattern[p + 1] == '*' {
            // `**` matches anything, including separators.
            let mut next = p + 2;
            if next < pattern.len() && pattern[next] == '/' {
                next += 1;
            }
            if next == pattern.len() {
                return true;
            }
            for skip in t..=text.len() {
                if glob_match_at(pattern, text, next, skip, memo) {
                    return true;
                }
            }
            return false;
        }
        if pattern[p] == '*' {
            return glob_star(pattern, text, p + 1, t, memo);
        }
        if t == text.len() {
            return false;
        }
        let matched = pattern[p] == '?' && text[t] != '/' || pattern[p] == text[t];
        if !matched {
            return false;
        }
        p += 1;
        t += 1;
    }
}

fn glob_star(
    pattern: &[char],
    text: &[char],
    after_star: usize,
    start: usize,
    memo: &mut [Vec<Option<bool>>],
) -> bool {
    if let Some(value) = memo[after_star][start] {
        return value;
    }
    let mut result = glob_match_at(pattern, text, after_star, start, memo);
    if !result && start < text.len() && text[start] != '/' {
        result = glob_star(pattern, text, after_star, start + 1, memo);
    }
    memo[after_star][start] = Some(result);
    result
}

/// One local file-tree mutation requested from the file tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileTreeOp {
    CreateFile { parent: String, name: String },
    CreateFolder { parent: String, name: String },
    Rename { path: String, new_name: String },
    Delete { path: String },
}

impl FileTreeOp {
    pub fn label(&self) -> &'static str {
        match self {
            FileTreeOp::CreateFile { .. } => "New file",
            FileTreeOp::CreateFolder { .. } => "New folder",
            FileTreeOp::Rename { .. } => "Rename",
            FileTreeOp::Delete { .. } => "Delete",
        }
    }

    /// Existing path that is moved away by this operation, if any.
    pub fn removed_prefix(&self) -> Option<String> {
        match self {
            FileTreeOp::Rename { path, .. } | FileTreeOp::Delete { path } => Some(path.clone()),
            _ => None,
        }
    }

    pub fn renamed_from(&self) -> Option<String> {
        match self {
            FileTreeOp::Rename { path, .. } => Some(path.clone()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileOpDone {
    pub path: Option<String>,
    pub message: String,
    pub removed_prefix: Option<String>,
    pub renamed_from: Option<String>,
    /// Directories the tree should reload.
    pub refresh: Vec<String>,
}

fn canonical_root(root: &Path) -> Result<PathBuf, String> {
    if !root.is_dir() {
        return Err("The workspace folder is not available on this computer.".into());
    }
    std::fs::canonicalize(root).map_err(|error| format!("Could not resolve the workspace: {error}"))
}

fn has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

/// Resolves a user-supplied path inside `root`. Relative paths are joined to
/// the root; absolute paths must stay under it. `..` and symlink escapes are
/// rejected.
pub fn resolve_in_root(root: &Path, target: &str) -> Result<PathBuf, String> {
    let root = canonical_root(root)?;
    let raw = Path::new(target.trim());
    if target.trim().is_empty() {
        return Ok(root);
    }
    if has_parent_dir(raw) {
        return Err("Paths cannot contain `..`.".into());
    }
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    if !candidate.starts_with(&root) {
        return Err("That path is outside the open workspace.".into());
    }
    match std::fs::symlink_metadata(&candidate) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err("Symbolic links cannot be changed here.".into());
            }
            let canonical = std::fs::canonicalize(&candidate)
                .map_err(|error| format!("Could not resolve that path: {error}"))?;
            if !canonical.starts_with(&root) {
                return Err("That path is outside the open workspace.".into());
            }
            Ok(canonical)
        }
        Err(_) => {
            let mut ancestor = candidate.parent();
            while let Some(dir) = ancestor {
                if std::fs::symlink_metadata(dir).is_ok() {
                    let canonical = std::fs::canonicalize(dir)
                        .map_err(|error| format!("Could not resolve the parent folder: {error}"))?;
                    if !canonical.starts_with(&root) {
                        return Err("That path is outside the open workspace.".into());
                    }
                    let rest = candidate
                        .strip_prefix(dir)
                        .map_err(|_| "That path is outside the open workspace.".to_string())?;
                    return Ok(canonical.join(rest));
                }
                ancestor = dir.parent();
            }
            Err("The parent folder does not exist.".into())
        }
    }
}

/// Validates a single file or folder name typed into a prompt.
pub fn validate_entry_name(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Enter a name.".into());
    }
    if trimmed == "." || trimmed == ".." || trimmed == "/" || trimmed == "\\" {
        return Err("That name is not allowed.".into());
    }
    if trimmed.len() > 200 {
        return Err("That name is too long.".into());
    }
    if trimmed.ends_with('.') || trimmed.ends_with(' ') {
        return Err("Names cannot end with a dot or space.".into());
    }
    if trimmed
        .chars()
        .any(|character| character.is_control() || matches!(character, '/' | '\\' | '\0'))
    {
        return Err("Names cannot contain slashes or control characters.".into());
    }
    #[cfg(windows)]
    if trimmed
        .chars()
        .any(|character| matches!(character, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err("Names cannot contain < > : \" | ? or *.".into());
    }
    Ok(trimmed)
}

/// Applies one local file-tree operation under `root`.
pub fn apply_file_op(root: &Path, op: &FileTreeOp) -> Result<FileOpDone, String> {
    let root = canonical_root(root)?;
    let refresh_with = |parent: Option<&Path>| -> Vec<String> {
        let mut paths = Vec::new();
        if let Some(parent) = parent {
            let value = parent.to_string_lossy().to_string();
            if !paths.contains(&value) {
                paths.push(value);
            }
        }
        let root_string = root.to_string_lossy().to_string();
        if !paths.contains(&root_string) {
            paths.push(root_string);
        }
        paths
    };
    match op {
        FileTreeOp::CreateFile { parent, name } => {
            let name = validate_entry_name(name)?;
            let parent_path = resolve_in_root(&root, parent)?;
            if !parent_path.is_dir() {
                return Err("The target folder does not exist.".into());
            }
            let target = parent_path.join(name);
            if std::fs::symlink_metadata(&target).is_ok() {
                return Err(format!("`{name}` already exists here."));
            }
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(|error| format!("Could not create `{name}`: {error}"))?;
            Ok(FileOpDone {
                path: Some(target.to_string_lossy().to_string()),
                message: format!("Created {name}"),
                removed_prefix: None,
                renamed_from: None,
                refresh: refresh_with(Some(&parent_path)),
            })
        }
        FileTreeOp::CreateFolder { parent, name } => {
            let name = validate_entry_name(name)?;
            let parent_path = resolve_in_root(&root, parent)?;
            if !parent_path.is_dir() {
                return Err("The target folder does not exist.".into());
            }
            let target = parent_path.join(name);
            if std::fs::symlink_metadata(&target).is_ok() {
                return Err(format!("`{name}` already exists here."));
            }
            std::fs::create_dir(&target)
                .map_err(|error| format!("Could not create folder `{name}`: {error}"))?;
            Ok(FileOpDone {
                path: Some(target.to_string_lossy().to_string()),
                message: format!("Created folder {name}"),
                removed_prefix: None,
                renamed_from: None,
                refresh: refresh_with(Some(&parent_path)),
            })
        }
        FileTreeOp::Rename { path, new_name } => {
            let name = validate_entry_name(new_name)?;
            let source = resolve_in_root(&root, path)?;
            if source == root {
                return Err("The workspace folder itself cannot be renamed here.".into());
            }
            let metadata = std::fs::symlink_metadata(&source)
                .map_err(|_| "That item no longer exists.".to_string())?;
            if metadata.file_type().is_symlink() {
                return Err("Symbolic links cannot be renamed here.".into());
            }
            let parent = source
                .parent()
                .ok_or_else(|| "That item has no parent folder.".to_string())?
                .to_path_buf();
            let target = parent.join(name);
            if target == source {
                return Err("That is already its name.".into());
            }
            if std::fs::symlink_metadata(&target).is_ok() {
                return Err(format!("`{name}` already exists here."));
            }
            std::fs::rename(&source, &target)
                .map_err(|error| format!("Could not rename `{}`: {error}", source.display()))?;
            Ok(FileOpDone {
                path: Some(target.to_string_lossy().to_string()),
                message: format!("Renamed to {name}"),
                removed_prefix: Some(source.to_string_lossy().to_string()),
                renamed_from: Some(source.to_string_lossy().to_string()),
                refresh: refresh_with(Some(&parent)),
            })
        }
        FileTreeOp::Delete { path } => {
            let source = resolve_in_root(&root, path)?;
            if source == root {
                return Err("The workspace folder itself cannot be deleted here.".into());
            }
            let name = source
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| source.to_string_lossy().to_string());
            let metadata = std::fs::symlink_metadata(&source)
                .map_err(|_| "That item no longer exists.".to_string())?;
            let parent = source.parent().map(Path::to_path_buf);
            if metadata.is_dir() {
                std::fs::remove_dir_all(&source)
                    .map_err(|error| format!("Could not delete folder `{name}`: {error}"))?;
            } else {
                std::fs::remove_file(&source)
                    .map_err(|error| format!("Could not delete `{name}`: {error}"))?;
            }
            Ok(FileOpDone {
                path: None,
                message: format!("Deleted {name}"),
                removed_prefix: Some(source.to_string_lossy().to_string()),
                renamed_from: None,
                refresh: refresh_with(parent.as_deref()),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "rchamber-files-{}-{name}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn gitignore_rules_match_names_dirs_and_negation() {
        let rules = IgnoreRules::from_gitignore_text(
            "# comment\n*.log\nbuild/\n/secret.txt\ndist/**\n!keep.log\n",
        );
        assert!(rules.is_ignored("app.log", false));
        assert!(rules.is_ignored("logs/app.log", false));
        assert!(!rules.is_ignored("keep.log", false));
        assert!(rules.is_ignored("build", true));
        assert!(rules.is_ignored("secret.txt", false));
        assert!(!rules.is_ignored("nested/secret.txt", false));
        assert!(rules.is_ignored("dist/app.js", false));
        assert!(!rules.is_ignored("src/main.rs", false));
    }

    #[test]
    fn content_search_finds_matches_respects_toggles_and_caps() {
        let root = temp_root("content");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(
            root.join("src/main.rs"),
            "fn main() {\n    println!(\"needle here\");\n}\n",
        )
        .unwrap();
        std::fs::write(root.join("target/out.txt"), "needle in build output\n").unwrap();
        std::fs::write(root.join(".hidden/note.txt"), "needle hidden\n").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(root.join("ignored.txt"), "needle ignored\n").unwrap();
        std::fs::write(root.join("binary.dat"), b"needle\0binary").unwrap();

        let mut options = ContentSearchOptions::new(root.clone(), "NEEDLE");
        let mut batches = 0usize;
        let outcome = search_contents(&options, &mut |_, _, _| batches += 1);
        assert!(batches >= 1);
        assert_eq!(outcome.hits.len(), 1);
        assert!(outcome.hits[0].path.ends_with("main.rs"));
        assert_eq!(outcome.hits[0].line, 2);
        assert!(outcome.hits[0].preview.contains("needle here"));
        assert_eq!(outcome.skipped_binary, 1);

        options.include_hidden = true;
        options.include_ignored = true;
        let outcome = search_contents(&options, &mut |_, _, _| {});
        assert_eq!(outcome.hits.len(), 3);
        assert!(
            outcome
                .hits
                .iter()
                .any(|hit| hit.path.ends_with("ignored.txt"))
        );
        assert!(
            outcome
                .hits
                .iter()
                .any(|hit| hit.path.ends_with("note.txt"))
        );
        // `target` stays skipped even with ignored files enabled.
        assert!(!outcome.hits.iter().any(|hit| hit.path.contains("target")));

        options.max_results = 1;
        let outcome = search_contents(&options, &mut |_, _, _| {});
        assert_eq!(outcome.hits.len(), 1);
        assert!(outcome.truncated);
    }

    #[test]
    fn content_search_skips_large_files() {
        let root = temp_root("large");
        std::fs::write(root.join("big.txt"), "needle ".repeat(200)).unwrap();
        let mut options = ContentSearchOptions::new(root, "needle");
        options.max_file_bytes = 64;
        let outcome = search_contents(&options, &mut |_, _, _| {});
        assert!(outcome.hits.is_empty());
        assert_eq!(outcome.skipped_large, 1);
    }

    #[test]
    fn entry_names_reject_traversal_and_separators() {
        assert_eq!(validate_entry_name(" notes.md "), Ok("notes.md"));
        assert!(validate_entry_name("").is_err());
        assert!(validate_entry_name("..").is_err());
        assert!(validate_entry_name("a/b").is_err());
        assert!(validate_entry_name("a\\b").is_err());
        assert!(validate_entry_name("bad\nname").is_err());
        assert!(validate_entry_name("trailing.").is_err());
    }

    #[test]
    fn resolve_in_root_rejects_parent_and_outside_paths() {
        let root = temp_root("resolve");
        std::fs::write(root.join("inside.txt"), "ok").unwrap();
        assert!(resolve_in_root(&root, "inside.txt").is_ok());
        assert!(resolve_in_root(&root, "").is_ok());
        assert!(resolve_in_root(&root, "../escape.txt").is_err());
        assert!(resolve_in_root(&root, "sub/../../escape.txt").is_err());
        let outside = root.parent().unwrap().join("outside.txt");
        assert!(resolve_in_root(&root, &outside.to_string_lossy()).is_err());
    }

    #[test]
    fn create_rename_delete_round_trip_inside_root() {
        let root = temp_root("ops");
        let created = apply_file_op(
            &root,
            &FileTreeOp::CreateFolder {
                parent: root.to_string_lossy().to_string(),
                name: "docs".into(),
            },
        )
        .unwrap();
        let docs = PathBuf::from(created.path.clone().unwrap());
        assert!(docs.is_dir());

        let file = apply_file_op(
            &root,
            &FileTreeOp::CreateFile {
                parent: docs.to_string_lossy().to_string(),
                name: "plan.md".into(),
            },
        )
        .unwrap();
        let plan = PathBuf::from(file.path.clone().unwrap());
        assert!(plan.is_file());
        assert!(file.refresh.contains(&docs.to_string_lossy().to_string()));

        // Duplicate creation is refused.
        assert!(
            apply_file_op(
                &root,
                &FileTreeOp::CreateFile {
                    parent: docs.to_string_lossy().to_string(),
                    name: "plan.md".into(),
                },
            )
            .is_err()
        );

        let renamed = apply_file_op(
            &root,
            &FileTreeOp::Rename {
                path: plan.to_string_lossy().to_string(),
                new_name: "roadmap.md".into(),
            },
        )
        .unwrap();
        let roadmap = PathBuf::from(renamed.path.clone().unwrap());
        assert!(roadmap.is_file());
        assert!(!plan.exists());
        assert_eq!(
            renamed.removed_prefix.as_deref(),
            Some(plan.to_string_lossy().as_ref())
        );

        let deleted = apply_file_op(
            &root,
            &FileTreeOp::Delete {
                path: roadmap.to_string_lossy().to_string(),
            },
        )
        .unwrap();
        assert!(!roadmap.exists());
        assert!(deleted.message.contains("roadmap.md"));

        // Deleting the workspace root itself is refused.
        assert!(
            apply_file_op(
                &root,
                &FileTreeOp::Delete {
                    path: root.to_string_lossy().to_string(),
                },
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
