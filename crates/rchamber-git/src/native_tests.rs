use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use crate::patch::{FilePatch, HunkLineKind};
use crate::{
    GitError, apply_cached, blob, cached_diff, parse_file_patch, select_hunk_patch,
    select_lines_patch, worktree_diff,
};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["config", "user.email", "test@example.com"]);
    git(dir.path(), &["config", "user.name", "Test"]);
    git(dir.path(), &["config", "core.autocrlf", "false"]);
    git(dir.path(), &["config", "core.safecrlf", "false"]);
    dir
}

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", message]);
}

fn write(dir: &Path, path: &str, content: &str) {
    let full = dir.join(path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(full, content).unwrap();
}

fn index_text(dir: &Path, path: &str) -> Option<String> {
    if !git_ok(dir, &["cat-file", "-e", &format!(":{path}")]) {
        return None;
    }
    Some(String::from_utf8(blob(dir, &format!(":{path}")).unwrap()).unwrap())
}

fn find_line(file: &FilePatch, kind: HunkLineKind, text: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for (hunk_index, hunk) in file.hunks.iter().enumerate() {
        for (line_index, line) in hunk.lines.iter().enumerate() {
            if line.kind == kind && line.text == text {
                found.push((hunk_index, line_index));
            }
        }
    }
    found
}

#[test]
fn hunk_staging_and_unstaging_round_trip() {
    let dir = repo();
    let root = dir.path();
    let original = (1..=14)
        .map(|line| format!("line {line:02}\n"))
        .collect::<String>();
    write(root, "many.txt", &original);
    commit_all(root, "init");
    let edited = original
        .replace("line 02\n", "LINE TWO\n")
        .replace("line 13\n", "LINE THIRTEEN\n");
    write(root, "many.txt", &edited);

    let unstaged = worktree_diff(root, None).unwrap();
    assert!(!unstaged.truncated);
    assert_eq!(unstaged.files.len(), 1);
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    assert_eq!(file.hunks.len(), 2);
    assert!(file.line_stageable());

    let first = select_hunk_patch(&file, 0, false).unwrap();
    apply_cached(root, &first, false).unwrap();
    let index = index_text(root, "many.txt").unwrap();
    assert!(index.contains("LINE TWO\n"));
    assert!(index.contains("line 13\n"));
    assert!(!index.contains("LINE THIRTEEN"));

    let staged = cached_diff(root, None).unwrap();
    assert_eq!(staged.files.len(), 1);
    assert_eq!(staged.files[0].additions, 1);
    assert_eq!(staged.files[0].deletions, 1);
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    assert_eq!(staged_file.hunks.len(), 1);
    let unstage = select_hunk_patch(&staged_file, 0, true).unwrap();
    apply_cached(root, &unstage, true).unwrap();
    assert_eq!(index_text(root, "many.txt").unwrap(), original);
    assert!(cached_diff(root, None).unwrap().files.is_empty());

    // Stage the remaining second hunk and leave it staged, then unstage it.
    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    apply_cached(root, &select_hunk_patch(&file, 1, false).unwrap(), false).unwrap();
    let staged = cached_diff(root, None).unwrap();
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    assert!(blob(root, ":many.txt").unwrap().ends_with(b"line 14\n"));
    let index = index_text(root, "many.txt").unwrap();
    assert!(index.contains("LINE THIRTEEN"));
    assert!(!index.contains("LINE TWO"));
    apply_cached(
        root,
        &select_hunk_patch(&staged_file, 0, true).unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(index_text(root, "many.txt").unwrap(), original);
}

#[test]
fn line_selection_stages_and_unstages_only_selected_lines() {
    let dir = repo();
    let root = dir.path();
    write(root, "code.txt", "one\ntwo\nthree\nfour\nfive\n");
    commit_all(root, "init");
    write(root, "code.txt", "one\nTWO\nTHREE\nfour\nfive\nsix\n");

    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "THREE"));
    selected.extend(find_line(&file, HunkLineKind::Added, "six"));
    assert_eq!(selected.len(), 2);
    let patch = select_lines_patch(&file, &selected, false).unwrap();
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(
        index_text(root, "code.txt").unwrap(),
        "one\ntwo\nthree\nTHREE\nfour\nfive\nsix\n"
    );

    // Worktree still has the unselected replacement for "two".
    let staged = cached_diff(root, None).unwrap();
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&staged_file, HunkLineKind::Added, "THREE"));
    let patch = select_lines_patch(&staged_file, &selected, true).unwrap();
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(
        index_text(root, "code.txt").unwrap(),
        "one\ntwo\nthree\nfour\nfive\nsix\n"
    );

    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    // Select only the removal of "two": it must stage the deletion but not the addition.
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Removed, "two"));
    let patch = select_lines_patch(&file, &selected, false).unwrap();
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(
        index_text(root, "code.txt").unwrap(),
        "one\nthree\nfour\nfive\nsix\n"
    );
}

