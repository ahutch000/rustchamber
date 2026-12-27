use super::*;

fn fixture(lines: &[&str]) -> String {
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn sample() -> FilePatch {
    let patch = fixture(&[
        "diff --git a/src/lib.rs b/src/lib.rs",
        "index 1111111..2222222 100644",
        "--- a/src/lib.rs",
        "+++ b/src/lib.rs",
        "@@ -1,4 +1,5 @@ fn main() {",
        " let a = 1;",
        "-let b = 2;",
        "+let b = 3;",
        "+let c = 4;",
        " let d = 5;",
        "@@ -20,3 +21,3 @@",
        " first",
        "-old",
        "+new",
        " last",
    ]);
    parse_file_patch(&patch).expect("file patch")
}

#[test]
fn parser_preserves_raw_hunk_text_and_counts() {
    let file = sample();
    assert_eq!(file.path, "src/lib.rs");
    assert_eq!(file.status, "modified");
    assert_eq!(file.additions, 3);
    assert_eq!(file.deletions, 2);
    assert_eq!(file.hunks.len(), 2);
    assert_eq!(file.hunks[0].old_start, 1);
    assert_eq!(file.hunks[0].old_count, 4);
    assert_eq!(file.hunks[0].new_start, 1);
    assert_eq!(file.hunks[0].new_count, 5);
    assert_eq!(file.hunks[0].section, " fn main() {");
    assert!(
        file.hunks[0]
            .raw
            .starts_with("@@ -1,4 +1,5 @@ fn main() {\n let a = 1;\n")
    );
    assert_eq!(file.hunks[0].lines[1].kind, HunkLineKind::Removed);
    assert_eq!(file.hunks[0].lines[1].text, "let b = 2;");
    assert!(file.preamble.ends_with("+++ b/src/lib.rs\n"));
}

#[test]
fn parser_keeps_crlf_content_bytes() {
    let patch = concat!(
        "diff --git a/win.txt b/win.txt\r\n",
        "--- a/win.txt\r\n",
        "+++ b/win.txt\r\n",
        "@@ -1,2 +1,2 @@\r\n",
        " first\r\n",
        "-second\r\n",
        "+second!\r\n",
    );
    let file = parse_file_patch(patch).expect("file");
    assert_eq!(file.hunks[0].old_start, 1);
    assert_eq!(file.hunks[0].old_count, 2);
    assert_eq!(file.hunks[0].lines[0].text, "first\r");
    assert_eq!(file.hunks[0].lines[1].text, "second\r");
    assert_eq!(file.hunks[0].lines[2].text, "second!\r");
}

#[test]
fn parser_detects_binary_rename_mode_and_new_file() {
    let parsed = parse_patch(&fixture(&[
        "diff --git a/img.png b/img.png",
        "index 1111111..2222222 100644",
        "Binary files a/img.png and b/img.png differ",
        "diff --git a/old name.txt b/new name.txt",
        "similarity index 100%",
        "rename from old name.txt",
        "rename to new name.txt",
        "diff --git a/run.sh b/run.sh",
        "old mode 100644",
        "new mode 100755",
        "diff --git a/new.txt b/new.txt",
        "new file mode 100644",
        "index 0000000..1111111",
        "--- /dev/null",
        "+++ b/new.txt",
        "@@ -0,0 +1,2 @@",
        "+one",
        "+two",
    ]));
    assert_eq!(parsed.files.len(), 4);
    assert!(parsed.files[0].binary);
    assert!(!parsed.files[0].line_stageable());
    assert_eq!(parsed.files[1].status, "renamed");
    assert_eq!(parsed.files[1].path, "new name.txt");
    assert_eq!(parsed.files[1].old_path.as_deref(), Some("old name.txt"));
    assert_eq!(parsed.files[2].status, "mode");
    assert!(parsed.files[2].mode_change);
    assert!(!parsed.files[2].line_stageable());
    assert_eq!(parsed.files[3].status, "added");
    assert!(parsed.files[3].new_file);
    assert_eq!(parsed.files[3].additions, 2);
}

#[test]
fn parser_decodes_quoted_backslash_and_unicode_paths() {
    let patch = concat!(
        "diff --git \"a/dir/back\\\\slash.txt\" \"b/dir/back\\\\slash.txt\"\n",
        "--- \"a/dir/back\\\\slash.txt\"\n",
        "+++ \"b/dir/back\\\\slash.txt\"\n",
        "@@ -1 +1 @@\n",
        "-old\n",
        "+new\n",
        "diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n",
        "--- \"a/caf\\303\\251.txt\"\n",
        "+++ \"b/caf\\303\\251.txt\"\n",
        "@@ -1 +1 @@\n",
        "-a\n",
        "+b\n",
    );
    let parsed = parse_patch(patch);
    assert_eq!(parsed.files[0].path, "dir/back\\slash.txt");
    assert_eq!(parsed.files[1].path, "café.txt");
}

#[test]
fn quoted_path_is_rebuilt_for_patch_headers() {
    let file = sample();
    let mut renamed = file.clone();
    renamed.path = "dir/back\\slash.txt".into();
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 2usize));
    let patch = select_lines_patch(&renamed, &selected, false).expect("patch");
    assert!(patch.contains("diff --git \"a/dir/back\\\\slash.txt\" \"b/dir/back\\\\slash.txt\"\n"));
    assert!(patch.contains("--- \"a/dir/back\\\\slash.txt\"\n+++ \"b/dir/back\\\\slash.txt\"\n"));
}

