//! Lightweight line tokenizer for syntax-aware diff rendering.
//!
//! It is deliberately small: no parser, no tree-sitter. State that matters
//! across lines (block comments, Python triple strings, JS template literals,
//! Rust raw strings) is carried in `TokenizerState` so hunks color correctly.
//! Spans are byte ranges into the displayed line text.

use eframe::egui::Color32;

use crate::theme::Palette;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Plain,
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Go,
    C,
    Cpp,
    Java,
    Json,
    Toml,
    Yaml,
    Shell,
    Html,
    Css,
    Sql,
    Ruby,
    Php,
    Swift,
    Kotlin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxKind {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Function,
    Property,
    Operator,
    Punctuation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxSpan {
    pub start: usize,
    pub end: usize,
    pub kind: SyntaxKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenizerState {
    block_comment_depth: u8,
    html_comment: bool,
    triple_quote: Option<char>,
    template: bool,
    raw_hashes: Option<u8>,
}

impl TokenizerState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

pub fn language_for_path(path: &str) -> Language {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let extension = name
        .rsplit_once('.')
        .map(|(_, value)| value.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "rs" => Language::Rust,
        "py" | "pyi" | "pyw" => Language::Python,
        "js" | "jsx" | "mjs" | "cjs" => Language::JavaScript,
        "ts" | "tsx" | "mts" | "cts" => Language::TypeScript,
        "go" => Language::Go,
        "c" | "h" => Language::C,
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" => Language::Cpp,
        "java" => Language::Java,
        "json" | "jsonc" => Language::Json,
        "toml" => Language::Toml,
        "yaml" | "yml" => Language::Yaml,
        "sh" | "bash" | "zsh" | "fish" => Language::Shell,
        "html" | "htm" | "xml" | "svg" | "vue" | "svelte" => Language::Html,
        "css" | "scss" | "less" => Language::Css,
        "sql" => Language::Sql,
        "rb" => Language::Ruby,
        "php" => Language::Php,
        "swift" => Language::Swift,
        "kt" | "kts" => Language::Kotlin,
        _ => Language::Plain,
    }
}

/// Colour for a syntax token, derived from palette tokens so it follows the
/// active theme.
pub fn syntax_color(kind: SyntaxKind, palette: &Palette) -> Color32 {
    match kind {
        SyntaxKind::Plain => palette.body,
        SyntaxKind::Keyword => palette.purple,
        SyntaxKind::String => palette.green,
        SyntaxKind::Comment => palette.fg_faint,
        SyntaxKind::Number => palette.coral,
        SyntaxKind::Type => palette.blue,
        SyntaxKind::Function => palette.primary_text,
        SyntaxKind::Property => palette.info_text,
        SyntaxKind::Operator | SyntaxKind::Punctuation => palette.fg_muted,
    }
}

fn is_c_like(language: Language) -> bool {
    matches!(
        language,
        Language::Rust
            | Language::JavaScript
            | Language::TypeScript
            | Language::Go
            | Language::C
            | Language::Cpp
            | Language::Java
            | Language::Css
            | Language::Php
            | Language::Swift
            | Language::Kotlin
    )
}

fn hash_comments(language: Language) -> bool {
    matches!(
        language,
        Language::Python
            | Language::Shell
            | Language::Yaml
            | Language::Toml
            | Language::Ruby
            | Language::Php
    )
}

fn slash_comments(language: Language) -> bool {
    is_c_like(language) && language != Language::Css
}

fn is_keyword(language: Language, word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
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
                | "try"
                | "while"
                | "with"
                | "yield"
                | "match"
                | "case"
                | "self"
        ),
        Language::JavaScript | Language::TypeScript => matches!(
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
                | "enum"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "get"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "let"
                | "new"
                | "null"
                | "of"
                | "return"
                | "set"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "type"
                | "typeof"
                | "undefined"
                | "var"
                | "void"
                | "while"
                | "with"
                | "yield"
                | "as"
                | "declare"
                | "keyof"
                | "namespace"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "abstract"
                | "satisfies"
        ),
        Language::Go => matches!(
            word,
            "break"
                | "case"
                | "chan"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "else"
                | "fallthrough"
                | "false"
                | "for"
                | "func"
                | "go"
                | "goto"
                | "if"
                | "import"
                | "interface"
                | "map"
                | "nil"
                | "package"
                | "range"
                | "return"
                | "select"
                | "struct"
                | "switch"
                | "true"
                | "type"
                | "var"
        ),
        Language::C | Language::Cpp => matches!(
            word,
            "auto"
                | "bool"
                | "break"
                | "case"
                | "catch"
                | "char"
                | "class"
                | "const"
                | "constexpr"
                | "continue"
                | "default"
                | "delete"
                | "do"
                | "double"
                | "else"
                | "enum"
                | "explicit"
                | "extern"
                | "false"
                | "float"
                | "for"
                | "friend"
                | "goto"
                | "if"
                | "inline"
                | "int"
                | "long"
                | "mutable"
                | "namespace"
                | "new"
                | "noexcept"
                | "nullptr"
                | "operator"
                | "private"
                | "protected"
                | "public"
                | "register"
                | "return"
                | "short"
                | "signed"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "template"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "typedef"
                | "typename"
                | "union"
                | "unsigned"
                | "using"
                | "virtual"
                | "void"
                | "volatile"
                | "while"
                | "override"
                | "final"
                | "concept"
                | "requires"
                | "co_await"
                | "co_return"
                | "co_yield"
        ),
        Language::Java | Language::Kotlin | Language::Swift => matches!(
            word,
            "abstract"
                | "as"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "companion"
                | "const"
                | "continue"
                | "data"
                | "default"
                | "do"
                | "else"
                | "enum"
                | "extends"
                | "false"
                | "final"
                | "finally"
                | "for"
                | "fun"
                | "func"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "interface"
                | "internal"
                | "is"
                | "let"
                | "nil"
                | "null"
                | "object"
                | "open"
                | "override"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "sealed"
                | "static"
                | "struct"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "throws"
                | "true"
                | "try"
                | "val"
                | "var"
                | "void"
                | "when"
                | "while"
                | "extension"
                | "guard"
                | "protocol"
                | "self"
                | "Self"
        ),
        Language::Json | Language::Toml => {
            matches!(word, "true" | "false" | "null")
        }
        Language::Yaml => matches!(word, "true" | "false" | "null" | "yes" | "no"),
        Language::Shell => matches!(
            word,
            "if" | "then"
                | "elif"
                | "else"
                | "fi"
                | "for"
                | "while"
                | "until"
                | "do"
                | "done"
                | "case"
                | "esac"
                | "in"
                | "function"
                | "local"
                | "export"
                | "readonly"
                | "return"
                | "exit"
                | "set"
                | "unset"
                | "source"
        ),
        Language::Sql => matches!(
            lower.as_str(),
            "select"
                | "from"
                | "where"
                | "insert"
                | "into"
                | "values"
                | "update"
                | "set"
                | "delete"
                | "create"
                | "table"
                | "index"
                | "view"
                | "drop"
                | "alter"
                | "join"
                | "left"
                | "right"
                | "inner"
                | "outer"
                | "on"
                | "group"
                | "by"
                | "order"
                | "asc"
                | "desc"
                | "limit"
                | "offset"
                | "as"
                | "and"
                | "or"
                | "not"
                | "null"
                | "is"
                | "in"
                | "exists"
                | "case"
                | "when"
                | "then"
                | "else"
                | "end"
                | "union"
                | "distinct"
                | "having"
                | "primary"
                | "key"
                | "foreign"
                | "references"
        ),
        Language::Ruby => matches!(
            word,
            "BEGIN"
                | "END"
                | "alias"
                | "and"
                | "begin"
                | "break"
                | "case"
                | "class"
                | "def"
                | "defined?"
                | "do"
                | "else"
                | "elsif"
                | "end"
                | "ensure"
                | "false"
                | "for"
                | "if"
                | "in"
                | "module"
                | "next"
                | "nil"
                | "not"
                | "or"
                | "redo"
                | "rescue"
                | "retry"
                | "return"
                | "self"
                | "super"
                | "then"
                | "true"
                | "undef"
                | "unless"
                | "until"
                | "when"
                | "while"
                | "yield"
                | "require"
                | "attr_reader"
        ),
        Language::Php => matches!(
            lower.as_str(),
            "abstract"
                | "and"
                | "array"
                | "as"
                | "break"
                | "callable"
                | "case"
                | "catch"
                | "class"
                | "clone"
                | "const"
                | "continue"
                | "declare"
                | "default"
                | "do"
                | "echo"
                | "else"
                | "elseif"
                | "empty"
                | "enddeclare"
                | "endfor"
                | "endforeach"
                | "endif"
                | "endswitch"
                | "endwhile"
                | "enum"
                | "extends"
                | "false"
                | "final"
                | "finally"
                | "fn"
                | "for"
                | "foreach"
                | "function"
                | "global"
                | "goto"
                | "if"
                | "implements"
                | "include"
                | "instanceof"
                | "interface"
                | "isset"
                | "list"
                | "match"
                | "namespace"
                | "new"
                | "null"
                | "or"
                | "print"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "require"
                | "return"
                | "static"
                | "switch"
                | "throw"
                | "trait"
                | "true"
                | "try"
                | "unset"
                | "use"
                | "var"
                | "while"
                | "xor"
                | "yield"
        ),
        Language::Html | Language::Css | Language::Plain => false,
    }
}