#[test]
fn reverse_selection_across_hunks_with_line_delta_unstages_only_selected_lines() {
    let dir = repo();
    let root = dir.path();
    let original = (1..=12)
        .map(|line| format!("line {line:02}\n"))
        .collect::<String>();
    write(root, "multi.txt", &original);
    commit_all(root, "init");
    let edited = original
        .replace("line 01\n", "line 01\ninserted a\ninserted b\n")
        .replace("line 11\n", "line 11 changed\n");
    write(root, "multi.txt", &edited);
    git(root, &["add", "multi.txt"]);

    let staged = cached_diff(root, None).unwrap();
    let file = parse_file_patch(&staged.files[0].patch).unwrap();
    assert_eq!(file.hunks.len(), 2);
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "inserted a"));
    selected.extend(find_line(&file, HunkLineKind::Removed, "line 11"));
    selected.extend(find_line(&file, HunkLineKind::Added, "line 11 changed"));
    assert_eq!(selected.len(), 3);
    let patch = select_lines_patch(&file, &selected, true).unwrap();
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(
        index_text(root, "multi.txt").unwrap(),
        original.replace("line 01\n", "line 01\ninserted b\n")
    );
}

#[test]
fn staged_new_file_on_unborn_branch_can_be_partially_unstaged() {
    let dir = repo();
    let root = dir.path();
    write(root, "first.txt", "alpha\nbeta\ngamma\n");
    git(root, &["add", "first.txt"]);
    let staged = cached_diff(root, None).unwrap();
    assert_eq!(staged.files.len(), 1);
    let file = parse_file_patch(&staged.files[0].patch).unwrap();
    assert!(file.new_file);
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "beta"));
    let patch = select_lines_patch(&file, &selected, true).unwrap();
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(index_text(root, "first.txt").unwrap(), "alpha\ngamma\n");
    assert_eq!(worktree_diff(root, None).unwrap().files.len(), 1);
}

#[test]
fn partial_new_file_staging_and_unstaging_round_trip() {
    let dir = repo();
    let root = dir.path();
    write(root, "seed.txt", "seed\n");
    commit_all(root, "init");
    write(root, "fresh.txt", "alpha\nbeta\ngamma\n");

    let unstaged = worktree_diff(root, None).unwrap();
    let fresh = unstaged
        .files
        .iter()
        .find(|file| file.file == "fresh.txt")
        .expect("untracked file listed");
    assert!(fresh.new_file);
    assert_eq!(fresh.status, "added");
    assert!(fresh.line_stageable);
    let file = parse_file_patch(&fresh.patch).unwrap();
    assert_eq!(file.hunks.len(), 1);

    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "alpha"));
    selected.extend(find_line(&file, HunkLineKind::Added, "gamma"));
    let patch = select_lines_patch(&file, &selected, false).unwrap();
    assert!(patch.contains("new file mode 100644"));
    assert!(patch.contains("--- /dev/null"));
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(index_text(root, "fresh.txt").unwrap(), "alpha\ngamma\n");

    let staged = cached_diff(root, None).unwrap();
    assert_eq!(staged.files.len(), 1);
    assert!(staged.files[0].new_file);
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&staged_file, HunkLineKind::Added, "gamma"));
    let patch = select_lines_patch(&staged_file, &selected, true).unwrap();
    assert!(!patch.contains("new file mode"));
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(index_text(root, "fresh.txt").unwrap(), "alpha\n");

    let staged = cached_diff(root, None).unwrap();
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&staged_file, HunkLineKind::Added, "alpha"));
    let patch = select_lines_patch(&staged_file, &selected, true).unwrap();
    apply_cached(root, &patch, true).unwrap();
    assert!(index_text(root, "fresh.txt").is_none());
    assert!(cached_diff(root, None).unwrap().files.is_empty());
}

#[test]
fn partial_deletion_staging_and_unstaging_round_trip() {
    let dir = repo();
    let root = dir.path();
    write(root, "bye.txt", "one\ntwo\nthree\nfour\n");
    commit_all(root, "init");
    std::fs::remove_file(root.join("bye.txt")).unwrap();

    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    assert!(file.deleted_file);
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Removed, "two"));
    let patch = select_lines_patch(&file, &selected, false).unwrap();
    assert!(patch.contains("--- a/bye.txt\n+++ b/bye.txt"));
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(index_text(root, "bye.txt").unwrap(), "one\nthree\nfour\n");

    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    let all = select_hunk_patch(&file, 0, false).unwrap();
    assert!(all.contains("deleted file mode 100644"));
    apply_cached(root, &all, false).unwrap();
    assert!(index_text(root, "bye.txt").is_none());

    // Unstage a single deleted line from a staged full deletion.
    let staged = cached_diff(root, None).unwrap();
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&staged_file, HunkLineKind::Removed, "three"));
    let patch = select_lines_patch(&staged_file, &selected, true).unwrap();
    assert!(patch.contains("deleted file mode 100644"));
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(index_text(root, "bye.txt").unwrap(), "three\n");

    // Unstage the rest: the index returns to the original file content.
    let staged = cached_diff(root, None).unwrap();
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    for (hunk_index, hunk) in staged_file.hunks.iter().enumerate() {
        for (line_index, line) in hunk.lines.iter().enumerate() {
            if line.kind == HunkLineKind::Removed {
                selected.insert((hunk_index, line_index));
            }
        }
    }
    let patch = select_lines_patch(&staged_file, &selected, true).unwrap();
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(
        index_text(root, "bye.txt").unwrap(),
        "one\ntwo\nthree\nfour\n"
    );
    assert!(cached_diff(root, None).unwrap().files.is_empty());
}