#[test]
fn whole_hunk_patch_stages_just_that_hunk() {
    let file = sample();
    assert_eq!(
        select_hunk_patch(&file, 0, false).unwrap(),
        concat!(
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -2,1 +2,2 @@ fn main() {\n",
            "-let b = 2;\n",
            "+let b = 3;\n",
            "+let c = 4;\n",
        )
    );
    assert_eq!(
        select_hunk_patch(&file, 1, false).unwrap(),
        concat!(
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -21,1 +21,1 @@\n",
            "-old\n",
            "+new\n",
        )
    );
}

#[test]
fn line_selection_keeps_unselected_removals_as_context_and_trims_context() {
    let file = sample();
    // Select only `+let c = 4;` (hunk 0 line 3).
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 3usize));
    let patch = select_lines_patch(&file, &selected, false).expect("patch");
    assert_eq!(
        patch,
        concat!(
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -2,0 +3,1 @@ fn main() {\n",
            "+let c = 4;\n",
        )
    );

    // Selecting the removal and the first addition keeps `+let c = 4;` out.
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 1usize));
    selected.insert((0usize, 2usize));
    let patch = select_lines_patch(&file, &selected, false).expect("patch");
    assert!(patch.contains("@@ -2,1 +2,1 @@ fn main() {\n-let b = 2;\n+let b = 3;\n"));
    assert!(!patch.contains("let c = 4"));
}

#[test]
fn line_selection_for_unstage_builds_reverse_patch() {
    let file = sample();
    // Unstage only `+let c = 4;`: P is applied with -R, so the same
    // zero-context insertion removes that line from the index.
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 3usize));
    let patch = select_lines_patch(&file, &selected, true).expect("patch");
    assert_eq!(
        patch,
        concat!(
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -2,0 +3,1 @@ fn main() {\n",
            "+let c = 4;\n",
        )
    );
}

#[test]
fn no_newline_markers_survive_whole_hunk_and_are_trimmed_when_replaced() {
    let patch = fixture(&[
        "diff --git a/eof.txt b/eof.txt",
        "--- a/eof.txt",
        "+++ b/eof.txt",
        "@@ -1,2 +1,2 @@",
        " keep",
        "-old",
        "\\ No newline at end of file",
        "+new",
        "\\ No newline at end of file",
    ]);
    let file = parse_file_patch(&patch).expect("file");
    let whole = select_hunk_patch(&file, 0, false).expect("whole");
    assert_eq!(
        whole,
        concat!(
            "diff --git a/eof.txt b/eof.txt\n",
            "--- a/eof.txt\n",
            "+++ b/eof.txt\n",
            "@@ -2,1 +2,1 @@\n",
            "-old\n",
            "\\ No newline at end of file\n",
            "+new\n",
            "\\ No newline at end of file\n",
        )
    );
    // Select only the addition: the kept removal becomes old-no-newline ->
    // old-with-newline, then the new last line has no newline.
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 3usize));
    let partial = select_lines_patch(&file, &selected, false).expect("partial");
    assert_eq!(
        partial,
        concat!(
            "diff --git a/eof.txt b/eof.txt\n",
            "--- a/eof.txt\n",
            "+++ b/eof.txt\n",
            "@@ -2,1 +2,2 @@\n",
            "-old\n",
            "\\ No newline at end of file\n",
            "+old\n",
            "+new\n",
            "\\ No newline at end of file\n",
        )
    );
}

