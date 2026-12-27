//! Tree-sitter parsing, syntax highlighting, and diagnostics for the native
//! editor.
//!
//! Parsing runs on one background worker thread. The UI thread only looks up
//! cached snapshots by `(path, revision)` and queues a job when missing;
//! pending jobs are coalesced per path so rapid edits never queue stale work.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use eframe::egui;
use serde::{Deserialize, Serialize};
use tree_sitter::{Language as TsLanguage, Node, Parser};
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

use crate::theme::Palette;

/// Diagnostics kept per snapshot; the strip shows fewer.
pub const MAX_DIAGNOSTICS: usize = 50;
const SYNTAX_CACHE_CAP: usize = 64;
const MAX_ERROR_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    Json,
    JavaScript,
    Python,
}

impl Language {
    pub fn from_path(path: &str) -> Option<Self> {
        let extension = path
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .unwrap_or_default();
        match extension.as_str() {
            "rs" => Some(Self::Rust),
            "json" | "jsonc" => Some(Self::Json),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" | "pyi" => Some(Self::Python),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Json => "JSON",
            Self::JavaScript => "JavaScript",
            Self::Python => "Python",
        }
    }

    pub fn ts_language(self) -> TsLanguage {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Json => tree_sitter_json::LANGUAGE.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
        }
    }

    fn highlights_query(self) -> &'static str {
        match self {
            Self::Rust => tree_sitter_rust::HIGHLIGHTS_QUERY,
            Self::Json => tree_sitter_json::HIGHLIGHTS_QUERY,
            Self::JavaScript => tree_sitter_javascript::HIGHLIGHT_QUERY,
            Self::Python => tree_sitter_python::HIGHLIGHTS_QUERY,
        }
    }

    fn config_name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Json => "json",
            Self::JavaScript => "javascript",
            Self::Python => "python",
        }
    }

    /// Lower-case extensions scanned for cross-file definitions.
    pub fn source_extensions(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &["rs"],
            Self::Json => &[],
            Self::JavaScript => &["js", "jsx", "mjs", "cjs"],
            Self::Python => &["py", "pyi"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyntaxClass {
    Keyword,
    Function,
    Type,
    String,
    Number,
    Comment,
    Constant,
    Property,
    Operator,
    Punctuation,
    Attribute,
    Builtin,
    Escape,
    Variable,
}

impl SyntaxClass {
    /// Maps syntax classes onto existing palette tokens.
    pub fn color(self, p: &Palette) -> egui::Color32 {
        match self {
            Self::Keyword => p.purple,
            Self::Function => p.blue,
            Self::Type => p.coral,
            Self::String => p.green,
            Self::Number => p.primary_text,
            Self::Comment => p.fg_muted,
            Self::Constant => p.coral,
            Self::Property => p.blue,
            Self::Operator => p.fg_muted,
            Self::Punctuation => p.fg_faint,
            Self::Attribute => p.primary,
            Self::Builtin => p.primary_text,
            Self::Escape => p.coral,
            Self::Variable => p.body,
        }
    }

    /// Classes that keep the base text color; skipped by the editor layouter.
    pub fn is_plain(self) -> bool {
        matches!(self, Self::Variable | Self::Punctuation)
    }
}

/// Capture names recognized by `tree-sitter-highlight`, in index order.
/// Each index maps to the class used for rendering.
const RECOGNIZED: &[(&str, SyntaxClass)] = &[
    ("comment.documentation", SyntaxClass::Comment),
    ("comment", SyntaxClass::Comment),
    ("keyword", SyntaxClass::Keyword),
    ("string.special.key", SyntaxClass::Property),
    ("string.special", SyntaxClass::String),
    ("string", SyntaxClass::String),
    ("escape", SyntaxClass::Escape),
    ("number", SyntaxClass::Number),
    ("constant.builtin", SyntaxClass::Constant),
    ("constant", SyntaxClass::Constant),
    ("constructor", SyntaxClass::Type),
    ("type.builtin", SyntaxClass::Type),
    ("type", SyntaxClass::Type),
    ("function.macro", SyntaxClass::Attribute),
    ("function.builtin", SyntaxClass::Function),
    ("function.method", SyntaxClass::Function),
    ("function", SyntaxClass::Function),
    ("attribute", SyntaxClass::Attribute),
    ("label", SyntaxClass::Attribute),
    ("property", SyntaxClass::Property),
    ("operator", SyntaxClass::Operator),
    ("punctuation.bracket", SyntaxClass::Punctuation),
    ("punctuation.delimiter", SyntaxClass::Punctuation),
    ("punctuation.special", SyntaxClass::Punctuation),
    ("punctuation", SyntaxClass::Punctuation),
    ("variable.builtin", SyntaxClass::Builtin),
    ("variable.parameter", SyntaxClass::Variable),
    ("variable", SyntaxClass::Variable),
    ("embedded", SyntaxClass::String),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    /// Byte offset from the start of the parsed text.
    pub start: usize,
    /// Exclusive byte offset.
    pub end: usize,
    pub class: SyntaxClass,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    /// 1-based line.
    pub line: usize,
    /// 1-based byte column within the line.
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub message: String,
}

impl Diagnostic {
    pub fn line_label(&self) -> String {
        format!("Ln {}, col {}", self.line, self.col)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxSnapshot {
    pub language: Language,
    pub spans: Vec<HighlightSpan>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Pure parse used by tests and one-off callers; production goes through
/// [`syntax_for`] which parses on the worker thread.
pub fn parse_syntax(language: Language, text: &str) -> SyntaxSnapshot {
    let mut configs = HashMap::new();
    let mut highlighter = Highlighter::new();
    let snapshot = compute_snapshot(language, text, &mut configs, &mut highlighter);
    match Arc::try_unwrap(snapshot) {
        Ok(snapshot) => snapshot,
        Err(shared) => (*shared).clone(),
    }
}

/// Returns the cached snapshot for `(path, revision)`, queueing a background
/// parse when missing. Never blocks the UI thread; the worker requests a
/// repaint when the snapshot is ready.
pub fn syntax_for(
    ctx: &egui::Context,
    path: &str,
    revision: u64,
    language: Language,
    text: &str,
) -> Option<Arc<SyntaxSnapshot>> {
    let service = SyntaxService::get();
    let key = (path.to_string(), revision);
    if let Some(snapshot) = service.cached(&key) {
        return Some(snapshot);
    }
    service.submit(SyntaxJob {
        key,
        language,
        text: text.to_string(),
        ctx: ctx.clone(),
    });
    None
}

pub fn cached_syntax(path: &str, revision: u64) -> Option<Arc<SyntaxSnapshot>> {
    SyntaxService::get().cached(&(path.to_string(), revision))
}

/// Drops every cached syntax snapshot. Called when the workspace changes so
/// memory from the previous project is released and nothing is reused.
pub fn clear_syntax_cache() {
    let service = SyntaxService::get();
    let mut cache = service
        .cache
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache.entries.clear();
    cache.order.clear();
}

/// Appended after the bundled JSON query: tree-sitter-highlight lets later
/// patterns win for the same node, so the key-specific capture must come last.
const JSON_KEY_HIGHLIGHT: &str = "\n(pair key: (_) @string.special.key)\n";

fn build_config(language: Language) -> Option<HighlightConfiguration> {
    let highlights = match language {
        Language::Json => format!("{}{JSON_KEY_HIGHLIGHT}", tree_sitter_json::HIGHLIGHTS_QUERY),
        _ => language.highlights_query().to_string(),
    };
    let mut config = HighlightConfiguration::new(
        language.ts_language(),
        language.config_name(),
        &highlights,
        "",
        "",
    )
    .ok()?;
    let names: Vec<&str> = RECOGNIZED.iter().map(|(name, _)| *name).collect();
    config.configure(&names);
    Some(config)
}

fn highlight_spans(
    config: &HighlightConfiguration,
    text: &str,
    highlighter: &mut Highlighter,
) -> Vec<HighlightSpan> {
    let Ok(events) = highlighter.highlight(config, text.as_bytes(), None, |_| None) else {
        return Vec::new();
    };
    let mut stack: Vec<usize> = Vec::new();
    let mut spans: Vec<HighlightSpan> = Vec::new();
    for event in events {
        let Ok(event) = event else {
            break;
        };
        match event {
            HighlightEvent::HighlightStart(highlight) => stack.push(highlight.0),
            HighlightEvent::HighlightEnd => {
                stack.pop();
            }
            HighlightEvent::Source { start, end } => {
                let Some(&index) = stack.last() else {
                    continue;
                };
                let Some((_, class)) = RECOGNIZED.get(index) else {
                    continue;
                };
                let start = start.min(text.len());
                let end = end.min(text.len());
                if start >= end {
                    continue;
                }
                if let Some(last) = spans.last_mut()
                    && last.end == start
                    && last.class == *class
                {
                    last.end = end;
                } else {
                    spans.push(HighlightSpan {
                        start,
                        end,
                        class: *class,
                    });
                }
            }
        }
    }
    spans
}

fn collect_diagnostics(language: Language, text: &str) -> Vec<Diagnostic> {
    let mut parser = Parser::new();
    if parser.set_language(&language.ts_language()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let root = tree.root_node();
    if !root.has_error() {
        return Vec::new();
    }
    let mut diagnostics = Vec::new();
    walk_error_nodes(root, text.as_bytes(), &mut diagnostics, 0);
    diagnostics.sort_by_key(|diagnostic| {
        (
            diagnostic.line,
            diagnostic.col,
            diagnostic.end_line,
            diagnostic.end_col,
        )
    });
    diagnostics.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.message == b.message);
    diagnostics.truncate(MAX_DIAGNOSTICS);
    diagnostics
}

fn walk_error_nodes(
    node: Node<'_>,
    source: &[u8],
    diagnostics: &mut Vec<Diagnostic>,
    depth: usize,
) {
    if diagnostics.len() >= MAX_DIAGNOSTICS || depth > MAX_ERROR_DEPTH {
        return;
    }
    if node.is_missing() {
        diagnostics.push(make_diagnostic(node, format!("Missing `{}`", node.kind())));
        return;
    }
    if node.is_error() {
        let snippet = node_snippet(node, source);
        let message = if snippet.is_empty() {
            "Unexpected syntax".to_string()
        } else {
            format!("Unexpected syntax `{snippet}`")
        };
        diagnostics.push(make_diagnostic(node, message));
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.is_missing() {
                diagnostics.push(make_diagnostic(
                    child,
                    format!("Missing `{}`", child.kind()),
                ));
            }
        }
        return;
    }
    if !node.has_error() {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_error_nodes(child, source, diagnostics, depth + 1);
    }
}

fn make_diagnostic(node: Node<'_>, message: String) -> Diagnostic {
    let start = node.start_position();
    let end = node.end_position();
    Diagnostic {
        line: start.row + 1,
        col: start.column + 1,
        end_line: end.row + 1,
        end_col: end.column + 1,
        message,
    }
}

fn node_snippet(node: Node<'_>, source: &[u8]) -> String {
    let start = node.start_byte().min(source.len());
    let end = node.end_byte().clamp(start, source.len());
    let raw = String::from_utf8_lossy(&source[start..end]);
    let mut snippet = String::new();
    for word in raw.split_whitespace() {
        if !snippet.is_empty() {
            snippet.push(' ');
        }
        snippet.push_str(word);
        if snippet.chars().count() >= 24 {
            break;
        }
    }
    if snippet.chars().count() > 24 {
        snippet = snippet.chars().take(23).collect();
        snippet.push('…');
    }
    snippet
}

type SyntaxKey = (String, u64);

struct SyntaxJob {
    key: SyntaxKey,
    language: Language,
    text: String,
    ctx: egui::Context,
}

#[derive(Default)]
struct QueueState {
    pending: HashMap<String, SyntaxJob>,
    active: HashSet<SyntaxKey>,
}

struct CacheState {
    entries: HashMap<SyntaxKey, Arc<SyntaxSnapshot>>,
    order: VecDeque<SyntaxKey>,
}

struct SyntaxService {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    cache: Arc<Mutex<CacheState>>,
}

impl SyntaxService {
    fn get() -> &'static Self {
        static SERVICE: OnceLock<SyntaxService> = OnceLock::new();
        SERVICE.get_or_init(|| {
            let queue = Arc::new((Mutex::new(QueueState::default()), Condvar::new()));
            let cache = Arc::new(Mutex::new(CacheState {
                entries: HashMap::new(),
                order: VecDeque::new(),
            }));
            let worker_queue = Arc::clone(&queue);
            let worker_cache = Arc::clone(&cache);
            if let Err(error) = std::thread::Builder::new()
                .name("rchamber-syntax".into())
                .spawn(move || syntax_worker(worker_queue, worker_cache))
            {
                tracing::warn!("could not start syntax worker: {error}");
            }
            Self { queue, cache }
        })
    }

    fn cached(&self, key: &SyntaxKey) -> Option<Arc<SyntaxSnapshot>> {
        self.cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .get(key)
            .cloned()
    }

    /// Queues a job for `key`. A pending job for the same path is replaced by
    /// the latest revision (coalescing), and an identical job already running
    /// or queued is ignored.
    fn submit(&self, job: SyntaxJob) {
        let (lock, condvar) = &*self.queue;
        let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
        if state.active.contains(&job.key) {
            return;
        }
        if state
            .pending
            .get(&job.key.0)
            .is_some_and(|pending| pending.key == job.key)
        {
            return;
        }
        state.pending.insert(job.key.0.clone(), job);
        condvar.notify_one();
    }
}

fn syntax_worker(queue: Arc<(Mutex<QueueState>, Condvar)>, cache: Arc<Mutex<CacheState>>) {
    let mut configs: HashMap<Language, Option<HighlightConfiguration>> = HashMap::new();
    let mut highlighter = Highlighter::new();
    let (lock, condvar) = &*queue;
    loop {
        let job = {
            let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
            loop {
                if let Some(path) = state.pending.keys().next().cloned()
                    && let Some(job) = state.pending.remove(&path)
                {
                    state.active.insert(job.key.clone());
                    break job;
                }
                state = condvar
                    .wait(state)
                    .unwrap_or_else(|error| error.into_inner());
            }
        };
        let config = configs
            .entry(job.language)
            .or_insert_with(|| build_config(job.language));
        let spans = config
            .as_ref()
            .map(|config| highlight_spans(config, &job.text, &mut highlighter))
            .unwrap_or_default();
        let diagnostics = collect_diagnostics(job.language, &job.text);
        let snapshot = Arc::new(SyntaxSnapshot {
            language: job.language,
            spans,
            diagnostics,
        });
        {
            let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
            state.active.remove(&job.key);
            let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
            if cache.entries.insert(job.key.clone(), snapshot).is_none() {
                cache.order.push_back(job.key.clone());
            }
            while cache.order.len() > SYNTAX_CACHE_CAP {
                if let Some(oldest) = cache.order.pop_front()
                    && oldest != job.key
                {
                    cache.entries.remove(&oldest);
                }
            }
        }
        job.ctx.request_repaint();
    }
}

fn compute_snapshot(
    language: Language,
    text: &str,
    configs: &mut HashMap<Language, Option<HighlightConfiguration>>,
    highlighter: &mut Highlighter,
) -> Arc<SyntaxSnapshot> {
    let config = configs
        .entry(language)
        .or_insert_with(|| build_config(language));
    let spans = config
        .as_ref()
        .map(|config| highlight_spans(config, text, highlighter))
        .unwrap_or_default();
    let diagnostics = collect_diagnostics(language, text);
    Arc::new(SyntaxSnapshot {
        language,
        spans,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span_text<'a>(text: &'a str, span: &HighlightSpan) -> &'a str {
        &text[span.start..span.end]
    }

    #[test]
    fn detects_supported_languages_from_extensions() {
        assert_eq!(Language::from_path("src/main.rs"), Some(Language::Rust));
        assert_eq!(Language::from_path("data.JSON"), Some(Language::Json));
        assert_eq!(
            Language::from_path("web/app.mjs"),
            Some(Language::JavaScript)
        );
        assert_eq!(
            Language::from_path("web/app.jsx"),
            Some(Language::JavaScript)
        );
        assert_eq!(
            Language::from_path("scripts/run.py"),
            Some(Language::Python)
        );
        assert_eq!(Language::from_path("notes.md"), None);
        assert_eq!(Language::from_path("styles.css"), None);
    }

    #[test]
    fn rust_highlighting_covers_keywords_strings_and_numbers() {
        let source = "fn main() {\n    let count = 42;\n    let name = \"demo\";\n    println!(\"{}\", name);\n}\n";
        let snapshot = parse_syntax(Language::Rust, source);
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        assert!(!snapshot.spans.is_empty());
        let keyword = snapshot
            .spans
            .iter()
            .find(|span| span.class == SyntaxClass::Keyword && span_text(source, span) == "fn");
        assert!(keyword.is_some(), "expected `fn` keyword span");
        let string = snapshot.spans.iter().find(|span| {
            span.class == SyntaxClass::String && span_text(source, span).contains("demo")
        });
        assert!(string.is_some(), "expected string span");
        let number = snapshot.spans.iter().find(|span| {
            matches!(span.class, SyntaxClass::Number | SyntaxClass::Constant)
                && span_text(source, span) == "42"
        });
        assert!(number.is_some(), "expected number/constant span");
        for span in &snapshot.spans {
            assert!(span.start < span.end);
            assert!(span.end <= source.len());
            assert!(source.is_char_boundary(span.start));
            assert!(source.is_char_boundary(span.end));
        }
    }

    #[test]
    fn json_highlighting_marks_keys_as_properties() {
        let source = "{\"name\": \"value\", \"count\": 3, \"ok\": true}";
        let snapshot = parse_syntax(Language::Json, source);
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        let key = snapshot.spans.iter().find(|span| {
            span.class == SyntaxClass::Property && span_text(source, span).contains("name")
        });
        assert!(
            key.is_some(),
            "expected property span, got {:?}",
            snapshot.spans
        );
        assert!(snapshot.spans.iter().any(
            |span| span.class == SyntaxClass::String && span_text(source, span) == "\"value\""
        ));
        assert!(
            snapshot
                .spans
                .iter()
                .any(|span| span.class == SyntaxClass::Number && span_text(source, span) == "3")
        );
        assert!(
            snapshot.spans.iter().any(
                |span| span.class == SyntaxClass::Constant && span_text(source, span) == "true"
            )
        );
    }

    #[test]
    fn javascript_and_python_highlight_without_diagnostics() {
        let js =
            "function greet(name) {\n  const message = \"hi \" + name;\n  return message;\n}\n";
        let snapshot = parse_syntax(Language::JavaScript, js);
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        assert!(snapshot
            .spans
            .iter()
            .any(|span| span.class == SyntaxClass::Keyword && span_text(js, span) == "function"));
        assert!(
            snapshot
                .spans
                .iter()
                .any(|span| span.class == SyntaxClass::Function && span_text(js, span) == "greet")
        );
        assert!(snapshot
            .spans
            .iter()
            .any(|span| span.class == SyntaxClass::String && span_text(js, span).contains("hi")));

        let python = "def greet(name):\n    message = \"hi \" + name\n    return message\n";
        let snapshot = parse_syntax(Language::Python, python);
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot
                .spans
                .iter()
                .any(|span| span.class == SyntaxClass::Keyword && span_text(python, span) == "def")
        );
        assert!(
            snapshot
                .spans
                .iter()
                .any(|span| span.class == SyntaxClass::Function
                    && span_text(python, span) == "greet")
        );
    }

    #[test]
    fn rust_parse_errors_become_line_diagnostics() {
        let source = "fn main() {\n    let value = ;\n    println!(\"{value}\");\n}\n";
        let snapshot = parse_syntax(Language::Rust, source);
        assert!(!snapshot.diagnostics.is_empty());
        let error = &snapshot.diagnostics[0];
        assert_eq!(error.line, 2);
        assert!(error.col >= 1);
        assert!(error.end_line >= error.line);
        assert!(error.message.contains("Unexpected syntax") || error.message.contains("Missing"));
        assert!(error.line_label().starts_with("Ln 2, col "));
    }

    #[test]
    fn json_parse_errors_are_reported() {
        let snapshot = parse_syntax(Language::Json, "{\"name\": \n");
        assert!(!snapshot.diagnostics.is_empty());
        assert!(snapshot.diagnostics.iter().any(|diagnostic| {
            diagnostic.message.contains("Missing") || diagnostic.message.contains("Unexpected")
        }));
        let clean = parse_syntax(Language::Json, "{\"name\": \"ok\"}");
        assert!(clean.diagnostics.is_empty());
    }

    #[test]
    fn missing_tokens_are_reported_as_missing() {
        let snapshot = parse_syntax(Language::Rust, "fn main() { let x = 1 }\n");
        assert!(
            snapshot
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("Missing")),
            "{:?}",
            snapshot.diagnostics
        );
    }

    #[test]
    fn language_configs_map_queries_to_classes() {
        for language in [
            Language::Rust,
            Language::Json,
            Language::JavaScript,
            Language::Python,
        ] {
            assert!(build_config(language).is_some(), "{language:?}");
        }
    }

    #[test]
    fn invalid_utf8_boundaries_are_not_required_for_valid_sources() {
        let source = "// café\nlet π = \"héllo\";\n";
        let snapshot = parse_syntax(Language::Rust, source);
        for span in &snapshot.spans {
            assert!(source.is_char_boundary(span.start));
            assert!(source.is_char_boundary(span.end));
        }
    }
}