#[test]
fn crlf_line_selection_round_trips_without_mangling_bytes() {
    let dir = repo();
    let root = dir.path();
    write(root, "win.txt", "a\r\nb\r\nc\r\n");
    commit_all(root, "init");
    write(root, "win.txt", "a\r\nB\r\nc\r\n");

    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    assert!(file.hunks[0].lines.iter().any(|line| line.text == "B\r"));
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "B\r"));
    let patch = select_lines_patch(&file, &selected, false).unwrap();
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(index_text(root, "win.txt").unwrap(), "a\r\nb\r\nB\r\nc\r\n");

    // Reverse-selecting the added line should drop it and restore the CRLF file.
    let staged = cached_diff(root, None).unwrap();
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&staged_file, HunkLineKind::Added, "B\r"));
    let patch = select_lines_patch(&staged_file, &selected, true).unwrap();
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(index_text(root, "win.txt").unwrap(), "a\r\nb\r\nc\r\n");
}

#[test]
fn missing_trailing_newline_is_preserved_when_staging_or_unstaging() {
    let dir = repo();
    let root = dir.path();
    write(root, "eof.txt", "x\ny");
    commit_all(root, "init");
    write(root, "eof.txt", "x\ny\nz\n");

    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "z"));
    let patch = select_lines_patch(&file, &selected, false).unwrap();
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(index_text(root, "eof.txt").unwrap(), "x\ny\nz\n");

    let staged = cached_diff(root, None).unwrap();
    let staged_file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&staged_file, HunkLineKind::Added, "z"));
    let patch = select_lines_patch(&staged_file, &selected, true).unwrap();
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(index_text(root, "eof.txt").unwrap(), "x\ny\n");

    // Whole-hunk staging from the worktree remains exact.
    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    let patch = select_hunk_patch(&file, 0, false).unwrap();
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(index_text(root, "eof.txt").unwrap(), "x\ny\nz\n");
}

#[test]
fn untracked_binary_and_text_files_are_listed_and_binary_is_not_line_stageable() {
    let dir = repo();
    let root = dir.path();
    write(root, "seed.txt", "seed\n");
    commit_all(root, "init");
    std::fs::write(root.join("data.bin"), [0u8, 1, 2, 3, 0xff, 0xfe]).unwrap();
    std::fs::write(root.join("blob.bin"), [0u8, 9, 8, 7]).unwrap();
    write(root, "note.txt", "hello\nworld\n");

    let unstaged = worktree_diff(root, None).unwrap();
    let data = unstaged
        .files
        .iter()
        .find(|file| file.file == "data.bin")
        .unwrap();
    assert!(data.binary);
    assert!(data.new_file);
    assert!(!data.line_stageable);
    assert!(
        data.patch
            .contains("Binary files /dev/null and b/data.bin differ")
    );
    let note = unstaged
        .files
        .iter()
        .find(|file| file.file == "note.txt")
        .unwrap();
    assert!(!note.binary);
    assert_eq!(note.additions, 2);
    assert!(note.line_stageable);

    // Binary tracked modification.
    write(root, "tracked.bin", "text first\n");
    commit_all(root, "binary");
    std::fs::write(root.join("tracked.bin"), [0u8, 0u8, 1, 2]).unwrap();
    let unstaged = worktree_diff(root, None).unwrap();
    let tracked = unstaged
        .files
        .iter()
        .find(|file| file.file == "tracked.bin")
        .unwrap();
    assert!(tracked.binary);
    assert!(!tracked.new_file);
    assert!(!tracked.line_stageable);
    assert!(tracked.patch.contains("Binary files"));
    assert!(
        crate::parse_file_patch(&tracked.patch)
            .unwrap()
            .hunks
            .is_empty()
    );
}

#[test]
fn stale_patch_fails_atomically_and_leaves_the_index_untouched() {
    let dir = repo();
    let root = dir.path();
    write(root, "stale.txt", "a\nb\nc\nd\ne\nf\n");
    commit_all(root, "init");
    write(root, "stale.txt", "a\nB\nc\nd\nE\nf\n");
    let unstaged = worktree_diff(root, None).unwrap();
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "B"));
    selected.extend(find_line(&file, HunkLineKind::Removed, "b"));
    let patch = select_lines_patch(&file, &selected, false).unwrap();

    // Someone else stages a conflicting version of the selected line first.
    write(root, "stale.txt", "a\nX\nc\nd\ne\nf\n");
    git(root, &["add", "stale.txt"]);
    let staged_before = index_text(root, "stale.txt").unwrap();
    let error = apply_cached(root, &patch, false).unwrap_err();
    assert!(matches!(error, GitError::Failed(_)));
    assert_eq!(index_text(root, "stale.txt").unwrap(), staged_before);
}