#[test]
fn adding_a_line_after_a_missing_newline_splits_the_context_line() {
    let patch = fixture(&[
        "diff --git a/eof.txt b/eof.txt",
        "--- a/eof.txt",
        "+++ b/eof.txt",
        "@@ -1,2 +1,3 @@",
        " keep",
        "-old",
        "\\ No newline at end of file",
        "+old",
        "+added",
    ]);
    let file = parse_file_patch(&patch).expect("file");
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 4usize));
    let partial = select_lines_patch(&file, &selected, false).expect("partial");
    assert_eq!(
        partial,
        concat!(
            "diff --git a/eof.txt b/eof.txt\n",
            "--- a/eof.txt\n",
            "+++ b/eof.txt\n",
            "@@ -2,1 +2,2 @@\n",
            "-old\n",
            "\\ No newline at end of file\n",
            "+old\n",
            "+added\n",
        )
    );
}

#[test]
fn new_file_selection_uses_new_file_headers() {
    let patch = fixture(&[
        "diff --git a/new.txt b/new.txt",
        "new file mode 100644",
        "index 0000000..1111111",
        "--- /dev/null",
        "+++ b/new.txt",
        "@@ -0,0 +1,3 @@",
        "+one",
        "+two",
        "+three",
    ]);
    let file = parse_file_patch(&patch).expect("file");
    assert!(file.line_stageable());
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 0usize));
    selected.insert((0usize, 2usize));
    let stage = select_lines_patch(&file, &selected, false).expect("stage");
    assert_eq!(
        stage,
        concat!(
            "diff --git a/new.txt b/new.txt\n",
            "new file mode 100644\n",
            "--- /dev/null\n",
            "+++ b/new.txt\n",
            "@@ -0,0 +1,2 @@\n",
            "+one\n",
            "+three\n",
        )
    );
    let unstage = select_lines_patch(&file, &selected, true).expect("unstage");
    assert_eq!(
        unstage,
        concat!(
            "diff --git a/new.txt b/new.txt\n",
            "--- a/new.txt\n",
            "+++ b/new.txt\n",
            "@@ -1,1 +1,3 @@\n",
            "+one\n",
            " two\n",
            "+three\n",
        )
    );
}

#[test]
fn deleted_file_selection_uses_deleted_and_modification_headers() {
    let patch = fixture(&[
        "diff --git a/gone.txt b/gone.txt",
        "deleted file mode 100644",
        "index 1111111..0000000",
        "--- a/gone.txt",
        "+++ /dev/null",
        "@@ -1,3 +0,0 @@",
        "-one",
        "-two",
        "-three",
    ]);
    let file = parse_file_patch(&patch).expect("file");
    let whole = select_hunk_patch(&file, 0, false).expect("whole");
    assert_eq!(
        whole,
        concat!(
            "diff --git a/gone.txt b/gone.txt\n",
            "deleted file mode 100644\n",
            "--- a/gone.txt\n",
            "+++ /dev/null\n",
            "@@ -1,3 +0,0 @@\n",
            "-one\n",
            "-two\n",
            "-three\n",
        )
    );
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 0usize));
    let partial = select_lines_patch(&file, &selected, false).expect("partial");
    assert_eq!(
        partial,
        concat!(
            "diff --git a/gone.txt b/gone.txt\n",
            "--- a/gone.txt\n",
            "+++ b/gone.txt\n",
            "@@ -1,3 +1,2 @@\n",
            "-one\n",
            " two\n",
            " three\n",
        )
    );
    let restore = select_lines_patch(&file, &selected, true).expect("restore");
    assert_eq!(
        restore,
        concat!(
            "diff --git a/gone.txt b/gone.txt\n",
            "deleted file mode 100644\n",
            "--- a/gone.txt\n",
            "+++ /dev/null\n",
            "@@ -1,1 +0,0 @@\n",
            "-one\n",
        )
    );
}