fn is_primitive(word: &str) -> bool {
    matches!(
        word,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "bool"
            | "char"
            | "str"
            | "String"
            | "Vec"
            | "Option"
            | "Result"
            | "int"
            | "float"
            | "string"
            | "number"
            | "boolean"
            | "any"
            | "unknown"
            | "never"
    )
}

fn is_operator(ch: char) -> bool {
    matches!(
        ch,
        '+' | '-' | '*' | '/' | '%' | '=' | '!' | '<' | '>' | '&' | '|' | '^' | '~' | '?' | ':'
    )
}

fn is_punctuation(ch: char) -> bool {
    matches!(ch, '(' | ')' | '{' | '}' | '[' | ']' | ',' | ';' | '.')
}

fn char_at(chars: &[(usize, char)], index: usize) -> Option<char> {
    chars.get(index).map(|(_, ch)| *ch)
}

fn starts_with(chars: &[(usize, char)], index: usize, pattern: &str) -> bool {
    pattern
        .chars()
        .enumerate()
        .all(|(offset, expected)| char_at(chars, index + offset) == Some(expected))
}

fn byte_at(chars: &[(usize, char)], index: usize, len: usize) -> usize {
    chars.get(index).map(|(byte, _)| *byte).unwrap_or(len)
}

fn push_span(spans: &mut Vec<SyntaxSpan>, kind: SyntaxKind, start: usize, end: usize) {
    if end <= start {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.kind == kind
        && last.end == start
    {
        last.end = end;
        return;
    }
    spans.push(SyntaxSpan { start, end, kind });
}

fn fill_plain(line: &str, spans: &mut Vec<SyntaxSpan>) {
    let mut out = Vec::with_capacity(spans.len() + 2);
    let mut cursor = 0;
    for span in spans.drain(..) {
        if span.start > cursor {
            out.push(SyntaxSpan {
                start: cursor,
                end: span.start,
                kind: SyntaxKind::Plain,
            });
        }
        let end = span.end;
        out.push(span);
        cursor = cursor.max(end);
    }
    if cursor < line.len() {
        out.push(SyntaxSpan {
            start: cursor,
            end: line.len(),
            kind: SyntaxKind::Plain,
        });
    }
    *spans = out;
}

fn scan_quoted(chars: &[(usize, char)], mut index: usize, quote: char) -> (usize, bool) {
    let mut i = index + 1;
    while i < chars.len() {
        let ch = chars[i].1;
        if ch == '\\' {
            i += 2;
            continue;
        }
        if ch == quote {
            i += 1;
            index = i;
            return (index, true);
        }
        i += 1;
    }
    (chars.len(), false)
}

fn scan_until_triple(chars: &[(usize, char)], mut i: usize, quote: char) -> (usize, bool) {
    while i < chars.len() {
        let ch = chars[i].1;
        if ch == '\\' {
            i += 2;
            continue;
        }
        if ch == quote
            && char_at(chars, i + 1) == Some(quote)
            && char_at(chars, i + 2) == Some(quote)
        {
            return (i + 3, true);
        }
        i += 1;
    }
    (chars.len(), false)
}

pub fn tokenize_line(
    line: &str,
    language: Language,
    state: &mut TokenizerState,
) -> Vec<SyntaxSpan> {
    if line.is_empty() {
        return Vec::new();
    }
    if language == Language::Plain {
        return vec![SyntaxSpan {
            start: 0,
            end: line.len(),
            kind: SyntaxKind::Plain,
        }];
    }
    let chars = line.char_indices().collect::<Vec<_>>();
    let len = line.len();
    let count = chars.len();
    let mut spans: Vec<SyntaxSpan> = Vec::new();
    let mut i = 0usize;

    while i < count {
        if state.block_comment_depth > 0 {
            let start = byte_at(&chars, i, len);
            let nested = language == Language::Rust;
            let mut closed = false;
            while i < count {
                if char_at(&chars, i) == Some('*') && char_at(&chars, i + 1) == Some('/') {
                    state.block_comment_depth = state.block_comment_depth.saturating_sub(1);
                    i += 2;
                    if state.block_comment_depth == 0 {
                        closed = true;
                        break;
                    }
                    continue;
                }
                if nested && char_at(&chars, i) == Some('/') && char_at(&chars, i + 1) == Some('*')
                {
                    state.block_comment_depth = state.block_comment_depth.saturating_add(1);
                    i += 2;
                    continue;
                }
                i += 1;
            }
            push_span(
                &mut spans,
                SyntaxKind::Comment,
                start,
                byte_at(&chars, i, len),
            );
            let _ = closed;
            continue;
        }
        if state.html_comment {
            let start = byte_at(&chars, i, len);
            let mut closed = false;
            while i < count {
                if char_at(&chars, i) == Some('-')
                    && char_at(&chars, i + 1) == Some('-')
                    && char_at(&chars, i + 2) == Some('>')
                {
                    i += 3;
                    closed = true;
                    break;
                }
                i += 1;
            }
            push_span(
                &mut spans,
                SyntaxKind::Comment,
                start,
                byte_at(&chars, i, len),
            );
            if closed {
                state.html_comment = false;
            }
            continue;
        }
        if let Some(quote) = state.triple_quote {
            let start = byte_at(&chars, i, len);
            let (next, closed) = scan_until_triple(&chars, i, quote);
            i = next;
            push_span(
                &mut spans,
                SyntaxKind::String,
                start,
                byte_at(&chars, i, len),
            );
            if closed {
                state.triple_quote = None;
            }
            continue;
        }
        if state.template {
            let start = byte_at(&chars, i, len);
            let mut closed = false;
            while i < count {
                let ch = chars[i].1;
                if ch == '\\' {
                    i += 2;
                    continue;
                }
                if ch == '`' {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            push_span(
                &mut spans,
                SyntaxKind::String,
                start,
                byte_at(&chars, i, len),
            );
            if closed {
                state.template = false;
            }
            continue;
        }
        if let Some(hashes) = state.raw_hashes {
            let start = byte_at(&chars, i, len);
            let mut closed = false;
            while i < count {
                if chars[i].1 == '"' {
                    let mut ok = true;
                    for offset in 1..=hashes as usize {
                        if char_at(&chars, i + offset) != Some('#') {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        i += 1 + hashes as usize;
                        closed = true;
                        break;
                    }
                }
                i += 1;
            }
            push_span(
                &mut spans,
                SyntaxKind::String,
                start,
                byte_at(&chars, i, len),
            );
            if closed {
                state.raw_hashes = None;
            }
            continue;
        }

        let ch = chars[i].1;
        let start = byte_at(&chars, i, len);

        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if language == Language::Html && starts_with(&chars, i, "<!--") {
            i += 4;
            let mut closed = false;
            while i < count {
                if char_at(&chars, i) == Some('-')
                    && char_at(&chars, i + 1) == Some('-')
                    && char_at(&chars, i + 2) == Some('>')
                {
                    i += 3;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                state.html_comment = true;
            }
            push_span(
                &mut spans,
                SyntaxKind::Comment,
                start,
                byte_at(&chars, i, len),
            );
            continue;
        }
        if hash_comments(language) && ch == '#' {
            push_span(&mut spans, SyntaxKind::Comment, start, len);
            break;
        }
        if slash_comments(language) && starts_with(&chars, i, "//") {
            push_span(&mut spans, SyntaxKind::Comment, start, len);
            break;
        }
        if language == Language::Sql && starts_with(&chars, i, "--") {
            push_span(&mut spans, SyntaxKind::Comment, start, len);
            break;
        }
        if is_c_like(language) && starts_with(&chars, i, "/*") {
            let nested = language == Language::Rust;
            state.block_comment_depth = 1;
            i += 2;
            while i < count {
                if char_at(&chars, i) == Some('*') && char_at(&chars, i + 1) == Some('/') {
                    state.block_comment_depth -= 1;
                    i += 2;
                    if state.block_comment_depth == 0 {
                        break;
                    }
                    continue;
                }
                if nested && char_at(&chars, i) == Some('/') && char_at(&chars, i + 1) == Some('*')
                {
                    state.block_comment_depth += 1;
                    i += 2;
                    continue;
                }
                i += 1;
            }
            push_span(
                &mut spans,
                SyntaxKind::Comment,
                start,
                byte_at(&chars, i, len),
            );
            continue;
        }
        if language == Language::Python
            && (starts_with(&chars, i, "\"\"\"") || starts_with(&chars, i, "'''"))
        {
            let quote = ch;
            let (next, closed) = scan_until_triple(&chars, i + 3, quote);
            i = next;
            if !closed {
                state.triple_quote = Some(quote);
            }
            push_span(
                &mut spans,
                SyntaxKind::String,
                start,
                byte_at(&chars, i, len),
            );
            continue;
        }
        if matches!(language, Language::JavaScript | Language::TypeScript) && ch == '`' {
            let mut closed = false;
            i += 1;
            while i < count {
                let current = chars[i].1;
                if current == '\\' {
                    i += 2;
                    continue;
                }
                if current == '`' {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                state.template = true;
            }
            push_span(
                &mut spans,
                SyntaxKind::String,
                start,
                byte_at(&chars, i, len),
            );
            continue;
        }
        if language == Language::Rust
            && ch == 'r'
            && (char_at(&chars, i + 1) == Some('"') || char_at(&chars, i + 1) == Some('#'))
        {
            let mut hashes = 0usize;
            let mut cursor = i + 1;
            while char_at(&chars, cursor) == Some('#') {
                hashes += 1;
                cursor += 1;
            }
            if char_at(&chars, cursor) == Some('"') {
                let mut closed = false;
                cursor += 1;
                while cursor < count {
                    if chars[cursor].1 == '"' {
                        let mut ok = true;
                        for offset in 1..=hashes {
                            if char_at(&chars, cursor + offset) != Some('#') {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            cursor += 1 + hashes;
                            closed = true;
                            break;
                        }
                    }
                    cursor += 1;
                }
                i = cursor;
                if !closed {
                    state.raw_hashes = Some(hashes.min(255) as u8);
                }
                push_span(
                    &mut spans,
                    SyntaxKind::String,
                    start,
                    byte_at(&chars, i, len),
                );
                continue;
            }
        }
        if ch == '"' || (ch == '\'' && language != Language::Rust) {
            let (next, closed) = scan_quoted(&chars, i, ch);
            i = next;
            if !closed
                && ch == '\''
                && matches!(
                    language,
                    Language::JavaScript | Language::TypeScript | Language::Shell
                )
            {
                // Unterminated quotes can be apostrophes in prose; keep them plain.
                i = next;
            } else {
                push_span(
                    &mut spans,
                    SyntaxKind::String,
                    start,
                    byte_at(&chars, i, len),
                );
                continue;
            }
        }
        if ch == '\'' && language == Language::Rust {
            // Char literal: `'x'`, `'\n'`, `'\u{1F600}'`; otherwise a lifetime.
            if char_at(&chars, i + 1) == Some('\\') {
                let mut cursor = i + 2;
                while cursor < count && cursor < i + 14 {
                    if chars[cursor].1 == '\'' {
                        cursor += 1;
                        break;
                    }
                    cursor += 1;
                }
                if cursor <= count && cursor > i + 2 && char_at(&chars, cursor - 1) == Some('\'') {
                    i = cursor;
                    push_span(
                        &mut spans,
                        SyntaxKind::String,
                        start,
                        byte_at(&chars, i, len),
                    );
                    continue;
                }
            } else if char_at(&chars, i + 2) == Some('\'')
                && char_at(&chars, i + 1).is_some_and(|c| !c.is_whitespace())
            {
                i += 3;
                push_span(
                    &mut spans,
                    SyntaxKind::String,
                    start,
                    byte_at(&chars, i, len),
                );
                continue;
            }
        }
        if ch.is_ascii_digit() {
            let mut cursor = i + 1;
            while cursor < count {
                let current = chars[cursor].1;
                if current.is_ascii_alphanumeric() || current == '_' {
                    cursor += 1;
                } else if current == '.' {
                    if char_at(&chars, cursor + 1) == Some('.') {
                        break;
                    }
                    cursor += 1;
                } else {
                    break;
                }
            }
            i = cursor;
            push_span(
                &mut spans,
                SyntaxKind::Number,
                start,
                byte_at(&chars, i, len),
            );
            continue;
        }
        if ch.is_alphabetic() || ch == '_' || (language == Language::Shell && ch == '$') {
            let mut cursor = i + 1;
            while cursor < count {
                let current = chars[cursor].1;
                if current.is_alphanumeric()
                    || current == '_'
                    || (language == Language::Shell && current == '$')
                {
                    cursor += 1;
                } else {
                    break;
                }
            }
            let word = &line[start..byte_at(&chars, cursor, len)];
            let mut look = cursor;
            while look < count && chars[look].1 == ' ' {
                look += 1;
            }
            let mut previous = i;
            while previous > 0 && chars[previous - 1].1 == ' ' {
                previous -= 1;
            }
            let followed_by_call = char_at(&chars, look) == Some('(');
            let after_dot = previous > 0 && chars[previous - 1].1 == '.';
            let declared = line[..start]
                .trim_end()
                .rsplit(|character: char| !character.is_alphanumeric() && character != '_')
                .next()
                .is_some_and(|keyword| {
                    matches!(keyword, "fn" | "def" | "function" | "func" | "fun")
                });
            let kind = if is_keyword(language, word) {
                SyntaxKind::Keyword
            } else if declared || followed_by_call {
                SyntaxKind::Function
            } else if after_dot {
                SyntaxKind::Property
            } else if ch.is_uppercase() || is_primitive(word) {
                SyntaxKind::Type
            } else {
                SyntaxKind::Plain
            };
            if kind != SyntaxKind::Plain {
                push_span(&mut spans, kind, start, byte_at(&chars, cursor, len));
            }
            i = cursor;
            continue;
        }
        if is_operator(ch) {
            let mut cursor = i + 1;
            while cursor < count && is_operator(chars[cursor].1) {
                cursor += 1;
            }
            i = cursor;
            push_span(
                &mut spans,
                SyntaxKind::Operator,
                start,
                byte_at(&chars, i, len),
            );
            continue;
        }
        if is_punctuation(ch) {
            i += 1;
            push_span(
                &mut spans,
                SyntaxKind::Punctuation,
                start,
                byte_at(&chars, i, len),
            );
            continue;
        }
        i += 1;
    }
    fill_plain(line, &mut spans);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(
        line: &str,
        language: Language,
        state: &mut TokenizerState,
    ) -> Vec<(SyntaxKind, String)> {
        tokenize_line(line, language, state)
            .into_iter()
            .map(|span| (span.kind, line[span.start..span.end].to_string()))
            .collect()
    }

    fn has(tokens: &[(SyntaxKind, String)], kind: SyntaxKind, text: &str) -> bool {
        tokens
            .iter()
            .any(|(token_kind, token)| *token_kind == kind && token == text)
    }

    #[test]
    fn language_detection_matches_extensions() {
        assert_eq!(language_for_path("src/lib.rs"), Language::Rust);
        assert_eq!(language_for_path("scripts/run.PY"), Language::Python);
        assert_eq!(language_for_path("web/app.tsx"), Language::TypeScript);
        assert_eq!(language_for_path("Cargo.toml"), Language::Toml);
        assert_eq!(language_for_path("Makefile"), Language::Plain);
        assert_eq!(language_for_path("notes.ipynb"), Language::Plain);
    }

    #[test]
    fn spans_cover_the_line_and_classify_rust_tokens() {
        let line = "let x: i32 = 42; // answer";
        let spans = tokenize_line(line, Language::Rust, &mut TokenizerState::default());
        assert_eq!(spans.first().map(|span| span.start), Some(0));
        assert_eq!(spans.last().map(|span| span.end), Some(line.len()));
        for windows in spans.windows(2) {
            assert_eq!(windows[0].end, windows[1].start);
        }
        let tokens = kinds(line, Language::Rust, &mut TokenizerState::default());
        assert!(has(&tokens, SyntaxKind::Keyword, "let"));
        assert!(has(&tokens, SyntaxKind::Type, "i32"));
        assert!(has(&tokens, SyntaxKind::Number, "42"));
        assert!(has(&tokens, SyntaxKind::Comment, "// answer"));
    }

    #[test]
    fn block_comments_and_strings_carry_state_across_lines() {
        let mut state = TokenizerState::default();
        let first = kinds("let a = 1; /* start", Language::Rust, &mut state);
        assert!(has(&first, SyntaxKind::Comment, "/* start"));
        let second = kinds("still comment", Language::Rust, &mut state);
        assert_eq!(
            second,
            vec![(SyntaxKind::Comment, "still comment".to_string())]
        );
        let third = kinds("end */ let b = \"hi\";", Language::Rust, &mut state);
        assert!(has(&third, SyntaxKind::Comment, "end */"));
        assert!(has(&third, SyntaxKind::Keyword, "let"));
        assert!(has(&third, SyntaxKind::String, "\"hi\""));
        assert_eq!(state, TokenizerState::default());
    }

    #[test]
    fn python_triple_strings_and_js_templates_span_lines() {
        let mut state = TokenizerState::default();
        let first = kinds("doc = \"\"\"first", Language::Python, &mut state);
        assert!(has(&first, SyntaxKind::String, "\"\"\"first"));
        let second = kinds("second", Language::Python, &mut state);
        assert_eq!(second, vec![(SyntaxKind::String, "second".to_string())]);
        let third = kinds("end\"\"\"", Language::Python, &mut state);
        assert_eq!(third, vec![(SyntaxKind::String, "end\"\"\"".to_string())]);

        let mut state = TokenizerState::default();
        let first = kinds("const a = `hello", Language::TypeScript, &mut state);
        assert!(has(&first, SyntaxKind::Keyword, "const"));
        assert!(has(&first, SyntaxKind::String, "`hello"));
        let second = kinds("world`;", Language::TypeScript, &mut state);
        assert!(has(&second, SyntaxKind::String, "world`"));
        assert!(has(&second, SyntaxKind::Punctuation, ";"));
    }

    #[test]
    fn rust_lifetimes_are_not_char_literals_and_raw_strings_work() {
        let tokens = kinds(
            "fn f<'a>(s: &'a str) -> &'a str { s }",
            Language::Rust,
            &mut TokenizerState::default(),
        );
        assert!(has(&tokens, SyntaxKind::Function, "f"));
        assert!(has(&tokens, SyntaxKind::Keyword, "fn"));
        assert!(!tokens.iter().any(|(kind, _)| *kind == SyntaxKind::String));
        let mut state = TokenizerState::default();
        let tokens = kinds("let s = r#\"raw", Language::Rust, &mut state);
        assert!(has(&tokens, SyntaxKind::String, "r#\"raw"));
        assert!(state.raw_hashes.is_some());
        let tokens = kinds("end\"#;", Language::Rust, &mut state);
        assert!(has(&tokens, SyntaxKind::String, "end\"#"));
        assert!(state.raw_hashes.is_none());
        let tokens = kinds(
            "let c = 'x'; let d = '\\n';",
            Language::Rust,
            &mut TokenizerState::default(),
        );
        assert!(has(&tokens, SyntaxKind::String, "'x'"));
        assert!(has(&tokens, SyntaxKind::String, "'\\n'"));
    }

    #[test]
    fn comments_numbers_and_calls_cover_multiple_languages() {
        let tokens = kinds(
            "# note: value = 3.14",
            Language::Python,
            &mut TokenizerState::default(),
        );
        assert!(has(&tokens, SyntaxKind::Comment, "# note: value = 3.14"));
        let tokens = kinds(
            "value = obj.method(42)",
            Language::JavaScript,
            &mut TokenizerState::default(),
        );
        assert!(has(&tokens, SyntaxKind::Function, "method"));
        assert!(has(&tokens, SyntaxKind::Number, "42"));
        let tokens = kinds(
            "SELECT name FROM users -- all",
            Language::Sql,
            &mut TokenizerState::default(),
        );
        assert!(has(&tokens, SyntaxKind::Keyword, "SELECT"));
        assert!(has(&tokens, SyntaxKind::Keyword, "FROM"));
        assert!(has(&tokens, SyntaxKind::Comment, "-- all"));
        let tokens = kinds(
            "<div class=\"x\">",
            Language::Html,
            &mut TokenizerState::default(),
        );
        assert!(has(&tokens, SyntaxKind::String, "\"x\""));
        assert!(has(&tokens, SyntaxKind::Operator, "<"));
    }

    #[test]
    fn plain_language_keeps_the_whole_line_plain() {
        let spans = tokenize_line(
            "fn not_highlighted() {}",
            Language::Plain,
            &mut TokenizerState::default(),
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].kind, SyntaxKind::Plain);
        assert!(tokenize_line("", Language::Rust, &mut TokenizerState::default()).is_empty());
    }
}