#[test]
fn paths_with_spaces_are_parsed_staged_and_read() {
    let dir = repo();
    let root = dir.path();
    write(root, "dir with space/my file.txt", "one\ntwo\n");
    commit_all(root, "init");
    write(root, "dir with space/my file.txt", "one\nTWO\n");

    let unstaged = worktree_diff(root, None).unwrap();
    assert_eq!(unstaged.files[0].file, "dir with space/my file.txt");
    let file = parse_file_patch(&unstaged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "TWO"));
    selected.extend(find_line(&file, HunkLineKind::Removed, "two"));
    let patch = select_lines_patch(&file, &selected, false).unwrap();
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(
        index_text(root, "dir with space/my file.txt").unwrap(),
        "one\nTWO\n"
    );
    assert_eq!(
        blob(root, "WORKTREE:dir with space/my file.txt").unwrap(),
        b"one\nTWO\n"
    );
    assert_eq!(
        blob(root, "HEAD:dir with space/my file.txt").unwrap(),
        b"one\ntwo\n"
    );
}

#[cfg(unix)]
#[test]
fn unix_backslash_filenames_round_trip_through_quoted_diff_paths() {
    let dir = repo();
    let root = dir.path();
    let path = "dir/back\\slash.txt";
    write(root, path, "one\ntwo\n");
    commit_all(root, "init");
    write(root, path, "one\nTWO\n");

    let unstaged = worktree_diff(root, None).unwrap();
    let entry = unstaged
        .files
        .iter()
        .find(|file| file.file == path)
        .expect("backslash path parsed");
    let file = parse_file_patch(&entry.patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Added, "TWO"));
    selected.extend(find_line(&file, HunkLineKind::Removed, "two"));
    let patch = select_lines_patch(&file, &selected, false).unwrap();
    apply_cached(root, &patch, false).unwrap();
    assert_eq!(index_text(root, path).unwrap(), "one\nTWO\n");
    assert_eq!(
        blob(root, "WORKTREE:dir/back\\slash.txt").unwrap(),
        b"one\nTWO\n"
    );
}

#[test]
fn rename_and_mode_only_changes_are_not_line_stageable() {
    let dir = repo();
    let root = dir.path();
    write(root, "old.txt", "same content\nsecond line\n");
    commit_all(root, "init");
    git(root, &["mv", "old.txt", "new.txt"]);
    let staged = cached_diff(root, None).unwrap();
    let entry = staged
        .files
        .iter()
        .find(|file| file.file == "new.txt")
        .expect("renamed file");
    assert_eq!(entry.status, "renamed");
    assert!(entry.renamed);
    assert!(!entry.line_stageable);
    let file = parse_file_patch(&entry.patch).unwrap();
    assert_eq!(file.old_path.as_deref(), Some("old.txt"));
    assert!(select_hunk_patch(&file, 0, false).is_none());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode_repo = repo();
        write(mode_repo.path(), "run.sh", "#!/bin/sh\necho hi\n");
        commit_all(mode_repo.path(), "init");
        let script = mode_repo.path().join("run.sh");
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).unwrap();
        let unstaged = worktree_diff(mode_repo.path(), None).unwrap();
        let entry = unstaged
            .files
            .iter()
            .find(|file| file.file == "run.sh")
            .expect("mode change listed");
        assert!(entry.mode_change);
        assert!(!entry.line_stageable);
        assert_eq!(entry.status, "mode");
    }
}

#[test]
fn blob_reads_head_index_worktree_and_falls_back_to_the_worktree() {
    let dir = repo();
    let root = dir.path();
    write(root, "doc.txt", "committed\n");
    commit_all(root, "init");
    write(root, "doc.txt", "staged\n");
    git(root, &["add", "doc.txt"]);
    write(root, "doc.txt", "worktree\n");
    write(root, "untracked.txt", "fresh\n");

    assert_eq!(blob(root, "HEAD:doc.txt").unwrap(), b"committed\n");
    assert_eq!(blob(root, ":doc.txt").unwrap(), b"staged\n");
    assert_eq!(blob(root, "WORKTREE:doc.txt").unwrap(), b"worktree\n");
    // Index has no untracked path; fall back to the file on disk.
    assert_eq!(blob(root, ":untracked.txt").unwrap(), b"fresh\n");
    assert_eq!(blob(root, "HEAD:untracked.txt").unwrap(), b"fresh\n");
    assert!(blob(root, "WORKTREE:missing.txt").is_err());
    assert!(blob(root, "WORKTREE:../outside.txt").is_err());
    assert!(blob(root, "-p").is_err());
    assert!(blob(root, "").is_err());
}

