//! Native editor helpers: syntax-highlighted layout jobs, identifier lookup,
//! and background go-to-definition (same-file plus local workspace scan).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::widgets::text_edit::TextEditState;
use eframe::egui::{self, Color32, FontId, Id};
use tree_sitter::{Node, Parser};

use crate::theme::Palette;

pub use crate::surfaces::editor_syntax::{
    Diagnostic, HighlightSpan, Language, SyntaxClass, SyntaxSnapshot, cached_syntax,
    clear_syntax_cache, parse_syntax, syntax_for,
};

/// Spans passed to the layouter: highlighting can be turned off in Settings
/// while diagnostics and definition lookup keep working.
pub fn visible_spans(
    highlight: bool,
    snapshot: Option<&SyntaxSnapshot>,
) -> Option<&[HighlightSpan]> {
    if highlight {
        snapshot.map(|snapshot| snapshot.spans.as_slice())
    } else {
        None
    }
}

/// Builds the multi-section editor `LayoutJob`. Byte ranges that are not
/// covered by a visible span keep the base text color, matching the plain
/// single-section job used before highlighting existed.
pub fn layout_job(
    text: &str,
    spans: Option<&[HighlightSpan]>,
    palette: &Palette,
    font: &FontId,
    base_color: Color32,
    width: f32,
    line_height: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    job.keep_trailing_whitespace = true;
    let text_format = |color: Color32| TextFormat {
        font_id: font.clone(),
        color,
        line_height: Some(line_height),
        ..Default::default()
    };
    let Some(spans) = spans else {
        job.append(text, 0.0, text_format(base_color));
        return job;
    };
    let mut cursor = 0usize;
    for span in spans {
        if span.class.is_plain() {
            continue;
        }
        let start = snap_boundary(text, span.start, false).max(cursor);
        let end = snap_boundary(text, span.end, false);
        if start >= end || end > text.len() {
            continue;
        }
        let color = span.class.color(palette);
        if color == base_color {
            continue;
        }
        if start > cursor {
            job.append(&text[cursor..start], 0.0, text_format(base_color));
        }
        job.append(&text[start..end], 0.0, text_format(color));
        cursor = end;
    }
    if cursor < text.len() {
        job.append(&text[cursor..], 0.0, text_format(base_color));
    }
    job
}

