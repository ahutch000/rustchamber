//! Inline review comments for the diff workbench and their composer formatting.

use eframe::egui::{Context, Id};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CommentSide {
    Old,
    #[default]
    New,
}

impl CommentSide {
    pub fn label(self) -> &'static str {
        match self {
            CommentSide::Old => "old",
            CommentSide::New => "new",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiffComment {
    pub id: u64,
    pub file: String,
    pub side: CommentSide,
    pub line: u32,
    /// Display text of the anchored line when the comment was written.
    pub snippet: String,
    pub text: String,
    pub created_at: f64,
}

#[derive(Clone, Debug, Default)]
pub struct CommentStore {
    pub next_id: u64,
    pub comments: Vec<DiffComment>,
}

impl CommentStore {
    pub fn add(
        &mut self,
        file: &str,
        side: CommentSide,
        line: u32,
        snippet: &str,
        text: &str,
        now: f64,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.comments.push(DiffComment {
            id,
            file: file.to_string(),
            side,
            line,
            snippet: clip_snippet(snippet),
            text: text.trim().to_string(),
            created_at: now,
        });
        id
    }

    pub fn update(&mut self, id: u64, text: &str) {
        if let Some(comment) = self.comments.iter_mut().find(|comment| comment.id == id) {
            comment.text = text.trim().to_string();
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.comments.retain(|comment| comment.id != id);
    }

    pub fn get(&self, id: u64) -> Option<&DiffComment> {
        self.comments.iter().find(|comment| comment.id == id)
    }

    pub fn count(&self) -> usize {
        self.comments.len()
    }

    pub fn count_for_file(&self, file: &str) -> usize {
        self.comments
            .iter()
            .filter(|comment| comment.file == file)
            .count()
    }

    pub fn for_file(&self, file: &str) -> Vec<DiffComment> {
        let mut comments = self
            .comments
            .iter()
            .filter(|comment| comment.file == file)
            .cloned()
            .collect::<Vec<_>>();
        sort_comments(&mut comments);
        comments
    }

    pub fn sorted(&self) -> Vec<DiffComment> {
        let mut comments = self.comments.clone();
        sort_comments(&mut comments);
        comments
    }
}

fn sort_comments(comments: &mut [DiffComment]) {
    comments.sort_by(|left, right| {
        (
            left.file.as_str(),
            left.side == CommentSide::New,
            left.line,
            left.id,
        )
            .cmp(&(
                right.file.as_str(),
                right.side == CommentSide::New,
                right.line,
                right.id,
            ))
    });
}

/// State for the single inline editor that can be open at a time.
#[derive(Clone, Debug, Default)]
pub struct CommentDraft {
    pub open: bool,
    pub editing_id: Option<u64>,
    pub file: String,
    pub side: CommentSide,
    pub line: u32,
    pub snippet: String,
    pub text: String,
    pub focus: bool,
}

impl CommentDraft {
    pub fn open_new(&mut self, file: &str, side: CommentSide, line: u32, snippet: &str) {
        *self = Self {
            open: true,
            editing_id: None,
            file: file.to_string(),
            side,
            line,
            snippet: clip_snippet(snippet),
            text: String::new(),
            focus: true,
        };
    }

    pub fn open_existing(&mut self, comment: &DiffComment) {
        *self = Self {
            open: true,
            editing_id: Some(comment.id),
            file: comment.file.clone(),
            side: comment.side,
            line: comment.line,
            snippet: comment.snippet.clone(),
            text: comment.text.clone(),
            focus: true,
        };
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    pub fn matches(&self, file: &str, side: CommentSide, line: u32) -> bool {
        self.open && self.file == file && self.side == side && self.line == line
    }
}

pub fn clip_snippet(text: &str) -> String {
    let cleaned = text.trim_end_matches('\r');
    let mut clipped = cleaned.chars().take(240).collect::<String>();
    if cleaned.chars().count() > 240 {
        clipped.push('…');
    }
    clipped
}

pub fn snippet_matches(comment: &DiffComment, current: Option<&str>) -> bool {
    current.is_some_and(|snippet| clip_snippet(snippet) == comment.snippet)
}

/// Breaks up backtick and tilde runs so user text cannot close a Markdown fence.
pub fn escape_fences(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = 0usize;
    let mut current = '\0';
    for ch in text.chars() {
        if ch == '`' || ch == '~' {
            if ch == current {
                run += 1;
            } else {
                current = ch;
                run = 1;
            }
            out.push(ch);
            if run >= 2 {
                out.push('\u{200b}');
            }
        } else {
            current = '\0';
            run = 0;
            out.push(ch);
        }
    }
    out
}

fn quoted_snippet(snippet: &str) -> String {
    let snippet = escape_fences(snippet);
    let mut out = String::new();
    for (index, line) in snippet.lines().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str("> ");
        out.push_str(line);
    }
    if out.is_empty() {
        out.push('>');
    }
    out
}

pub fn format_comment(comment: &DiffComment) -> String {
    let body = escape_fences(comment.text.trim());
    format!(
        "`{}:{}` ({})\n{}\n\n{}",
        comment.file,
        comment.line,
        comment.side.label(),
        quoted_snippet(&comment.snippet),
        body
    )
}

pub fn format_comments(comments: &[DiffComment]) -> String {
    let mut comments = comments.to_vec();
    sort_comments(&mut comments);
    let body = comments
        .iter()
        .map(format_comment)
        .collect::<Vec<_>>()
        .join("\n\n");
    format!("Review comments:\n\n{body}")
}

fn store_id(workspace: &str) -> Id {
    Id::unique(("diff-comments-store", workspace))
}

fn draft_id(workspace: &str) -> Id {
    Id::unique(("diff-comments-draft", workspace))
}

pub fn load_store(ctx: &Context, workspace: &str) -> CommentStore {
    ctx.data(|data| data.get_temp::<CommentStore>(store_id(workspace)))
        .unwrap_or_default()
}

pub fn save_store(ctx: &Context, workspace: &str, store: &CommentStore) {
    ctx.data_mut(|data| data.insert_temp(store_id(workspace), store.clone()));
}

pub fn load_draft(ctx: &Context, workspace: &str) -> CommentDraft {
    ctx.data(|data| data.get_temp::<CommentDraft>(draft_id(workspace)))
        .unwrap_or_default()
}

pub fn save_draft(ctx: &Context, workspace: &str, draft: &CommentDraft) {
    ctx.data_mut(|data| data.insert_temp(draft_id(workspace), draft.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: u64, file: &str, side: CommentSide, line: u32) -> DiffComment {
        DiffComment {
            id,
            file: file.into(),
            side,
            line,
            snippet: "let value = 1;".into(),
            text: "Please rename this.".into(),
            created_at: 10.0,
        }
    }

    #[test]
    fn store_adds_updates_removes_and_filters() {
        let mut store = CommentStore::default();
        let first = store.add(
            "src/a.rs",
            CommentSide::New,
            4,
            "one",
            "  first note  ",
            1.0,
        );
        let second = store.add("src/b.rs", CommentSide::Old, 9, "two", "second note", 2.0);
        assert_eq!(store.count(), 2);
        assert_eq!(store.count_for_file("src/a.rs"), 1);
        assert_eq!(store.get(first).unwrap().text, "first note");
        store.update(first, "edited");
        assert_eq!(store.get(first).unwrap().text, "edited");
        store.remove(second);
        assert_eq!(store.count(), 1);
        assert!(store.get(second).is_none());
    }

    #[test]
    fn formatted_comment_has_path_line_quote_and_comment() {
        let comment = sample(1, "src/lib.rs", CommentSide::New, 12);
        let text = format_comment(&comment);
        assert!(text.starts_with("`src/lib.rs:12` (new)\n> let value = 1;\n\nPlease rename this."));
        let many = format_comments(&[
            sample(2, "src/z.rs", CommentSide::Old, 3),
            sample(1, "src/a.rs", CommentSide::New, 12),
        ]);
        assert!(many.starts_with("Review comments:\n\n`src/a.rs:12` (new)"));
        assert!(many.find("src/a.rs").unwrap() < many.find("src/z.rs").unwrap());
    }

    #[test]
    fn fences_are_escaped_in_snippets_and_comments() {
        let mut comment = sample(1, "doc.md", CommentSide::New, 1);
        comment.snippet = "```rust".into();
        comment.text = "Close it with ``` then ~~~".into();
        let text = format_comment(&comment);
        assert!(!text.contains("```"));
        assert!(!text.contains("~~~"));
        assert!(text.contains("``\u{200b}`"));
        assert!(text.contains("~~\u{200b}~"));
    }

    #[test]
    fn stale_detection_compares_the_anchored_snippet() {
        let comment = sample(1, "src/lib.rs", CommentSide::New, 12);
        assert!(snippet_matches(&comment, Some("let value = 1;")));
        assert!(!snippet_matches(&comment, Some("let value = 2;")));
        assert!(!snippet_matches(&comment, None));
    }

    #[test]
    fn draft_open_new_and_edit_switch_cleanly() {
        let mut draft = CommentDraft::default();
        draft.open_new("a.rs", CommentSide::Old, 3, "old line");
        assert!(draft.open && draft.focus && draft.editing_id.is_none());
        assert!(draft.matches("a.rs", CommentSide::Old, 3));
        let comment = sample(7, "a.rs", CommentSide::Old, 3);
        draft.open_existing(&comment);
        assert_eq!(draft.editing_id, Some(7));
        assert_eq!(draft.text, "Please rename this.");
        draft.close();
        assert!(!draft.open);
    }
}