#[test]
fn unstaging_mid_file_deletion_hunk_and_selected_line_restores_position() {
    let dir = repo();
    let root = dir.path();
    write(root, "five.txt", "one\ntwo\nthree\nfour\nfive\n");
    commit_all(root, "init");
    write(root, "five.txt", "one\ntwo\nfour\nfive\n");
    git(root, &["add", "five.txt"]);

    // Unstage hunk: the hunk only contains the removed line after trimming.
    let staged = cached_diff(root, None).unwrap();
    let file = parse_file_patch(&staged.files[0].patch).unwrap();
    let hunk_patch = select_hunk_patch(&file, 0, true).unwrap();
    assert!(
        hunk_patch.contains("@@ -3,1 +2,0 @@"),
        "unexpected hunk header:\n{hunk_patch}"
    );
    apply_cached(root, &hunk_patch, true).unwrap();
    assert_eq!(
        index_text(root, "five.txt").unwrap(),
        "one\ntwo\nthree\nfour\nfive\n"
    );

    // Stage again and unstage only the selected removed line.
    git(root, &["add", "five.txt"]);
    let staged = cached_diff(root, None).unwrap();
    let file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Removed, "three"));
    let line_patch = select_lines_patch(&file, &selected, true).unwrap();
    assert_eq!(line_patch, hunk_patch);
    apply_cached(root, &line_patch, true).unwrap();
    assert_eq!(
        index_text(root, "five.txt").unwrap(),
        "one\ntwo\nthree\nfour\nfive\n"
    );
}

#[test]
fn unstaging_first_line_deletion_restores_file_start() {
    let dir = repo();
    let root = dir.path();
    write(root, "top.txt", "alpha\nbeta\ngamma\n");
    commit_all(root, "init");
    write(root, "top.txt", "beta\ngamma\n");
    git(root, &["add", "top.txt"]);
    let staged = cached_diff(root, None).unwrap();
    let file = parse_file_patch(&staged.files[0].patch).unwrap();
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Removed, "alpha"));
    let patch = select_lines_patch(&file, &selected, true).unwrap();
    assert!(patch.contains("@@ -1,1 +0,0 @@"), "patch:\n{patch}");
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(index_text(root, "top.txt").unwrap(), "alpha\nbeta\ngamma\n");
}

#[test]
fn unstaging_multiple_mid_file_deletion_hunks_restores_positions() {
    let dir = repo();
    let root = dir.path();
    let original = (1..=12)
        .map(|line| format!("line {line:02}\n"))
        .collect::<String>();
    write(root, "many.txt", &original);
    commit_all(root, "init");
    let edited = original.replace("line 02\n", "").replace("line 11\n", "");
    write(root, "many.txt", &edited);
    git(root, &["add", "many.txt"]);

    let staged = cached_diff(root, None).unwrap();
    let file = parse_file_patch(&staged.files[0].patch).unwrap();
    assert_eq!(file.hunks.len(), 2);
    let mut selected = BTreeSet::new();
    selected.extend(find_line(&file, HunkLineKind::Removed, "line 02"));
    selected.extend(find_line(&file, HunkLineKind::Removed, "line 11"));
    assert_eq!(selected.len(), 2);
    let patch = select_lines_patch(&file, &selected, true).unwrap();
    assert!(patch.contains("@@ -2,1 +1,0 @@"), "patch:\n{patch}");
    assert!(patch.contains("@@ -11,1 +9,0 @@"), "patch:\n{patch}");
    apply_cached(root, &patch, true).unwrap();
    assert_eq!(index_text(root, "many.txt").unwrap(), original);
}

#[test]
fn paths_containing_b_slash_survive_diff_headers() {
    let dir = repo();
    let root = dir.path();
    write(root, "dir/x b/notes.txt", "one\ntwo\n");
    commit_all(root, "init");
    write(root, "dir/x b/notes.txt", "one\nTWO\n");
    let unstaged = worktree_diff(root, None).unwrap();
    let entry = unstaged
        .files
        .iter()
        .find(|file| file.file == "dir/x b/notes.txt")
        .expect("modified path");
    assert_eq!(entry.status, "modified");

    git(root, &["add", "dir/x b/notes.txt"]);
    std::fs::remove_file(root.join("dir/x b/notes.txt")).unwrap();
    let unstaged = worktree_diff(root, None).unwrap();
    let entry = unstaged
        .files
        .iter()
        .find(|file| file.file == "dir/x b/notes.txt")
        .expect("deleted path");
    assert_eq!(entry.status, "deleted");
    git(root, &["add", "-A"]);
    let staged = cached_diff(root, None).unwrap();
    let entry = staged
        .files
        .iter()
        .find(|file| file.file == "dir/x b/notes.txt")
        .expect("staged deletion");
    assert!(entry.deleted_file);

    write(root, "plain.txt", "content\n");
    commit_all(root, "plain");
    git(root, &["mv", "plain.txt", "dir/x b/renamed.txt"]);
    let staged = cached_diff(root, None).unwrap();
    let entry = staged
        .files
        .iter()
        .find(|file| file.file == "dir/x b/renamed.txt")
        .expect("renamed path");
    assert_eq!(entry.old_path.as_deref(), Some("plain.txt"));
    assert_eq!(entry.status, "renamed");
}