fn snap_boundary(text: &str, index: usize, round_up: bool) -> usize {
    let mut index = index.min(text.len());
    if round_up {
        while index < text.len() && !text.is_char_boundary(index) {
            index += 1;
        }
    } else {
        while index > 0 && !text.is_char_boundary(index) {
            index -= 1;
        }
    }
    index
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentifierAt {
    pub word: String,
    pub start: usize,
    pub end: usize,
}

fn is_identifier_char(character: char) -> bool {
    character == '_' || character.is_alphanumeric()
}

/// Identifier touching `offset`: inside a word, or immediately after it when
/// the caret sits at the end of an identifier.
pub fn identifier_at(text: &str, offset: usize) -> Option<IdentifierAt> {
    if text.is_empty() {
        return None;
    }
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let mut start = offset;
    let at_offset = text[offset..]
        .chars()
        .next()
        .filter(|character| is_identifier_char(*character));
    if at_offset.is_none() {
        if offset == 0 {
            return None;
        }
        let previous = text[..offset].char_indices().next_back()?;
        if !is_identifier_char(previous.1) {
            return None;
        }
        start = previous.0;
    }
    while let Some((index, character)) = text[..start].char_indices().next_back() {
        if is_identifier_char(character) {
            start = index;
        } else {
            break;
        }
    }
    let mut end = start;
    for (index, character) in text[start..].char_indices() {
        if is_identifier_char(character) {
            end = start + index + character.len_utf8();
        } else {
            break;
        }
    }
    if start >= end {
        return None;
    }
    let word = &text[start..end];
    let first = word.chars().next()?;
    if !(first == '_' || first.is_alphabetic()) {
        return None;
    }
    Some(IdentifierAt {
        word: word.to_string(),
        start,
        end,
    })
}

/// Byte offset of the primary caret in the editor identified by `editor_id`.
pub fn caret_byte(text: &str, ctx: &egui::Context, editor_id: Id) -> Option<usize> {
    let state = TextEditState::load(ctx, editor_id)?;
    let range = state.cursor.char_range()?;
    let char_index = range.primary.index.0;
    Some(
        text.char_indices()
            .nth(char_index)
            .map(|(byte, _)| byte)
            .unwrap_or(text.len()),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionCandidate {
    /// Path in the same form the files panel uses: the active tab path for
    /// same-file hits, the local workspace path for cross-file hits.
    pub path: String,
    /// 1-based line.
    pub line: usize,
    /// 1-based column.
    pub col: usize,
    /// Trimmed source line shown in the chooser.
    pub preview: String,
    pub same_file: bool,
}

#[derive(Clone, Debug)]
pub struct DefinitionResult {
    pub request_id: u64,
    pub word: String,
    pub candidates: Vec<DefinitionCandidate>,
}

pub struct DefinitionJob {
    pub request_id: u64,
    pub language: Language,
    pub active_path: String,
    pub active_local: PathBuf,
    pub root: PathBuf,
    pub word: String,
    pub text: String,
    pub ctx: egui::Context,
}

/// Slot for the in-flight definition request id.
pub fn definition_pending_id() -> Id {
    Id::unique("editor-definition-pending")
}

/// Per-request result slot, so a slower older job can never overwrite the
/// newest result.
pub fn definition_result_id(request_id: u64) -> Id {
    Id::unique(("editor-definition-result", request_id))
}

/// A definition result is accepted only when it answers the request that is
/// still pending.
pub fn definition_result_is_current(pending_request: Option<u64>, result_request_id: u64) -> bool {
    pending_request == Some(result_request_id)
}

/// Publishes a finished definition result if its request is still the newest
/// one. Stale results are dropped instead of replacing the current slot.
pub fn publish_definition_result(ctx: &egui::Context, result: DefinitionResult) {
    let pending = ctx.data(|data| data.get_temp::<u64>(definition_pending_id()));
    if !definition_result_is_current(pending, result.request_id) {
        return;
    }
    let slot = definition_result_id(result.request_id);
    ctx.data_mut(|data| {
        data.insert_temp(slot, result);
    });
    ctx.request_repaint();
}

pub fn is_keyword(language: Language, word: &str) -> bool {
    match language {
        Language::Rust => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "Self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "true"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Language::Json => matches!(word, "true" | "false" | "null"),
        Language::JavaScript => matches!(
            word,
            "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "function"
                | "if"
                | "import"
                | "in"
                | "instanceof"
                | "let"
                | "new"
                | "null"
                | "of"
                | "return"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "typeof"
                | "undefined"
                | "var"
                | "void"
                | "while"
                | "with"
                | "yield"
        ),
        Language::Python => matches!(
            word,
            "False"
                | "None"
                | "True"
                | "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "self"
                | "try"
                | "while"
                | "with"
                | "yield"
        ),
    }
}

fn parse_tree(language: Language, text: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser.set_language(&language.ts_language()).ok()?;
    parser.parse(text, None)
}

fn definition_name_node<'a>(node: Node<'a>, language: Language) -> Option<Node<'a>> {
    let kind = node.kind();
    let declaration = match language {
        Language::Rust => matches!(
            kind,
            "function_item"
                | "struct_item"
                | "enum_item"
                | "trait_item"
                | "type_item"
                | "const_item"
                | "static_item"
                | "mod_item"
                | "macro_definition"
                | "union_item"
                | "associated_type"
        ),
        Language::JavaScript => matches!(
            kind,
            "function_declaration"
                | "generator_function_declaration"
                | "function_expression"
                | "class_declaration"
                | "class"
                | "method_definition"
                | "variable_declarator"
                | "import_specifier"
                | "export_specifier"
        ),
        Language::Python => matches!(kind, "function_definition" | "class_definition"),
        Language::Json => false,
    };
    if !declaration {
        return None;
    }
    if matches!(language, Language::JavaScript)
        && matches!(kind, "import_specifier" | "export_specifier")
    {
        return node
            .child_by_field_name("alias")
            .or_else(|| node.child_by_field_name("name"));
    }
    node.child_by_field_name("name")
}

fn collect_definitions(
    node: Node<'_>,
    text: &str,
    language: Language,
    word: &str,
    found: &mut Vec<DefinitionCandidate>,
) {
    if found.len() >= MAX_DEFINITION_CANDIDATES {
        return;
    }
    if let Some(name) = definition_name_node(node, language)
        && name.utf8_text(text.as_bytes()).ok() == Some(word)
    {
        let position = name.start_position();
        let candidate = DefinitionCandidate {
            path: String::new(),
            line: position.row + 1,
            col: position.column + 1,
            preview: line_preview(text, position.row),
            same_file: false,
        };
        found.push(candidate);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_definitions(child, text, language, word, found);
        if found.len() >= MAX_DEFINITION_CANDIDATES {
            return;
        }
    }
}

fn line_preview(text: &str, row: usize) -> String {
    let line = text.lines().nth(row).unwrap_or_default().trim();
    if line.chars().count() <= 96 {
        line.to_string()
    } else {
        let mut clipped: String = line.chars().take(95).collect();
        clipped.push('…');
        clipped
    }
}

/// Definition sites for `word` inside `text`, in source order.
pub fn same_file_definitions(
    language: Language,
    text: &str,
    word: &str,
) -> Vec<DefinitionCandidate> {
    if word.is_empty() || is_keyword(language, word) {
        return Vec::new();
    }
    let Some(tree) = parse_tree(language, text) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    collect_definitions(tree.root_node(), text, language, word, &mut found);
    found.sort_by_key(|candidate| (candidate.line, candidate.col));
    found.dedup_by(|a, b| a.line == b.line && a.col == b.col);
    found
}

pub const MAX_DEFINITION_CANDIDATES: usize = 16;
pub const WORKSPACE_SCAN_MAX_FILES: usize = 5000;
pub const WORKSPACE_SCAN_MAX_BYTES: u64 = 256 * 1024;
pub const WORKSPACE_SCAN_MAX_CANDIDATES: usize = 24;
pub const WORKSPACE_SCAN_BUDGET: Duration = Duration::from_secs(3);
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "target",
    "node_modules",
    "dist",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".turbo",
    ".cache",
    "coverage",
];