#[test]
fn second_hunk_new_start_tracks_line_delta() {
    let patch = fixture(&[
        "diff --git a/f.txt b/f.txt",
        "--- a/f.txt",
        "+++ b/f.txt",
        "@@ -1,3 +1,5 @@",
        " a",
        "+x",
        "+y",
        " b",
        " c",
        "@@ -10,3 +12,3 @@",
        " p",
        "-q",
        "+Q",
        " r",
    ]);
    let file = parse_file_patch(&patch).expect("file");
    let mut selected = BTreeSet::new();
    selected.insert((0usize, 1usize));
    selected.insert((0usize, 2usize));
    selected.insert((1usize, 1usize));
    selected.insert((1usize, 2usize));
    let expected = concat!(
        "diff --git a/f.txt b/f.txt\n",
        "--- a/f.txt\n",
        "+++ b/f.txt\n",
        "@@ -1,0 +2,2 @@\n",
        "+x\n",
        "+y\n",
        "@@ -11,1 +13,1 @@\n",
        "-q\n",
        "+Q\n",
    );
    assert_eq!(
        select_lines_patch(&file, &selected, false).unwrap(),
        expected
    );
    assert_eq!(
        select_lines_patch(&file, &selected, true).unwrap(),
        expected
    );
}

#[test]
fn non_stageable_file_never_synthesizes_patch() {
    let patch = fixture(&["diff --git a/a b/a", "old mode 100644", "new mode 100755"]);
    let file = parse_file_patch(&patch).expect("file");
    assert!(!file.line_stageable());
    assert!(select_lines_patch(&file, &BTreeSet::from([(0, 0)]), false).is_none());
}

#[test]
fn reverse_staged_deletion_keeps_mid_file_position() {
    let patch = fixture(&[
        "diff --git a/f.txt b/f.txt",
        "--- a/f.txt",
        "+++ b/f.txt",
        "@@ -1,5 +1,4 @@",
        " one",
        " two",
        "-three",
        " four",
        " five",
    ]);
    let file = parse_file_patch(&patch).expect("file");
    let hunk = select_hunk_patch(&file, 0, true).expect("hunk patch");
    assert_eq!(
        hunk,
        concat!(
            "diff --git a/f.txt b/f.txt\n",
            "--- a/f.txt\n",
            "+++ b/f.txt\n",
            "@@ -3,1 +2,0 @@\n",
            "-three\n",
        )
    );
    let mut selected = BTreeSet::new();
    selected.extend(find_lines(&file, HunkLineKind::Removed, "three"));
    let line = select_lines_patch(&file, &selected, true).expect("line patch");
    assert_eq!(line, hunk);

    // A whole-file deletion still restores as `@@ -1,N +0,0 @@`.
    let deleted = fixture(&[
        "diff --git a/gone.txt b/gone.txt",
        "deleted file mode 100644",
        "--- a/gone.txt",
        "+++ /dev/null",
        "@@ -1,3 +0,0 @@",
        "-one",
        "-two",
        "-three",
    ]);
    let file = parse_file_patch(&deleted).expect("file");
    let mut selected = BTreeSet::new();
    selected.extend(find_lines(&file, HunkLineKind::Removed, "one"));
    selected.extend(find_lines(&file, HunkLineKind::Removed, "two"));
    let restore = select_lines_patch(&file, &selected, true).expect("restore");
    assert!(restore.contains("@@ -1,2 +0,0 @@\n-one\n-two\n"));
}