#[test]
fn untracked_binary_patch_changes_with_content() {
    let dir = repo();
    let root = dir.path();
    write(root, "seed.txt", "seed\n");
    commit_all(root, "init");

    std::fs::write(root.join("blob.bin"), [0u8, 1, 2, 3, 4]).unwrap();
    let first = worktree_diff(root, None).unwrap();
    let first_entry = first
        .files
        .iter()
        .find(|file| file.file == "blob.bin")
        .unwrap();
    assert!(first_entry.patch.contains("index 0000000.."));
    assert!(!first_entry.patch.contains("index 0000000..0000000"));
    assert!(!first_entry.line_stageable);

    // Same size, different bytes: the synthetic index hash must change.
    std::fs::write(root.join("blob.bin"), [0u8, 9, 8, 7, 6]).unwrap();
    let second = worktree_diff(root, None).unwrap();
    let second_entry = second
        .files
        .iter()
        .find(|file| file.file == "blob.bin")
        .unwrap();
    assert_ne!(first_entry.patch, second_entry.patch);
    assert_ne!(first, second);

    // Rewriting the same bytes reproduces the same patch.
    std::fs::write(root.join("blob.bin"), [0u8, 1, 2, 3, 4]).unwrap();
    let third = worktree_diff(root, None).unwrap();
    let third_entry = third
        .files
        .iter()
        .find(|file| file.file == "blob.bin")
        .unwrap();
    assert_eq!(first_entry.patch, third_entry.patch);
}

#[test]
fn action_paths_stay_inside_the_repository() {
    let dir = repo();
    let root = dir.path();
    write(root, "inside.txt", "inside\n");
    commit_all(root, "init");

    assert!(crate::resolve_repo_path(root, "../outside.txt").is_err());
    assert!(crate::stage(root, "../outside.txt").is_err());
    assert!(crate::resolve_repo_path(root, "dir/../../outside.txt").is_err());

    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("secret.txt");
    std::fs::write(&outside_file, "secret\n").unwrap();
    let outside_text = outside_file.to_string_lossy().to_string();
    assert!(crate::resolve_repo_path(root, &outside_text).is_err());
    assert!(crate::stage(root, &outside_text).is_err());
    assert!(crate::discard(root, &outside_text, false).is_err());
    assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "secret\n");
    assert!(cached_diff(root, None).unwrap().files.is_empty());

    assert_eq!(
        crate::resolve_repo_path(root, "./inside.txt").unwrap(),
        "inside.txt"
    );
    assert_eq!(
        crate::resolve_repo_path(root, &root.join("inside.txt").to_string_lossy()).unwrap(),
        "inside.txt"
    );

    // A deleted tracked file no longer exists on disk; the nearest existing
    // ancestor is validated and staging the deletion still works.
    write(root, "gone.txt", "gone\n");
    commit_all(root, "add gone");
    let deleted = root.join("gone.txt");
    std::fs::remove_file(&deleted).unwrap();
    assert_eq!(
        crate::resolve_repo_path(root, "gone.txt").unwrap(),
        "gone.txt"
    );
    assert_eq!(
        crate::resolve_repo_path(root, &deleted.to_string_lossy()).unwrap(),
        "gone.txt"
    );
    crate::stage(root, "gone.txt").unwrap();
    assert!(
        cached_diff(root, None)
            .unwrap()
            .files
            .iter()
            .any(|file| file.file == "gone.txt" && file.status == "deleted")
    );
}

#[cfg(unix)]
#[test]
fn symlinked_directory_escaping_the_repository_is_rejected() {
    use std::os::unix::fs::symlink;

    let dir = repo();
    let root = dir.path();
    write(root, "inside.txt", "inside\n");
    commit_all(root, "init");
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "secret\n").unwrap();
    symlink(outside.path(), root.join("escape")).unwrap();

    let via_link = "escape/secret.txt";
    let absolute = root.join("escape").join("secret.txt");
    assert!(crate::resolve_repo_path(root, via_link).is_err());
    assert!(crate::stage(root, via_link).is_err());
    assert!(crate::discard(root, via_link, false).is_err());
    assert!(crate::resolve_repo_path(root, &absolute.to_string_lossy()).is_err());
    assert!(crate::stage(root, &absolute.to_string_lossy()).is_err());
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "secret\n");
    assert!(cached_diff(root, None).unwrap().files.is_empty());

    // A symlink entry itself (final component) can still be staged; Git records
    // the link target and never touches the file it points at.
    symlink("inside.txt", root.join("alias")).unwrap();
    crate::stage(root, "alias").unwrap();
    assert!(
        cached_diff(root, None)
            .unwrap()
            .files
            .iter()
            .any(|file| file.file == "alias")
    );
}