#[derive(Clone, Debug)]
pub struct WorkspaceScanLimits {
    pub max_files: usize,
    pub max_bytes: u64,
    pub budget: Duration,
    pub max_candidates: usize,
}

impl Default for WorkspaceScanLimits {
    fn default() -> Self {
        Self {
            max_files: WORKSPACE_SCAN_MAX_FILES,
            max_bytes: WORKSPACE_SCAN_MAX_BYTES,
            budget: WORKSPACE_SCAN_BUDGET,
            max_candidates: WORKSPACE_SCAN_MAX_CANDIDATES,
        }
    }
}

/// Scans a local workspace for same-language definitions of `word`.
///
/// The walk never follows symlinks, stays under the canonical root, skips
/// `.git`, `target`, `node_modules`, `dist`, and similar build/VCS folders,
/// reads files up to 256 KiB, and stops at the file count, time, and candidate
/// caps.
pub fn scan_workspace_definitions(
    root: &Path,
    active_path: &Path,
    language: Language,
    word: &str,
    limits: &WorkspaceScanLimits,
) -> Vec<DefinitionCandidate> {
    if word.is_empty() || is_keyword(language, word) {
        return Vec::new();
    }
    let extensions = language.source_extensions();
    if extensions.is_empty() {
        return Vec::new();
    }
    if root.canonicalize().is_err() {
        return Vec::new();
    }
    let active_canonical = active_path.canonicalize().ok();
    let started = Instant::now();
    let mut candidates = Vec::new();
    // Walk the root as given so candidate paths keep the same form as the
    // files panel; symlinks are skipped, which confines the walk to the root.
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    let mut budget_spent = false;
    while let Some(directory) = stack.pop() {
        if budget_spent
            || visited >= limits.max_files
            || candidates.len() >= limits.max_candidates
            || started.elapsed() >= limits.budget
        {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for path in children.into_iter().rev() {
            if budget_spent
                || visited >= limits.max_files
                || candidates.len() >= limits.max_candidates
                || started.elapsed() >= limits.budget
            {
                break;
            }
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let file_type = metadata.file_type();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                if SKIPPED_DIRS.contains(&name) || !path.starts_with(root) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            visited += 1;
            let extension = path
                .extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension.to_ascii_lowercase())
                .unwrap_or_default();
            if !extensions.contains(&extension.as_str()) {
                continue;
            }
            if path == active_path.to_path_buf()
                || active_canonical
                    .as_ref()
                    .is_some_and(|active| path.canonicalize().ok().as_ref() == Some(active))
            {
                continue;
            }
            if metadata.len() > limits.max_bytes {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.len() as u64 > limits.max_bytes {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            if !text.contains(word) {
                continue;
            }
            for mut candidate in same_file_definitions(language, &text, word) {
                candidate.path = path.to_string_lossy().to_string();
                candidate.same_file = false;
                candidates.push(candidate);
                if candidates.len() >= limits.max_candidates {
                    break;
                }
            }
            if started.elapsed() >= limits.budget {
                budget_spent = true;
                break;
            }
        }
    }
    candidates
}

/// Resolves `word` in the active buffer and, when `job.root` is local, scans
/// the workspace on a background thread. Results land in egui temp data under
/// [`definition_result_id`].
pub fn spawn_definition_job(job: DefinitionJob) {
    let spawned = std::thread::Builder::new()
        .name("rchamber-definition".into())
        .spawn(move || {
            let mut candidates = same_file_definitions(job.language, &job.text, &job.word);
            for candidate in &mut candidates {
                candidate.path = job.active_path.clone();
                candidate.same_file = true;
            }
            let cross = scan_workspace_definitions(
                &job.root,
                &job.active_local,
                job.language,
                &job.word,
                &WorkspaceScanLimits::default(),
            );
            candidates.extend(cross);
            candidates.truncate(MAX_DEFINITION_CANDIDATES + WORKSPACE_SCAN_MAX_CANDIDATES);
            publish_definition_result(
                &job.ctx,
                DefinitionResult {
                    request_id: job.request_id,
                    word: job.word.clone(),
                    candidates,
                },
            );
        });
    if let Err(error) = spawned {
        tracing::warn!("could not start definition worker: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;
    use eframe::egui::text::LayoutSection;

    fn temp_dir(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rchamber-editor-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn section_text<'a>(source: &'a str, section: &LayoutSection) -> &'a str {
        &source[section.byte_range.start.0..section.byte_range.end.0]
    }

    #[test]
    fn highlighting_toggle_switches_layout_job_between_plain_and_colored() {
        let source = "fn main() {\n    let value = 42;\n}\n";
        let snapshot = parse_syntax(Language::Rust, source);
        let palette = Palette::dark();
        let font = theme::font_mono(12.0);

        let plain = layout_job(
            source,
            visible_spans(false, Some(&snapshot)),
            &palette,
            &font,
            palette.body,
            f32::INFINITY,
            19.0,
        );
        assert_eq!(plain.sections.len(), 1);
        assert_eq!(plain.sections[0].format.color, palette.body);
        assert_eq!(
            (
                plain.sections[0].byte_range.start.0,
                plain.sections[0].byte_range.end.0
            ),
            (0, source.len())
        );

        let colored = layout_job(
            source,
            visible_spans(true, Some(&snapshot)),
            &palette,
            &font,
            palette.body,
            f32::INFINITY,
            19.0,
        );
        assert!(colored.sections.len() > 1);
        let keyword = colored.sections.iter().find(|section| {
            section.format.color == palette.purple && section_text(source, section) == "fn"
        });
        assert!(keyword.is_some(), "keyword section in colored job");
        let rebuilt: String = colored
            .sections
            .iter()
            .map(|section| section_text(source, section))
            .collect();
        assert_eq!(rebuilt, source);
        assert!(visible_spans(false, Some(&snapshot)).is_none());
        assert!(visible_spans(true, None).is_none());
    }

    #[test]
    fn layout_job_handles_unsorted_or_out_of_bounds_spans() {
        let palette = Palette::dark();
        let font = theme::font_mono(12.0);
        let source = "let π = \"héllo\";";
        let spans = [
            HighlightSpan {
                start: 4,
                end: 6,
                class: SyntaxClass::Variable,
            },
            HighlightSpan {
                start: 9,
                end: source.len(),
                class: SyntaxClass::String,
            },
            HighlightSpan {
                start: 0,
                end: 3,
                class: SyntaxClass::Keyword,
            },
            HighlightSpan {
                start: 500,
                end: 600,
                class: SyntaxClass::Number,
            },
        ];
        let job = layout_job(
            source,
            Some(&spans),
            &palette,
            &font,
            palette.body,
            f32::INFINITY,
            19.0,
        );
        let rebuilt: String = job
            .sections
            .iter()
            .map(|section| section_text(source, section))
            .collect();
        assert_eq!(rebuilt, source);
    }

    #[test]
    fn identifier_lookup_handles_caret_edges() {
        let text = "let value = compute(value);";
        let inside = identifier_at(text, 6).unwrap();
        assert_eq!(inside.word, "value");
        assert_eq!((inside.start, inside.end), (4, 9));
        let end_of_word = identifier_at(text, 9).unwrap();
        assert_eq!(end_of_word.word, "value");
        let on_next_char = identifier_at(text, 3).unwrap();
        assert_eq!(on_next_char.word, "let");
        assert!(identifier_at(text, 10).is_none(), "space before =");
        assert!(identifier_at("123 + 4", 2).is_none());
        assert!(identifier_at("", 0).is_none());
        let start = identifier_at(text, 4).unwrap();
        assert_eq!(start.word, "value");
        let last = identifier_at("value;", 5).unwrap();
        assert_eq!(last.word, "value");
        let unicode = "let café = 1;";
        let found = identifier_at(unicode, 8).unwrap();
        assert_eq!(found.word, "café");
        assert_eq!(&unicode[found.start..found.end], "café");
    }

    #[test]
    fn same_file_definitions_find_rust_items() {
        let source = "struct Widget { value: i32 }\nimpl Widget {\n    fn build(value: i32) -> Widget { Widget { value } }\n}\nfn main() { let w = Widget::build(3); }\n";
        let found = same_file_definitions(Language::Rust, source, "Widget");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].line, 1);
        assert_eq!(found[0].col, 8);
        assert!(found[0].preview.contains("struct Widget"));
        let build = same_file_definitions(Language::Rust, source, "build");
        assert_eq!(build.len(), 1);
        assert_eq!(build[0].line, 3);
        let main_fn = same_file_definitions(Language::Rust, source, "main");
        assert_eq!(main_fn.len(), 1);
        assert_eq!(main_fn[0].line, 5);
        assert!(same_file_definitions(Language::Rust, source, "fn").is_empty());
        assert!(same_file_definitions(Language::Rust, source, "missing").is_empty());
    }

    #[test]
    fn same_file_definitions_find_javascript_and_python_symbols() {
        let js = "import { alpha as beta } from \"./a\";\nfunction greet() {}\nclass Widget {}\nconst answer = 42;\nconst run = function () {};\n";
        assert_eq!(
            same_file_definitions(Language::JavaScript, js, "greet")[0].line,
            2
        );
        assert_eq!(
            same_file_definitions(Language::JavaScript, js, "Widget")[0].line,
            3
        );
        assert_eq!(
            same_file_definitions(Language::JavaScript, js, "answer")[0].line,
            4
        );
        assert_eq!(
            same_file_definitions(Language::JavaScript, js, "beta")[0].line,
            1
        );
        assert_eq!(
            same_file_definitions(Language::JavaScript, js, "run")[0].line,
            5
        );

        let python = "class Greeter:\n    pass\n\ndef greet(name):\n    return name\n\nresult = greet(\"x\")\n";
        assert_eq!(
            same_file_definitions(Language::Python, python, "Greeter")[0].line,
            1
        );
        assert_eq!(
            same_file_definitions(Language::Python, python, "greet")[0].line,
            4
        );
        assert!(same_file_definitions(Language::Python, python, "result").is_empty());
        assert!(same_file_definitions(Language::Json, "{\"a\": 1}", "a").is_empty());
    }

    #[test]
    fn workspace_scan_finds_cross_file_definitions_and_skips_heavy_dirs() {
        let directory = temp_dir("scan");
        let src = directory.join("src");
        let skipped = directory.join("target").join("debug");
        let modules = directory.join("node_modules").join("pkg");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&skipped).unwrap();
        std::fs::create_dir_all(&modules).unwrap();
        std::fs::create_dir_all(directory.join("dist")).unwrap();
        let active = src.join("main.rs");
        std::fs::write(&active, "fn main() { helper(); }\n").unwrap();
        let helper = src.join("helper.rs");
        std::fs::write(
            &helper,
            "pub struct Helper;\npub fn helper() -> Helper { Helper }\n",
        )
        .unwrap();
        std::fs::write(skipped.join("generated.rs"), "pub fn helper() {}\n").unwrap();
        std::fs::write(
            directory.join("dist").join("bundle.js"),
            "function helper() {}\n",
        )
        .unwrap();
        std::fs::write(
            directory.join("big.rs"),
            format!("// {}\npub fn helper() {{}}\n", "x".repeat(300 * 1024)),
        )
        .unwrap();

        let found = scan_workspace_definitions(
            &directory,
            &active,
            Language::Rust,
            "helper",
            &WorkspaceScanLimits::default(),
        );
        let paths: Vec<String> = found
            .iter()
            .map(|candidate| candidate.path.clone())
            .collect();
        let expected = helper.to_string_lossy().to_string();
        assert_eq!(paths, vec![expected]);
        assert_eq!(found[0].line, 2);
        assert!(!found[0].same_file);
        assert!(found[0].preview.contains("pub fn helper"));

        let found_helper_type = scan_workspace_definitions(
            &directory,
            &active,
            Language::Rust,
            "Helper",
            &WorkspaceScanLimits::default(),
        );
        assert_eq!(found_helper_type.len(), 1);
        assert_eq!(found_helper_type[0].line, 1);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn workspace_scan_respects_file_and_candidate_caps() {
        let directory = temp_dir("caps");
        let active = directory.join("main.py");
        std::fs::write(&active, "greet()\n").unwrap();
        for index in 0..6 {
            std::fs::write(
                directory.join(format!("mod{index}.py")),
                format!("def greet_{index}():\n    pass\ndef greet():\n    pass\n"),
            )
            .unwrap();
        }
        let limits = WorkspaceScanLimits {
            max_files: 2,
            max_bytes: WORKSPACE_SCAN_MAX_BYTES,
            budget: Duration::from_secs(10),
            max_candidates: 1,
        };
        let found =
            scan_workspace_definitions(&directory, &active, Language::Python, "greet", &limits);
        assert_eq!(found.len(), 1);
        let unlimited = WorkspaceScanLimits {
            max_files: 5000,
            max_bytes: WORKSPACE_SCAN_MAX_BYTES,
            budget: Duration::from_secs(10),
            max_candidates: 24,
        };
        let all =
            scan_workspace_definitions(&directory, &active, Language::Python, "greet", &unlimited);
        assert_eq!(all.len(), 6);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn workspace_scan_never_leaves_the_root_through_symlinks() {
        let directory = temp_dir("confine");
        let outside = temp_dir("outside");
        std::fs::write(outside.join("hidden.rs"), "pub fn secret() {}\n").unwrap();
        let active = directory.join("main.rs");
        std::fs::write(&active, "fn main() { secret(); }\n").unwrap();
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&outside, directory.join("link"));
        }
        #[cfg(windows)]
        {
            let _ = std::os::windows::fs::symlink_dir(&outside, directory.join("link"));
        }
        let found = scan_workspace_definitions(
            &directory,
            &active,
            Language::Rust,
            "secret",
            &WorkspaceScanLimits::default(),
        );
        assert!(found.is_empty());
        let _ = std::fs::remove_dir_all(&directory);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn definition_job_posts_candidates_to_context() {
        let directory = temp_dir("job");
        let active = directory.join("main.rs");
        let source = "fn helper() {}\nfn main() { helper(); }\n";
        std::fs::write(&active, source).unwrap();
        std::fs::write(directory.join("extra.rs"), "pub fn helper() {}\n").unwrap();
        let ctx = egui::Context::default();
        ctx.data_mut(|data| {
            data.insert_temp(definition_pending_id(), 3_u64);
        });
        spawn_definition_job(DefinitionJob {
            request_id: 3,
            language: Language::Rust,
            active_path: active.to_string_lossy().to_string(),
            active_local: active.clone(),
            root: directory.clone(),
            word: "helper".into(),
            text: source.into(),
            ctx: ctx.clone(),
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut result = None;
        let slot = definition_result_id(3);
        while Instant::now() < deadline {
            result = ctx.data(|data| data.get_temp::<DefinitionResult>(slot));
            if result.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = result.expect("definition result");
        assert_eq!(result.request_id, 3);
        assert_eq!(result.candidates.len(), 2);
        assert!(result.candidates[0].same_file);
        assert_eq!(result.candidates[0].line, 1);
        assert!(!result.candidates[1].same_file);
        assert!(result.candidates[1].path.ends_with("extra.rs"));
        let _ = std::fs::remove_dir_all(&directory);
    }

    fn result_for(request_id: u64, word: &str) -> DefinitionResult {
        DefinitionResult {
            request_id,
            word: word.into(),
            candidates: Vec::new(),
        }
    }

    #[test]
    fn stale_definition_results_never_replace_the_latest_request() {
        assert!(definition_result_is_current(Some(2), 2));
        assert!(!definition_result_is_current(Some(2), 1));
        assert!(!definition_result_is_current(None, 1));

        let ctx = egui::Context::default();
        ctx.data_mut(|data| {
            data.insert_temp(definition_pending_id(), 2_u64);
        });
        // The newer request finishes first and lands in its own slot.
        publish_definition_result(&ctx, result_for(2, "newer"));
        // The older, slower request finishes later and must not clobber it.
        publish_definition_result(&ctx, result_for(1, "older"));
        let newer = ctx.data(|data| data.get_temp::<DefinitionResult>(definition_result_id(2)));
        assert_eq!(
            newer.as_ref().map(|result| result.word.as_str()),
            Some("newer")
        );
        let older_slot =
            ctx.data(|data| data.get_temp::<DefinitionResult>(definition_result_id(1)));
        assert!(older_slot.is_none(), "stale results are not published");

        // Even a direct write into the old slot cannot touch the new one.
        ctx.data_mut(|data| {
            data.insert_temp(definition_result_id(1), result_for(1, "late write"));
        });
        let newer = ctx.data(|data| data.get_temp::<DefinitionResult>(definition_result_id(2)));
        assert_eq!(
            newer.as_ref().map(|result| result.word.as_str()),
            Some("newer")
        );
    }
}