fn find_lines(file: &FilePatch, kind: HunkLineKind, text: &str) -> Vec<(usize, usize)> {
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
fn symlink_entries_are_never_line_stageable() {
    let patch = fixture(&[
        "diff --git a/link b/link",
        "index 1111111..2222222 120000",
        "--- a/link",
        "+++ b/link",
        "@@ -1 +1 @@",
        "-target-a",
        "+target-b",
    ]);
    let file = parse_file_patch(&patch).expect("file");
    assert!(file.symlink);
    assert!(!file.line_stageable());
    assert!(select_hunk_patch(&file, 0, false).is_none());
    let selected = BTreeSet::from([(0usize, 1usize), (0, 2)]);
    assert!(select_lines_patch(&file, &selected, false).is_none());
    assert!(select_lines_patch(&file, &selected, true).is_none());

    let added = fixture(&[
        "diff --git a/new-link b/new-link",
        "new file mode 120000",
        "index 0000000..1111111",
        "--- /dev/null",
        "+++ b/new-link",
        "@@ -0,0 +1 @@",
        "+target",
    ]);
    let file = parse_file_patch(&added).expect("file");
    assert!(file.symlink);
    assert!(!file.line_stageable());

    let removed = fixture(&[
        "diff --git a/old-link b/old-link",
        "deleted file mode 120000",
        "index 1111111..0000000",
        "--- a/old-link",
        "+++ /dev/null",
        "@@ -1 +0,0 @@",
        "-target",
    ]);
    let file = parse_file_patch(&removed).expect("file");
    assert!(file.symlink);
    assert!(!file.line_stageable());

    let mode = fixture(&["diff --git a/x b/x", "old mode 100644", "new mode 120000"]);
    let file = parse_file_patch(&mode).expect("file");
    assert!(file.symlink);
    assert!(!file.line_stageable());
}

#[test]
fn diff_header_paths_containing_b_slash_are_split_by_equal_halves() {
    let patch = fixture(&[
        "diff --git a/dir/x b/y.txt b/dir/x b/y.txt",
        "new file mode 100644",
        "index 0000000..e69de29",
    ]);
    let file = parse_file_patch(&patch).expect("file");
    assert_eq!(file.path, "dir/x b/y.txt");
    assert_eq!(file.status, "added");

    let modified = fixture(&[
        "diff --git a/dir/x b/y.txt b/dir/x b/y.txt",
        "--- a/dir/x b/y.txt",
        "+++ b/dir/x b/y.txt",
        "@@ -1 +1 @@",
        "-old",
        "+new",
    ]);
    let file = parse_file_patch(&modified).expect("file");
    assert_eq!(file.path, "dir/x b/y.txt");
    assert_eq!(file.old_path, None);
}

#[test]
fn headers_and_rename_lines_win_over_ambiguous_diff_headers() {
    let renamed = fixture(&[
        "diff --git a/old b/src.txt b/new b/dst.txt",
        "similarity index 100%",
        "rename from old b/src.txt",
        "rename to new b/dst.txt",
    ]);
    let file = parse_file_patch(&renamed).expect("file");
    assert_eq!(file.path, "new b/dst.txt");
    assert_eq!(file.old_path.as_deref(), Some("old b/src.txt"));
    assert!(file.rename);
    assert_eq!(file.status, "renamed");

    let copied = fixture(&[
        "diff --git a/source b/file.txt b/copy b/dest.txt",
        "similarity index 100%",
        "copy from source b/file.txt",
        "copy to copy b/dest.txt",
    ]);
    let file = parse_file_patch(&copied).expect("file");
    assert_eq!(file.path, "copy b/dest.txt");
    assert_eq!(file.old_path.as_deref(), Some("source b/file.txt"));
    assert!(file.copy);
    assert_eq!(file.status, "copied");

    // Even if the diff --git fallback candidates are wrong, the real headers win.
    let deleted = fixture(&[
        "diff --git a/wrong b/wrong",
        "deleted file mode 100644",
        "index 1111111..0000000",
        "--- a/dir/x b/y.txt",
        "+++ /dev/null",
    ]);
    let file = parse_file_patch(&deleted).expect("file");
    assert_eq!(file.path, "dir/x b/y.txt");
    assert_eq!(file.status, "deleted");
    assert!(file.deleted_file);

    let added = fixture(&[
        "diff --git a/wrong b/wrong",
        "new file mode 100644",
        "index 0000000..1111111",
        "--- /dev/null",
        "+++ b/new b/name.txt",
    ]);
    let file = parse_file_patch(&added).expect("file");
    assert_eq!(file.path, "new b/name.txt");
    assert!(file.new_file);
}

#[test]
fn mixed_quoted_diff_headers_parse_both_sides() {
    let first = fixture(&[
        "diff --git \"a/old\\tx\" b/new.txt",
        "old mode 100644",
        "new mode 100755",
    ]);
    let file = parse_file_patch(&first).expect("file");
    assert_eq!(file.path, "new.txt");
    assert_eq!(file.old_path.as_deref(), Some("old\tx"));

    let second = fixture(&[
        "diff --git a/plain.txt \"b/new\\tx\"",
        "old mode 100644",
        "new mode 100755",
    ]);
    let file = parse_file_patch(&second).expect("file");
    assert_eq!(file.path, "new\tx");
    assert_eq!(file.old_path.as_deref(), Some("plain.txt"));
}