#[cfg(unix)]
#[test]
fn symlink_target_changes_are_not_line_stageable() {
    use std::os::unix::fs::symlink;

    let dir = repo();
    let root = dir.path();
    write(root, "target-a.txt", "a\n");
    write(root, "target-b.txt", "b\n");
    symlink("target-a.txt", root.join("link")).unwrap();
    commit_all(root, "init");
    std::fs::remove_file(root.join("link")).unwrap();
    symlink("target-b.txt", root.join("link")).unwrap();

    let unstaged = worktree_diff(root, None).unwrap();
    let entry = unstaged
        .files
        .iter()
        .find(|file| file.file == "link")
        .expect("symlink diff");
    assert!(!entry.line_stageable);
    let file = parse_file_patch(&entry.patch).unwrap();
    assert!(file.symlink);
    assert!(!file.line_stageable());
    assert!(select_hunk_patch(&file, 0, false).is_none());
}

#[cfg(windows)]
#[test]
fn junction_directory_escaping_the_repository_is_rejected() {
    use std::process::Stdio;

    let dir = repo();
    let root = dir.path();
    write(root, "inside.txt", "inside\n");
    commit_all(root, "init");
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "secret\n").unwrap();
    let link = root.join("junction");
    let created = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(outside.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !created {
        // Some restricted environments cannot create junctions; nothing to test.
        return;
    }
    let via_link = "junction/secret.txt";
    let absolute = link.join("secret.txt");
    assert!(crate::resolve_repo_path(root, via_link).is_err());
    assert!(crate::stage(root, via_link).is_err());
    assert!(crate::discard(root, via_link, false).is_err());
    assert!(crate::resolve_repo_path(root, &absolute.to_string_lossy()).is_err());
    assert!(crate::stage(root, &absolute.to_string_lossy()).is_err());
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "secret\n");
    assert!(cached_diff(root, None).unwrap().files.is_empty());
    let _ = std::fs::remove_dir(&link);
}

#[test]
fn branch_diff_matches_git_diff_of_the_three_dot_range() {
    let dir = repo();
    let root = dir.path();
    write(root, "src/main.txt", "alpha\nbeta\ngamma\n");
    write(root, "keep.txt", "keep\n");
    commit_all(root, "init");
    let base_branch = git(root, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let base_branch = base_branch.trim().to_string();
    git(root, &["checkout", "-q", "-b", "feature"]);
    write(root, "src/main.txt", "alpha\nBETA\ngamma\ndelta\n");
    write(root, "src/new.txt", "brand new\n");
    std::fs::remove_file(root.join("keep.txt")).unwrap();
    commit_all(root, "feature work");
    // A second commit on the base branch that must not be compared; the
    // three-dot range starts at the merge-base, not at the base tip.
    git(root, &["checkout", "-q", &base_branch]);
    write(root, "other.txt", "base only\n");
    commit_all(root, "base moves on");
    git(root, &["checkout", "-q", "feature"]);

    let ours = crate::branch_diff(root, &base_branch).unwrap();
    assert!(!ours.truncated);
    let raw = git(
        root,
        &["diff", "--no-color", &format!("{base_branch}...HEAD")],
    );
    let expected = crate::patch::parse_patch(&raw);
    let expected_files: Vec<String> = expected
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect();
    let ours_files: Vec<String> = ours.files.iter().map(|file| file.file.clone()).collect();
    assert_eq!(ours_files, expected_files);
    assert!(ours_files.iter().any(|path| path == "src/main.txt"));
    assert!(ours_files.iter().any(|path| path == "src/new.txt"));
    assert!(ours_files.iter().any(|path| path == "keep.txt"));
    assert!(!ours_files.iter().any(|path| path == "other.txt"));
    for file in &expected.files {
        let native = ours
            .files
            .iter()
            .find(|entry| entry.file == file.path)
            .unwrap();
        assert_eq!(native.additions, file.additions, "{}", file.path);
        assert_eq!(native.deletions, file.deletions, "{}", file.path);
        let reconstructed = {
            let mut patch = file.preamble.clone();
            for hunk in &file.hunks {
                patch.push_str(&hunk.raw);
            }
            patch
        };
        assert_eq!(native.patch, reconstructed, "{}", file.path);
    }
    // Two-dot diff would include the base-only commit; three-dot must not.
    let two_dot = git(
        root,
        &["diff", "--no-color", &format!("{base_branch}..HEAD")],
    );
    assert_ne!(raw.trim(), two_dot.trim());
}

#[test]
fn branch_base_info_prefers_the_upstream_and_lists_local_branches() {
    let dir = repo();
    let root = dir.path();
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "--bare", "-q"]);
    write(root, "a.txt", "one\n");
    commit_all(root, "init");
    let main_branch = git(root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .trim()
        .to_string();
    git(root, &["checkout", "-q", "-b", "topic"]);
    write(root, "b.txt", "two\n");
    commit_all(root, "topic");
    git(root, &["checkout", "-q", &main_branch]);

    let before = crate::branch_base_info(root).unwrap();
    assert_eq!(before.upstream, None);
    assert_eq!(before.merge_base, None);
    assert!(before.branches.contains(&main_branch));
    assert!(before.branches.contains(&"topic".to_string()));

    let remote_url = remote.path().to_string_lossy().to_string();
    git(root, &["remote", "add", "origin", &remote_url]);
    git(root, &["push", "-q", "-u", "origin", &main_branch]);
    git(root, &["checkout", "-q", "topic"]);
    git(root, &["push", "-q", "-u", "origin", "topic"]);
    let before_topic = crate::branch_base_info(root).unwrap();
    assert!(
        before_topic
            .upstream
            .as_deref()
            .is_some_and(|name| name.ends_with("topic")),
        "upstream follows the checked out branch: {before_topic:?}"
    );
    write(root, "b.txt", "three\n");
    commit_all(root, "topic 2");
    let after = crate::branch_base_info(root).unwrap();
    let upstream = after.upstream.expect("upstream detected");
    assert!(upstream.ends_with("topic"), "{upstream}");
    let merge_base = after.merge_base.expect("merge-base computed");
    let expected = git(root, &["merge-base", "HEAD", &upstream]);
    assert_eq!(merge_base, expected.trim());
    let diff = crate::branch_diff(root, &merge_base).unwrap();
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].file, "b.txt");
    assert_eq!(diff.files[0].additions, 1);
    assert_eq!(diff.files[0].deletions, 1);

    assert!(crate::branch_diff(root, "--cached").is_err());
    assert!(crate::branch_diff(root, "   ").is_err());
    assert!(crate::branch_diff(root, "missing-base").is_err());
}

