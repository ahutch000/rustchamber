//! Pure unified-diff parsing and patch synthesis for the native diff workbench.
//!
//! Lines are split on `\n` without stripping `\r`, so CRLF content survives a
//! parse/select/apply round trip. Hunk synthesis only ever emits bytes that git
//! apply understands, and callers apply patches with `--recount` as a safety net.

use std::collections::{BTreeMap, BTreeSet};

const NO_NEWLINE_MARKER: &str = "\\ No newline at end of file";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkLineKind {
    Context,
    Added,
    Removed,
    NoNewline,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HunkLine {
    pub kind: HunkLineKind,
    /// Text after the leading marker for content lines (a trailing `\r` is kept
    /// for CRLF content). For `NoNewline` and `Other` this is the full raw line.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// Header line without the trailing newline or `\r`.
    pub header: String,
    /// Exact raw hunk text, including header and trailing newline when present.
    pub raw: String,
    /// Trailing section label after the closing `@@`, including its leading space.
    pub section: String,
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    pub lines: Vec<HunkLine>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilePatch {
    /// Effective repo-relative path, forward slashes (the new path for renames).
    pub path: String,
    /// Present when the diff renames or copies a file.
    pub old_path: Option<String>,
    pub preamble: String,
    pub hunks: Vec<Hunk>,
    pub status: String,
    pub binary: bool,
    pub new_file: bool,
    pub deleted_file: bool,
    pub rename: bool,
    pub copy: bool,
    pub mode_change: bool,
    pub submodule: bool,
    /// Symlink entries (mode `120000`) render as text diffs of the link target,
    /// but must never be staged line-by-line: `git apply --cached` would replace
    /// the symlink entry with concatenated file content.
    pub symlink: bool,
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    pub additions: u32,
    pub deletions: u32,
}

impl FilePatch {
    pub fn old_path_or_path(&self) -> &str {
        self.old_path.as_deref().unwrap_or(&self.path)
    }

    pub fn line_stageable(&self) -> bool {
        !self.binary
            && !self.rename
            && !self.copy
            && !self.mode_change
            && !self.submodule
            && !self.symlink
            && !self.hunks.is_empty()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ParsedDiff {
    /// Exact text before the first `diff --git ` line.
    pub preamble: String,
    pub files: Vec<FilePatch>,
}

pub fn parse_patch(text: &str) -> ParsedDiff {
    let mut preamble = String::new();
    let mut files = Vec::new();
    let mut current: Option<FileBuilder> = None;
    for raw in text.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let view = line.strip_suffix('\r').unwrap_or(line);
        if view.starts_with("diff --git ") {
            if let Some(builder) = current.take() {
                files.push(builder.finish());
            }
            let mut builder = FileBuilder::new();
            builder.header(view);
            current = Some(builder);
            continue;
        }
        match current.as_mut() {
            Some(builder) => builder.line(raw, view),
            None => preamble.push_str(raw),
        }
    }
    if let Some(builder) = current.take() {
        files.push(builder.finish());
    }
    ParsedDiff { preamble, files }
}

pub fn parse_file_patch(text: &str) -> Option<FilePatch> {
    parse_patch(text).files.into_iter().next()
}

/// Builds the `git apply --cached` patch that stages a whole hunk. With
/// `reverse` the patch is meant to be applied with `-R` (unstaging).
pub fn select_hunk_patch(file: &FilePatch, hunk_index: usize, reverse: bool) -> Option<String> {
    let hunk = file.hunks.get(hunk_index)?;
    let mut selected = BTreeSet::new();
    for (index, line) in hunk.lines.iter().enumerate() {
        if matches!(line.kind, HunkLineKind::Added | HunkLineKind::Removed) {
            selected.insert(index);
        }
    }
    if selected.is_empty() {
        return None;
    }
    let mut map = BTreeMap::new();
    map.insert(hunk_index, selected);
    synthesize_file_patch(file, &map, reverse)
}

/// Builds the `git apply --cached` patch for selected `(hunk, line)` indexes.
/// Context lines and no-newline markers in the selection are ignored.
pub fn select_lines_patch(
    file: &FilePatch,
    selected: &BTreeSet<(usize, usize)>,
    reverse: bool,
) -> Option<String> {
    let mut map: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for &(hunk_index, line_index) in selected {
        let Some(hunk) = file.hunks.get(hunk_index) else {
            continue;
        };
        let Some(line) = hunk.lines.get(line_index) else {
            continue;
        };
        if matches!(line.kind, HunkLineKind::Added | HunkLineKind::Removed) {
            map.entry(hunk_index).or_default().insert(line_index);
        }
    }
    if map.is_empty() {
        return None;
    }
    synthesize_file_patch(file, &map, reverse)
}

fn synthesize_file_patch(
    file: &FilePatch,
    selections: &BTreeMap<usize, BTreeSet<usize>>,
    reverse: bool,
) -> Option<String> {
    if !file.line_stageable() {
        return None;
    }
    let mut delta: i64 = 0;
    let mut hunks = Vec::new();
    let total_changes = file
        .hunks
        .iter()
        .map(|hunk| {
            hunk.lines
                .iter()
                .filter(|line| matches!(line.kind, HunkLineKind::Added | HunkLineKind::Removed))
                .count()
        })
        .sum::<usize>();
    let selected_changes = selections.values().map(BTreeSet::len).sum::<usize>();
    // Staging part of a new file or unstaging part of a staged new file cannot
    // drop the surrounding lines: a creation/deletion patch only accepts a
    // completely empty side. Keep the hunk context so the result is a regular
    // modification patch.
    let keep_context = selected_changes < total_changes
        && ((file.new_file && reverse) || (file.deleted_file && !reverse));
    for (&hunk_index, selected) in selections {
        let Some(hunk) = file.hunks.get(hunk_index) else {
            continue;
        };
        if let Some((synth, next_delta)) =
            synthesize_hunk(hunk, selected, reverse, delta, keep_context)
        {
            delta = next_delta;
            hunks.push(synth);
        }
    }
    if hunks.is_empty() {
        return None;
    }
    let old_total: u32 = hunks.iter().map(|hunk| hunk.old_count).sum();
    let new_total: u32 = hunks.iter().map(|hunk| hunk.new_count).sum();
    let mut patch = String::new();
    let quoted_a = quote_path("a/", &file.path);
    let quoted_b = quote_path("b/", &file.path);
    patch.push_str(&format!("diff --git {quoted_a} {quoted_b}\n"));
    if file.new_file && old_total == 0 {
        patch.push_str(&format!(
            "new file mode {}\n",
            file.new_mode.as_deref().unwrap_or("100644")
        ));
        patch.push_str("--- /dev/null\n");
        patch.push_str(&format!("+++ {quoted_b}\n"));
    } else if file.deleted_file && new_total == 0 {
        patch.push_str(&format!(
            "deleted file mode {}\n",
            file.old_mode.as_deref().unwrap_or("100644")
        ));
        patch.push_str(&format!("--- {quoted_a}\n"));
        patch.push_str("+++ /dev/null\n");
    } else {
        patch.push_str(&format!("--- {quoted_a}\n"));
        patch.push_str(&format!("+++ {quoted_b}\n"));
    }
    for hunk in hunks {
        patch.push_str(&hunk.text);
    }
    Some(patch)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutKind {
    Context,
    Added,
    Removed,
}

struct Emitted {
    kind: OutKind,
    text: String,
    /// Original old-side line number before this line (for forward patches).
    old_before: u32,
    /// Original new-side line number before this line (for reverse patches).
    new_before: u32,
    /// Insertion point counted in old lines, valid for `Added` lines.
    old_insert_after: u32,
    old_no_nl: bool,
    new_no_nl: bool,
}

impl Emitted {
    fn has_old(&self) -> bool {
        !matches!(self.kind, OutKind::Added)
    }

    fn has_new(&self) -> bool {
        !matches!(self.kind, OutKind::Removed)
    }
}

struct SynthHunk {
    old_count: u32,
    new_count: u32,
    text: String,
}

struct Logical {
    index: usize,
    kind: HunkLineKind,
    text: String,
    old_no_nl: bool,
    new_no_nl: bool,
}

fn logical_lines(hunk: &Hunk) -> Vec<Logical> {
    let mut logical: Vec<Logical> = Vec::new();
    for (index, line) in hunk.lines.iter().enumerate() {
        match line.kind {
            HunkLineKind::Context | HunkLineKind::Added | HunkLineKind::Removed => {
                logical.push(Logical {
                    index,
                    kind: line.kind,
                    text: line.text.clone(),
                    old_no_nl: false,
                    new_no_nl: false,
                });
            }
            HunkLineKind::NoNewline => {
                if let Some(last) = logical.last_mut() {
                    match last.kind {
                        HunkLineKind::Removed => last.old_no_nl = true,
                        HunkLineKind::Added => last.new_no_nl = true,
                        HunkLineKind::Context => {
                            last.old_no_nl = true;
                            last.new_no_nl = true;
                        }
                        _ => {}
                    }
                }
            }
            HunkLineKind::Other => {}
        }
    }
    logical
}

fn synthesize_hunk(
    hunk: &Hunk,
    selected: &BTreeSet<usize>,
    reverse: bool,
    delta_before: i64,
    keep_context: bool,
) -> Option<(SynthHunk, i64)> {
    let logical = logical_lines(hunk);
    let mut old_pos: i64 = hunk.old_start as i64;
    let mut new_pos: i64 = hunk.new_start as i64;
    let mut outs: Vec<Emitted> = Vec::new();
    for item in &logical {
        let is_selected = selected.contains(&item.index);
        let old_before = old_pos.max(0) as u32;
        let new_before = new_pos.max(0) as u32;
        let old_insert_after = if hunk.old_count == 0 {
            old_pos.max(0) as u32
        } else {
            (old_pos - 1).max(0) as u32
        };
        match item.kind {
            HunkLineKind::Context => {
                outs.push(Emitted {
                    kind: OutKind::Context,
                    text: item.text.clone(),
                    old_before,
                    new_before,
                    old_insert_after,
                    old_no_nl: item.old_no_nl,
                    new_no_nl: item.new_no_nl,
                });
                old_pos += 1;
                new_pos += 1;
            }
            HunkLineKind::Removed => {
                if is_selected {
                    outs.push(Emitted {
                        kind: OutKind::Removed,
                        text: item.text.clone(),
                        old_before,
                        new_before,
                        old_insert_after,
                        old_no_nl: item.old_no_nl,
                        new_no_nl: false,
                    });
                } else if !reverse {
                    // Unselected removals stay in the index, so they become context
                    // for a forward stage patch.
                    outs.push(Emitted {
                        kind: OutKind::Context,
                        text: item.text.clone(),
                        old_before,
                        new_before,
                        old_insert_after,
                        old_no_nl: item.old_no_nl,
                        new_no_nl: item.old_no_nl,
                    });
                }
                old_pos += 1;
            }
            HunkLineKind::Added => {
                if is_selected {
                    outs.push(Emitted {
                        kind: OutKind::Added,
                        text: item.text.clone(),
                        old_before,
                        new_before,
                        old_insert_after,
                        old_no_nl: false,
                        new_no_nl: item.new_no_nl,
                    });
                } else if reverse {
                    // Unselected additions are already in the index, so they become
                    // context for the forward patch that is applied in reverse.
                    outs.push(Emitted {
                        kind: OutKind::Context,
                        text: item.text.clone(),
                        old_before,
                        new_before,
                        old_insert_after,
                        old_no_nl: item.new_no_nl,
                        new_no_nl: item.new_no_nl,
                    });
                }
                new_pos += 1;
            }
            _ => {}
        }
    }
    if !outs
        .iter()
        .any(|line| !matches!(line.kind, OutKind::Context))
    {
        return None;
    }
    let (mut first_change, mut last_change) = if keep_context {
        (0, outs.len() - 1)
    } else {
        let first_change = outs
            .iter()
            .position(|line| !matches!(line.kind, OutKind::Context))?;
        let last_change = outs
            .iter()
            .rposition(|line| !matches!(line.kind, OutKind::Context))?;
        (first_change, last_change)
    };
    if last_change < first_change {
        return None;
    }
    // A context line carrying a `\ No newline` marker cannot be trimmed: the
    // marker is needed to express a newline being added or removed at EOF.
    if !keep_context {
        while first_change > 0 {
            let previous = &outs[first_change - 1];
            if matches!(previous.kind, OutKind::Context)
                && (previous.old_no_nl || previous.new_no_nl)
            {
                first_change -= 1;
            } else {
                break;
            }
        }
        while last_change + 1 < outs.len() {
            let next = &outs[last_change + 1];
            if matches!(next.kind, OutKind::Context) && (next.old_no_nl || next.new_no_nl) {
                last_change += 1;
            } else {
                break;
            }
        }
    }
    let mut outs = outs.split_off(first_change);
    outs.truncate(last_change - first_change + 1);

    let old_count = outs.iter().filter(|line| line.has_old()).count() as u32;
    let new_count = outs.iter().filter(|line| line.has_new()).count() as u32;
    if old_count == 0 && new_count == 0 {
        return None;
    }

    let first_old = outs.iter().find(|line| line.has_old());
    let first_new = outs.iter().find(|line| line.has_new());
    let first_added = outs.iter().find(|line| matches!(line.kind, OutKind::Added));
    let (old_start, new_start): (u32, u32) = if reverse {
        if new_count == 0 {
            // A deletion-only reverse patch restores removed lines into the
            // index. The restored block belongs at its original position, not
            // at line 1. When the original hunk had no new-side lines its
            // `new_start`/`new_before` is the zero-count "line before the
            // deletion" convention, so the first restored line follows it.
            let baseline = first_old.map(|line| line.new_before).unwrap_or(0);
            let offset = i64::from(hunk.new_count == 0);
            let old_start = (baseline as i64 + offset - delta_before).max(1) as u32;
            let new_start = (old_start as i64 + delta_before - 1).max(0) as u32;
            (old_start, new_start)
        } else {
            let new_start = first_new.map(|line| line.new_before).unwrap_or(1);
            let old_start = if old_count == 0 {
                (new_start as i64 - delta_before - 1).max(0) as u32
            } else {
                (new_start as i64 - delta_before).max(0) as u32
            };
            (old_start, new_start)
        }
    } else if old_count == 0 {
        let old_start = first_added
            .map(|line| line.old_insert_after)
            .or_else(|| first_old.map(|line| line.old_before))
            .unwrap_or(0);
        let new_start = (old_start as i64 + delta_before + 1).max(0) as u32;
        (old_start, new_start)
    } else {
        let old_start = first_old.map(|line| line.old_before).unwrap_or(1);
        let new_start = if new_count == 0 {
            (old_start as i64 + delta_before - 1).max(0) as u32
        } else {
            (old_start as i64 + delta_before).max(0) as u32
        };
        (old_start, new_start)
    };

    let old_last = outs.iter().rposition(|line| line.has_old());
    let new_last = outs.iter().rposition(|line| line.has_new());
    for (index, line) in outs.iter_mut().enumerate() {
        if line.has_old() && Some(index) != old_last {
            line.old_no_nl = false;
        }
        if line.has_new() && Some(index) != new_last {
            line.new_no_nl = false;
        }
        if !line.has_old() {
            line.old_no_nl = false;
        }
        if !line.has_new() {
            line.new_no_nl = false;
        }
    }

    let mut text = format!(
        "@@ -{old_start},{old_count} +{new_start},{new_count} @@{}\n",
        hunk.section
    );
    for line in &outs {
        match line.kind {
            OutKind::Context if line.old_no_nl != line.new_no_nl => {
                // One side gained or lost its trailing newline; the only way to
                // express that in a patch is a replacement pair.
                text.push('-');
                text.push_str(&line.text);
                text.push('\n');
                if line.old_no_nl {
                    text.push_str(NO_NEWLINE_MARKER);
                    text.push('\n');
                }
                text.push('+');
                text.push_str(&line.text);
                text.push('\n');
                if line.new_no_nl {
                    text.push_str(NO_NEWLINE_MARKER);
                    text.push('\n');
                }
            }
            OutKind::Context => {
                text.push(' ');
                text.push_str(&line.text);
                text.push('\n');
                if line.old_no_nl || line.new_no_nl {
                    text.push_str(NO_NEWLINE_MARKER);
                    text.push('\n');
                }
            }
            OutKind::Added => {
                text.push('+');
                text.push_str(&line.text);
                text.push('\n');
                if line.new_no_nl {
                    text.push_str(NO_NEWLINE_MARKER);
                    text.push('\n');
                }
            }
            OutKind::Removed => {
                text.push('-');
                text.push_str(&line.text);
                text.push('\n');
                if line.old_no_nl {
                    text.push_str(NO_NEWLINE_MARKER);
                    text.push('\n');
                }
            }
        }
    }
    let next_delta = delta_before + new_count as i64 - old_count as i64;
    Some((
        SynthHunk {
            old_count,
            new_count,
            text,
        },
        next_delta,
    ))
}

struct HunkHeader {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    section: String,
}

fn parse_hunk_header(line: &str) -> Option<HunkHeader> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, section) = match rest.find(" @@") {
        Some(position) => (&rest[..position], rest[position + 3..].to_string()),
        None => (rest, String::new()),
    };
    let mut parts = ranges.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    if parts.next().is_some() {
        return None;
    }
    let (old_start, old_count) = parse_range(old)?;
    let (new_start, new_count) = parse_range(new)?;
    Some(HunkHeader {
        old_start,
        old_count,
        new_start,
        new_count,
        section,
    })
}

fn parse_range(text: &str) -> Option<(u32, u32)> {
    let (start, count) = match text.split_once(',') {
        Some((start, count)) => (start, Some(count)),
        None => (text, None),
    };
    let start = start.parse().ok()?;
    let count = match count {
        Some(count) => count.parse().ok()?,
        None => 1,
    };
    Some((start, count))
}

fn decode_path(raw: &str) -> String {
    let raw = raw.trim_end_matches('\r');
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
        return raw.to_string();
    }
    let inner = &bytes[1..bytes.len() - 1];
    let mut out = Vec::with_capacity(inner.len());
    let mut index = 0;
    while index < inner.len() {
        if inner[index] == b'\\' && index + 1 < inner.len() {
            let next = inner[index + 1];
            match next {
                b'a' => {
                    out.push(0x07);
                    index += 2;
                }
                b'b' => {
                    out.push(0x08);
                    index += 2;
                }
                b't' => {
                    out.push(b'\t');
                    index += 2;
                }
                b'n' => {
                    out.push(b'\n');
                    index += 2;
                }
                b'v' => {
                    out.push(0x0b);
                    index += 2;
                }
                b'f' => {
                    out.push(0x0c);
                    index += 2;
                }
                b'r' => {
                    out.push(b'\r');
                    index += 2;
                }
                b'"' => {
                    out.push(b'"');
                    index += 2;
                }
                b'\\' => {
                    out.push(b'\\');
                    index += 2;
                }
                b'0'..=b'7' => {
                    let mut value: u16 = 0;
                    let mut consumed = 0;
                    while consumed < 3 && index + 1 + consumed < inner.len() {
                        let digit = inner[index + 1 + consumed];
                        if (b'0'..=b'7').contains(&digit) {
                            value = value * 8 + u16::from(digit - b'0');
                            consumed += 1;
                        } else {
                            break;
                        }
                    }
                    out.push((value & 0xff) as u8);
                    index += 1 + consumed;
                }
                other => {
                    out.push(other);
                    index += 2;
                }
            }
        } else {
            out.push(inner[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_header_prefix(path: &str, prefix: &str) -> String {
    path.strip_prefix(prefix).unwrap_or(path).to_string()
}

/// Parses a `--- ` or `+++ ` header value. Returns `None` for `/dev/null`.
fn parse_header_path(value: &str, prefix: &str) -> Option<String> {
    let value = value.trim_end_matches('\r');
    let raw = if value.starts_with('"') {
        let mut index = 1;
        let bytes = value.as_bytes();
        while index < bytes.len() {
            if bytes[index] == b'\\' {
                index += 2;
                continue;
            }
            if bytes[index] == b'"' {
                index += 1;
                break;
            }
            index += 1;
        }
        &value[..index.min(value.len())]
    } else {
        value.split('\t').next().unwrap_or(value)
    };
    let decoded = decode_path(raw);
    if decoded == "/dev/null" {
        return None;
    }
    Some(strip_header_prefix(&decoded, prefix))
}

/// Parses one C-quoted path starting at the beginning of `text` and returns the
/// decoded path together with the unconsumed remainder.
fn parse_quoted_token(text: &str) -> Option<(String, &str)> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut index = 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => {
                let end = index + 1;
                return Some((decode_path(&text[..end]), &text[end..]));
            }
            _ => index += 1,
        }
    }
    None
}

fn diff_git_paths(old: &str, new: &str) -> (Option<String>, Option<String>) {
    match (old.strip_prefix("a/"), new.strip_prefix("b/")) {
        (Some(old), Some(new)) if !old.is_empty() && !new.is_empty() => {
            (Some(old.to_string()), Some(new.to_string()))
        }
        _ => (None, None),
    }
}

fn parse_diff_git_line(rest: &str) -> (Option<String>, Option<String>) {
    let rest = rest.trim_end_matches('\r').trim_start();
    if let Some((old, remainder)) = parse_quoted_token(rest) {
        let remainder = remainder.trim_start();
        let new = if remainder.starts_with('"') {
            let Some((new, trailing)) = parse_quoted_token(remainder) else {
                return (None, None);
            };
            if !trailing.trim().is_empty() {
                return (None, None);
            }
            new
        } else {
            remainder.to_string()
        };
        if old.is_empty() || new.is_empty() {
            return (None, None);
        }
        return diff_git_paths(&old, &new);
    }
    // Old path unquoted, new path quoted (git quotes each side independently).
    let mut search = 0usize;
    while let Some(found) = rest[search..].find(" \"") {
        let space = search + found;
        let quote_start = space + 1;
        if let Some((new, trailing)) = parse_quoted_token(&rest[quote_start..]) {
            let old = &rest[..space];
            if !old.is_empty() && trailing.trim().is_empty() {
                return diff_git_paths(old, &new);
            }
        }
        search = quote_start;
    }
    // Both paths unquoted. Git emits `a/<path> b/<path>` for ordinary diffs, so
    // prefer the split where the stripped halves are identical. That keeps paths
    // containing ` b/` intact instead of splitting at the last occurrence.
    let mut search = 0usize;
    while let Some(found) = rest[search..].find(" b/") {
        let separator = search + found;
        let old = &rest[..separator];
        let new = &rest[separator + 1..];
        if let (Some(old_path), Some(new_path)) = (old.strip_prefix("a/"), new.strip_prefix("b/"))
            && old_path == new_path
        {
            return (Some(old_path.to_string()), Some(new_path.to_string()));
        }
        search = separator + 1;
    }
    (None, None)
}

pub fn quote_git_path(prefix: &str, path: &str) -> String {
    quote_path(prefix, path)
}

fn quote_path(prefix: &str, path: &str) -> String {
    let full = format!("{prefix}{path}");
    let needs_quote = full
        .chars()
        .any(|character| character == '"' || character == '\\' || character.is_control());
    if !needs_quote {
        return full;
    }
    let mut out = String::with_capacity(full.len() + 2);
    out.push('"');
    for byte in full.as_bytes() {
        match *byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            0x07 => out.push_str("\\a"),
            0x08 => out.push_str("\\b"),
            0x0b => out.push_str("\\v"),
            0x0c => out.push_str("\\f"),
            0x20..=0x7e => out.push(*byte as char),
            other => out.push_str(&format!("\\{other:03o}")),
        }
    }
    out.push('"');
    out
}

struct FileBuilder {
    preamble: String,
    hunks: Vec<Hunk>,
    hunk: Option<Hunk>,
    old_candidate: Option<String>,
    new_candidate: Option<String>,
    old_header: Option<String>,
    new_header: Option<String>,
    rename_from: Option<String>,
    rename_to: Option<String>,
    copy_from: Option<String>,
    copy_to: Option<String>,
    new_file: bool,
    deleted_file: bool,
    rename: bool,
    copy: bool,
    mode_change: bool,
    submodule: bool,
    symlink: bool,
    binary: bool,
    old_mode: Option<String>,
    new_mode: Option<String>,
}

impl FileBuilder {
    fn new() -> Self {
        Self {
            preamble: String::new(),
            hunks: Vec::new(),
            hunk: None,
            old_candidate: None,
            new_candidate: None,
            old_header: None,
            new_header: None,
            rename_from: None,
            rename_to: None,
            copy_from: None,
            copy_to: None,
            new_file: false,
            deleted_file: false,
            rename: false,
            copy: false,
            mode_change: false,
            submodule: false,
            symlink: false,
            binary: false,
            old_mode: None,
            new_mode: None,
        }
    }

    fn header(&mut self, line: &str) {
        let rest = line.trim_start_matches("diff --git ");
        let (old, new) = parse_diff_git_line(rest);
        self.old_candidate = old;
        self.new_candidate = new;
        self.preamble.push_str(line);
        self.preamble.push('\n');
    }

    fn line(&mut self, raw: &str, view: &str) {
        if view.starts_with("@@")
            && let Some(header) = parse_hunk_header(view)
        {
            self.flush_hunk();
            let header_text = view.to_string();
            self.hunk = Some(Hunk {
                header: header_text,
                raw: raw.to_string(),
                section: header.section,
                old_start: header.old_start,
                old_count: header.old_count,
                new_start: header.new_start,
                new_count: header.new_count,
                lines: Vec::new(),
            });
            return;
        }
        if let Some(hunk) = self.hunk.as_mut() {
            hunk.raw.push_str(raw);
            // Keep `\r` in content lines so CRLF file content survives synthesis.
            let line = raw.strip_suffix('\n').unwrap_or(raw);
            let kind = match line.as_bytes().first() {
                Some(b' ') => HunkLineKind::Context,
                Some(b'+') => HunkLineKind::Added,
                Some(b'-') => HunkLineKind::Removed,
                Some(b'\\') => HunkLineKind::NoNewline,
                _ => HunkLineKind::Other,
            };
            let text = match kind {
                HunkLineKind::Context | HunkLineKind::Added | HunkLineKind::Removed => {
                    line[1..].to_string()
                }
                _ => line.to_string(),
            };
            hunk.lines.push(HunkLine { kind, text });
            return;
        }
        self.meta(view);
        self.preamble.push_str(raw);
    }

    fn meta(&mut self, line: &str) {
        if let Some(rest) = line.strip_prefix("new file mode ") {
            self.new_file = true;
            let mode = rest.trim().to_string();
            if mode == "160000" {
                self.submodule = true;
            }
            if mode == "120000" {
                self.symlink = true;
            }
            self.new_mode = Some(mode);
        } else if let Some(rest) = line.strip_prefix("deleted file mode ") {
            self.deleted_file = true;
            let mode = rest.trim().to_string();
            if mode == "160000" {
                self.submodule = true;
            }
            if mode == "120000" {
                self.symlink = true;
            }
            self.old_mode = Some(mode);
        } else if let Some(rest) = line.strip_prefix("old mode ") {
            self.old_mode = Some(rest.trim().to_string());
            self.mode_change = true;
            if rest.trim() == "160000" {
                self.submodule = true;
            }
            if rest.trim() == "120000" {
                self.symlink = true;
            }
        } else if let Some(rest) = line.strip_prefix("new mode ") {
            self.new_mode = Some(rest.trim().to_string());
            self.mode_change = true;
            if rest.trim() == "160000" {
                self.submodule = true;
            }
            if rest.trim() == "120000" {
                self.symlink = true;
            }
        } else if let Some(rest) = line.strip_prefix("index ") {
            let mode = rest.split_whitespace().last();
            if mode == Some("160000") {
                self.submodule = true;
            }
            if mode == Some("120000") {
                self.symlink = true;
            }
        } else if let Some(rest) = line.strip_prefix("rename from ") {
            self.rename = true;
            self.rename_from = Some(decode_path(rest));
        } else if let Some(rest) = line.strip_prefix("rename to ") {
            self.rename = true;
            self.rename_to = Some(decode_path(rest));
        } else if let Some(rest) = line.strip_prefix("copy from ") {
            self.copy = true;
            self.copy_from = Some(decode_path(rest));
        } else if let Some(rest) = line.strip_prefix("copy to ") {
            self.copy = true;
            self.copy_to = Some(decode_path(rest));
        } else if let Some(rest) = line.strip_prefix("--- ") {
            let path = parse_header_path(rest, "a/");
            if path.is_none() {
                self.new_file = true;
            } else {
                self.old_header = path;
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            let path = parse_header_path(rest, "b/");
            if path.is_none() {
                self.deleted_file = true;
            } else {
                self.new_header = path;
            }
        } else if line.starts_with("Binary file ")
            || line.starts_with("Binary files ")
            || line == "GIT binary patch"
        {
            self.binary = true;
        }
    }

    fn flush_hunk(&mut self) {
        if let Some(hunk) = self.hunk.take() {
            self.hunks.push(hunk);
        }
    }

    fn finish(mut self) -> FilePatch {
        self.flush_hunk();
        // Authoritative per-file headers (`+++`/`---`) and rename/copy lines win
        // over the ambiguous `diff --git` line, which is only a fallback for
        // header-less entries such as empty or mode-only files.
        let path = self
            .new_header
            .clone()
            .or_else(|| self.rename_to.clone())
            .or_else(|| self.copy_to.clone())
            .or_else(|| self.old_header.clone())
            .or_else(|| self.new_candidate.clone())
            .or_else(|| self.old_candidate.clone())
            .or_else(|| self.rename_from.clone())
            .or_else(|| self.copy_from.clone())
            .unwrap_or_default();
        let old = self
            .old_header
            .clone()
            .or_else(|| self.rename_from.clone())
            .or_else(|| self.copy_from.clone())
            .or_else(|| self.old_candidate.clone());
        let old_path = old.filter(|candidate| !candidate.is_empty() && *candidate != path);
        let status = if self.new_file {
            "added"
        } else if self.deleted_file {
            "deleted"
        } else if self.rename {
            "renamed"
        } else if self.copy {
            "copied"
        } else if self.mode_change && self.hunks.is_empty() && !self.binary {
            "mode"
        } else {
            "modified"
        };
        let mut additions = 0;
        let mut deletions = 0;
        for hunk in &self.hunks {
            for line in &hunk.lines {
                match line.kind {
                    HunkLineKind::Added => additions += 1,
                    HunkLineKind::Removed => deletions += 1,
                    _ => {}
                }
            }
        }
        FilePatch {
            path,
            old_path,
            preamble: self.preamble,
            hunks: self.hunks,
            status: status.to_string(),
            binary: self.binary,
            new_file: self.new_file,
            deleted_file: self.deleted_file,
            rename: self.rename,
            copy: self.copy,
            mode_change: self.mode_change,
            submodule: self.submodule,
            symlink: self.symlink,
            old_mode: self.old_mode,
            new_mode: self.new_mode,
            additions,
            deletions,
        }
    }
}

#[cfg(test)]
#[path = "patch_tests.rs"]
mod tests;