#[test]
fn submodule_pointer_reports_from_to_sha_and_local_subjects() {
    let root = tempfile::tempdir().unwrap();
    let sub = root.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    git(&sub, &["config", "user.email", "test@example.com"]);
    git(&sub, &["config", "user.name", "Test"]);
    git(&sub, &["config", "core.autocrlf", "false"]);
    write(&sub, "lib.txt", "one\n");
    commit_all(&sub, "sub first");
    let first = git(&sub, &["rev-parse", "HEAD"]).trim().to_string();
    write(&sub, "lib.txt", "two\n");
    commit_all(&sub, "sub second");
    let second = git(&sub, &["rev-parse", "HEAD"]).trim().to_string();

    let super_dir = root.path().join("super");
    std::fs::create_dir_all(&super_dir).unwrap();
    git(&super_dir, &["init", "-q"]);
    git(&super_dir, &["config", "user.email", "test@example.com"]);
    git(&super_dir, &["config", "user.name", "Test"]);
    git(&super_dir, &["config", "core.autocrlf", "false"]);
    write(&super_dir, "readme.md", "root\n");
    commit_all(&super_dir, "root initial");
    let sub_arg = sub.to_string_lossy().to_string();
    git(
        &super_dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &sub_arg,
            "libs/sub",
        ],
    );
    commit_all(&super_dir, "add submodule");
    // `submodule add` checks out the sub repository's HEAD (the second
    // commit); move the submodule back to the first commit so the superproject
    // records a pointer change.
    let submodule_dir = super_dir.join("libs").join("sub");
    git(&submodule_dir, &["checkout", "-q", &first]);

    let diff = worktree_diff(&super_dir, None).unwrap();
    let entry = diff
        .files
        .iter()
        .find(|file| file.file == "libs/sub")
        .expect("submodule entry present");
    assert!(entry.submodule);
    let pointer = entry.submodule_pointer.as_ref().expect("pointer summary");
    assert_eq!(pointer.old_sha.as_deref(), Some(second.as_str()));
    assert_eq!(pointer.new_sha.as_deref(), Some(first.as_str()));
    assert_eq!(pointer.old_subject.as_deref(), Some("sub second"));
    assert_eq!(pointer.new_subject.as_deref(), Some("sub first"));
    assert_eq!(pointer.short_old().unwrap(), second[..7]);
    assert_eq!(pointer.short_new().unwrap(), first[..7]);

    git(&super_dir, &["add", "libs/sub"]);
    let staged = cached_diff(&super_dir, None).unwrap();
    let staged_entry = staged
        .files
        .iter()
        .find(|file| file.file == "libs/sub")
        .expect("staged submodule entry");
    let staged_pointer = staged_entry.submodule_pointer.as_ref().unwrap();
    assert_eq!(staged_pointer.old_subject.as_deref(), Some("sub second"));
    assert_eq!(staged_pointer.new_subject.as_deref(), Some("sub first"));

    let parsed = crate::parse_submodule_pointer(
        "-Subproject commit aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n+Subproject commit bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-dirty\n",
    )
    .unwrap();
    assert!(parsed.dirty);
    assert_eq!(parsed.short_old().as_deref(), Some("aaaaaaa"));
    assert_eq!(parsed.short_new().as_deref(), Some("bbbbbbb"));
    assert!(crate::parse_submodule_pointer("+regular line\n").is_none());
}
