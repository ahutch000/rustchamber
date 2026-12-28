//! Selection snapshots for viewer context attachments.
//!
//! Viewers own the interaction state; this module owns the serializable
//! snapshot (`ViewerSelection`), its provenance strings, and the CSV/Markdown
//! text that is attached to chat or copied to the clipboard.

use serde::{Deserialize, Serialize};

/// Hard cap for formatted selection text (tables and passages).
pub const SELECTION_TEXT_CAP: usize = 48 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ViewerSelection {
    Table(TableSelection),
    Passages(PassageSelection),
}

impl ViewerSelection {
    pub fn text(&self) -> &str {
        match self {
            ViewerSelection::Table(selection) => &selection.text,
            ViewerSelection::Passages(selection) => &selection.text,
        }
    }

    pub fn attachment_name(&self) -> String {
        match self {
            ViewerSelection::Table(selection) => table_attachment_name(selection),
            ViewerSelection::Passages(selection) => {
                format!("{} {}.md", file_name(&selection.path), selection.range)
            }
        }
    }

    pub fn attachment_description(&self) -> String {
        match self {
            ViewerSelection::Table(selection) => table_provenance(selection),
            ViewerSelection::Passages(selection) => passage_provenance(selection),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableSelection {
    /// Stable viewer source key: `sqlite`, `parquet`, or `spreadsheet`.
    pub source: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// 1-based first selected row within the preview page.
    pub row_start: usize,
    /// 1-based last selected row within the preview page.
    pub row_end: usize,
    /// 0-based inclusive `[start, end]` column indexes.
    pub column_range: [usize; 2],
    pub preview_rows: usize,
    pub preview_cap: usize,
    /// Optional view note such as an active filter or sort on a table viewer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 0-based sheet row where the preview grid starts (non-zero for sheets
    /// whose used range begins below row 1). Omitted from JSON when zero.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub row_offset: usize,
    /// 0-based sheet column where the preview grid starts. Omitted from JSON
    /// when zero.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub col_offset: usize,
    /// Short human label such as `rows 3–7` or `Sheet1!A1:C4`.
    pub range: String,
    pub text: String,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassageSelection {
    /// Stable viewer source key: `docx`, `pptx`, or `notebook`.
    pub source: String,
    pub path: String,
    pub range: String,
    pub blocks: Vec<PassageBlock>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PassageBlock {
    pub label: String,
    pub text: String,
}

/// 0-based inclusive cell rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellBounds {
    pub row_start: usize,
    pub row_end: usize,
    pub col_start: usize,
    pub col_end: usize,
}

impl CellBounds {
    pub fn from_points(a: (usize, usize), b: (usize, usize)) -> Self {
        Self {
            row_start: a.0.min(b.0),
            row_end: a.0.max(b.0),
            col_start: a.1.min(b.1),
            col_end: a.1.max(b.1),
        }
    }

    pub fn contains(&self, row: usize, column: usize) -> bool {
        row >= self.row_start
            && row <= self.row_end
            && column >= self.col_start
            && column <= self.col_end
    }

    pub fn rows(&self) -> usize {
        self.row_end - self.row_start + 1
    }

    pub fn cols(&self) -> usize {
        self.col_end - self.col_start + 1
    }
}

/// Provenance for one table page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableMeta<'a> {
    pub source: &'a str,
    pub path: &'a str,
    pub table: Option<&'a str>,
    pub sheet: Option<&'a str>,
    pub preview_cap: usize,
    /// 0-based row where the preview grid starts in the source sheet. Only
    /// used by spreadsheets; keep zero for SQLite and Parquet.
    pub row_offset: usize,
    /// 0-based column where the preview grid starts in the source sheet.
    pub col_offset: usize,
    /// Optional view note (filter/sort) appended to provenance.
    pub note: Option<&'a str>,
}

pub fn source_label(source: &str) -> &str {
    match source {
        "sqlite" => "SQLite",
        "parquet" => "Parquet",
        "spreadsheet" => "Spreadsheet",
        "csv" => "CSV",
        "docx" => "Word document",
        "pptx" => "PowerPoint",
        "notebook" => "Jupyter notebook",
        other => other,
    }
}

pub fn column_label(index: usize) -> String {
    let mut value = index + 1;
    let mut label = String::new();
    while value > 0 {
        let remainder = (value - 1) % 26;
        label.insert(0, (b'A' + remainder as u8) as char);
        value = (value - 1) / 26;
    }
    label
}

/// `Sheet1!B2` for a single cell, `Sheet1!B2:D4` for a rectangle.
pub fn sheet_range_label(
    sheet: &str,
    col_start: usize,
    row_start: usize,
    col_end: usize,
    row_end: usize,
) -> String {
    if col_start == col_end && row_start == row_end {
        format!("{sheet}!{}{}", column_label(col_start), row_start + 1)
    } else {
        format!(
            "{sheet}!{}{}:{}{}",
            column_label(col_start),
            row_start + 1,
            column_label(col_end),
            row_end + 1
        )
    }
}

/// `rows 3–7 of first 500 preview rows` while the page is capped, otherwise
/// `rows 3–7 of 12 preview rows`.
pub fn preview_rows_label(
    row_start: usize,
    row_end: usize,
    preview_rows: usize,
    preview_cap: usize,
) -> String {
    if preview_cap > 0 && preview_rows >= preview_cap {
        format!("rows {row_start}–{row_end} of first {preview_cap} preview rows")
    } else {
        format!("rows {row_start}–{row_end} of {preview_rows} preview rows")
    }
}

pub fn build_table_selection(
    meta: &TableMeta<'_>,
    headers: &[String],
    rows: &[Vec<String>],
    bounds: CellBounds,
    enabled_columns: Option<&[bool]>,
) -> TableSelection {
    let column_indexes: Vec<usize> = (bounds.col_start..=bounds.col_end)
        .filter(|column| {
            enabled_columns.is_none_or(|enabled| enabled.get(*column).copied().unwrap_or(true))
        })
        .collect();
    let columns: Vec<String> = column_indexes
        .iter()
        .map(|column| headers.get(*column).cloned().unwrap_or_default())
        .collect();
    let selected_rows: Vec<Vec<String>> = (bounds.row_start..=bounds.row_end)
        .map(|row| {
            column_indexes
                .iter()
                .map(|column| {
                    rows.get(row)
                        .and_then(|cells| cells.get(*column))
                        .cloned()
                        .unwrap_or_default()
                })
                .collect()
        })
        .collect();
    let range = match meta.source {
        "spreadsheet" => sheet_range_label(
            meta.sheet.unwrap_or("Sheet"),
            meta.col_offset + bounds.col_start,
            meta.row_offset + bounds.row_start,
            meta.col_offset + bounds.col_end,
            meta.row_offset + bounds.row_end,
        ),
        _ => format!("rows {}–{}", bounds.row_start + 1, bounds.row_end + 1),
    };
    let (row_offset, col_offset) = match meta.source {
        "spreadsheet" => (meta.row_offset, meta.col_offset),
        _ => (0, 0),
    };
    let mut selection = TableSelection {
        source: meta.source.to_string(),
        path: meta.path.to_string(),
        table: meta.table.map(str::to_string),
        sheet: meta.sheet.map(str::to_string),
        columns,
        rows: selected_rows,
        row_start: bounds.row_start + 1,
        row_end: bounds.row_end + 1,
        column_range: [bounds.col_start, bounds.col_end],
        preview_rows: rows.len(),
        preview_cap: meta.preview_cap,
        note: meta.note.map(str::to_string),
        row_offset,
        col_offset,
        range,
        text: String::new(),
    };
    selection.text = format_table_selection(&selection);
    selection
}

/// One-line provenance shared by `text`, the attachment description, and UI.
pub fn table_provenance(selection: &TableSelection) -> String {
    let label = source_label(&selection.source);
    let rows = preview_rows_label(
        selection.row_start,
        selection.row_end,
        selection.preview_rows,
        selection.preview_cap,
    );
    let base = match selection.source.as_str() {
        "sqlite" => format!(
            "{label} · {} · table {} · {rows} · preview rows are positional, not database row ids",
            selection.path,
            selection.table.as_deref().unwrap_or("?"),
        ),
        "spreadsheet" => format!("{label} · {} · {}", selection.path, selection.range),
        "parquet" => format!("{label} · {} · {rows}", selection.path),
        _ => format!("{label} · {} · {}", selection.path, selection.range),
    };
    match &selection.note {
        Some(note) if !note.is_empty() => format!("{base} · {note}"),
        _ => base,
    }
}

pub fn table_attachment_name(selection: &TableSelection) -> String {
    match selection.source.as_str() {
        "sqlite" => format!(
            "{} rows {}-{}.csv",
            selection.table.as_deref().unwrap_or("table"),
            selection.row_start,
            selection.row_end
        ),
        "spreadsheet" => format!(
            "{}-{}.csv",
            file_stem(&selection.path),
            selection.range.replace(':', "-")
        ),
        _ => format!(
            "{} rows {}-{}.csv",
            file_stem(&selection.path),
            selection.row_start,
            selection.row_end
        ),
    }
}

/// Provenance line followed by a fenced CSV block, capped at
/// [`SELECTION_TEXT_CAP`] with a truncation note.
pub fn format_table_selection(selection: &TableSelection) -> String {
    let provenance = table_provenance(selection);
    if selection.columns.is_empty() {
        return cap_selection_text(provenance, SELECTION_TEXT_CAP);
    }
    let cap = SELECTION_TEXT_CAP;
    let head = format!("{provenance}\n\n```csv\n{}\n", csv_line(&selection.columns));
    let fence = "```";
    let reserve = truncation_note(cap).len() + 64;
    if head.len() + fence.len() + reserve > cap {
        return cap_selection_text(format!("{head}{fence}"), cap);
    }
    let mut text = head;
    let mut emitted = 0usize;
    let mut truncated = false;
    for row in &selection.rows {
        let line = format!("{}\n", csv_line(row));
        if text.len() + line.len() + fence.len() + reserve > cap {
            truncated = true;
            break;
        }
        text.push_str(&line);
        emitted += 1;
    }
    text.push_str(fence);
    if truncated {
        let omitted = selection.rows.len().saturating_sub(emitted);
        text.push_str(&format!(
            "\n\n_(Selection truncated at {} KB: {omitted} more {} not shown. Narrow the selection to include everything.)_",
            (cap / 1024).max(1),
            if omitted == 1 { "row" } else { "rows" },
        ));
    }
    if text.len() > cap {
        cap_selection_text(text, cap)
    } else {
        text
    }
}

/// `Paragraph 2` for one block, `Paragraphs 2–4` for a range.
pub fn passage_range(unit: &str, start: usize, end: usize) -> String {
    if start >= end {
        format!("{unit} {}", start + 1)
    } else {
        format!("{unit}s {}–{}", start + 1, end + 1)
    }
}

pub fn build_passage_selection(
    source: &str,
    path: &str,
    unit: &str,
    blocks: Vec<PassageBlock>,
    start: usize,
    end: usize,
) -> PassageSelection {
    let mut selection = PassageSelection {
        source: source.to_string(),
        path: path.to_string(),
        range: passage_range(unit, start, end),
        blocks,
        text: String::new(),
    };
    selection.text = format_passage_selection(&selection);
    selection
}

pub fn passage_provenance(selection: &PassageSelection) -> String {
    format!(
        "{} · {} · {}",
        source_label(&selection.source),
        selection.path,
        selection.range
    )
}

/// Provenance blockquote followed by labeled Markdown sections, capped at
/// [`SELECTION_TEXT_CAP`] with a truncation note.
pub fn format_passage_selection(selection: &PassageSelection) -> String {
    let cap = SELECTION_TEXT_CAP;
    let head = format!("> Source: {}\n", passage_provenance(selection));
    let reserve = truncation_note(cap).len() + 96;
    let mut text = head;
    let mut emitted = 0usize;
    let mut truncated = false;
    for block in &selection.blocks {
        let piece = format!("\n**{}**\n\n{}\n", block.label, block.text.trim());
        if text.len() + piece.len() + reserve > cap {
            truncated = true;
            break;
        }
        text.push_str(&piece);
        emitted += 1;
    }
    if truncated && emitted == 0 {
        let mut full = format!("> Source: {}\n", passage_provenance(selection));
        for block in &selection.blocks {
            full.push_str(&format!("\n**{}**\n\n{}\n", block.label, block.text.trim()));
        }
        return cap_selection_text(full, cap);
    }
    if truncated {
        let omitted = selection.blocks.len().saturating_sub(emitted);
        text.push_str(&format!(
            "\n_(Selection truncated at {} KB: {omitted} more {} not shown. Narrow the selection to include everything.)_",
            (cap / 1024).max(1),
            if omitted == 1 { "passage" } else { "passages" },
        ));
    }
    let text = text.trim_end().to_string();
    if text.len() > cap {
        cap_selection_text(text, cap)
    } else {
        text
    }
}

pub fn truncation_note(cap: usize) -> String {
    format!(
        "\n\n_(Selection truncated at {} KB. Narrow the selection to include everything.)_",
        (cap / 1024).max(1)
    )
}

/// Hard-caps any selection text at `cap` bytes, preferring a line boundary.
pub fn cap_selection_text(text: String, cap: usize) -> String {
    if text.len() <= cap {
        return text;
    }
    let note = truncation_note(cap);
    if note.len() >= cap {
        let mut cut = cap;
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        return text[..cut].to_string();
    }
    let budget = cap - note.len();
    let mut cut = budget.min(text.len());
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    if let Some(newline) = text[..cut].rfind('\n')
        && newline > cut / 2
    {
        cut = newline;
    }
    let mut output = text[..cut].trim_end().to_string();
    output.push_str(&note);
    output
}

pub fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

pub fn csv_line(fields: &[String]) -> String {
    fields
        .iter()
        .map(|field| csv_field(field))
        .collect::<Vec<_>>()
        .join(",")
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

fn file_stem(path: &str) -> &str {
    let name = file_name(path);
    name.rsplit_once('.')
        .map(|(stem, _)| stem)
        .filter(|stem| !stem.is_empty())
        .unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> String {
        value.to_string()
    }

    fn sqlite_table(rows: usize) -> TableSelection {
        let headers = vec![text("id"), text("body")];
        let data: Vec<Vec<String>> = (0..rows)
            .map(|row| vec![(row + 1).to_string(), format!("body {row}")])
            .collect();
        let meta = TableMeta {
            source: "sqlite",
            path: "data.db",
            table: Some("notes"),
            sheet: None,
            preview_cap: 500,
            row_offset: 0,
            col_offset: 0,
            note: None,
        };
        build_table_selection(
            &meta,
            &headers,
            &data,
            CellBounds {
                row_start: 1,
                row_end: 2,
                col_start: 0,
                col_end: 1,
            },
            None,
        )
    }

    #[test]
    fn sqlite_selection_formats_csv_without_claiming_row_ids() {
        let selection = sqlite_table(500);
        assert_eq!(selection.row_start, 2);
        assert_eq!(selection.row_end, 3);
        assert_eq!(selection.column_range, [0, 1]);
        assert_eq!(selection.preview_rows, 500);
        assert_eq!(selection.columns, vec!["id", "body"]);
        assert_eq!(selection.rows[0], vec!["2", "body 1"]);
        let first = selection.text.lines().next().unwrap();
        assert!(first.contains("SQLite · data.db · table notes"), "{first}");
        assert!(
            first.contains("rows 2–3 of first 500 preview rows"),
            "{first}"
        );
        assert!(first.contains("not database row ids"), "{first}");
        assert!(!first.to_lowercase().contains("rowid"), "{first}");
        assert!(
            selection
                .text
                .contains("```csv\nid,body\n2,body 1\n3,body 2\n```")
        );
        let snapshot = ViewerSelection::Table(selection.clone());
        assert_eq!(snapshot.attachment_name(), "notes rows 2-3.csv");
        assert!(
            snapshot
                .attachment_description()
                .contains("first 500 preview rows")
        );
    }

    #[test]
    fn short_sqlite_preview_reports_its_real_row_count() {
        let selection = sqlite_table(12);
        let first = selection.text.lines().next().unwrap();
        assert!(first.contains("rows 2–3 of 12 preview rows"), "{first}");
        assert!(!first.contains("first 500"));
    }

    #[test]
    fn spreadsheet_selection_uses_a1_range_labels() {
        let headers: Vec<String> = (0..4).map(column_label).collect();
        let rows = vec![
            vec![text("Name"), text("Q1"), text("Q2"), text("Q3")],
            vec![text("alpha"), text("1"), text("2"), text("3")],
            vec![text("beta"), text("4"), text("5"), text("6")],
            vec![text("gamma"), text("7"), text("8"), text("9")],
        ];
        let meta = TableMeta {
            source: "spreadsheet",
            path: "books/sales.xlsx",
            table: None,
            sheet: Some("Sales"),
            preview_cap: 200,
            row_offset: 0,
            col_offset: 0,
            note: None,
        };
        let selection = build_table_selection(
            &meta,
            &headers,
            &rows,
            CellBounds {
                row_start: 1,
                row_end: 3,
                col_start: 1,
                col_end: 2,
            },
            None,
        );
        assert_eq!(selection.range, "Sales!B2:C4");
        assert_eq!(selection.columns, vec!["B", "C"]);
        assert_eq!(selection.rows.len(), 3);
        assert_eq!(selection.rows[0], vec!["1", "2"]);
        assert_eq!(
            selection.text.lines().next().unwrap(),
            "Spreadsheet · books/sales.xlsx · Sales!B2:C4"
        );
        assert!(selection.text.contains("```csv\nB,C\n1,2\n4,5\n7,8\n```"));
        assert_eq!(
            ViewerSelection::Table(selection.clone()).attachment_name(),
            "sales-Sales!B2-C4.csv"
        );
    }

    #[test]
    fn single_cell_sheet_range_has_no_colon() {
        assert_eq!(sheet_range_label("Sheet1", 1, 1, 1, 1), "Sheet1!B2");
        assert_eq!(sheet_range_label("Sheet1", 0, 0, 2, 3), "Sheet1!A1:C4");
        assert_eq!(sheet_range_label("Data", 26, 9, 26, 9), "Data!AA10");
    }

    #[test]
    fn sheet_origin_offsets_shift_a1_labels_and_are_serialized() {
        // Preview grid starts at sheet cell C5 (row 5, column C).
        let headers = vec![text("C"), text("D")];
        let rows = vec![
            vec![text("Name"), text("Q1")],
            vec![text("alpha"), text("1")],
            vec![text("beta"), text("2")],
        ];
        let meta = TableMeta {
            source: "spreadsheet",
            path: "books/offset.xlsx",
            table: None,
            sheet: Some("Data"),
            preview_cap: 200,
            row_offset: 4,
            col_offset: 2,
            note: None,
        };
        let selection = build_table_selection(
            &meta,
            &headers,
            &rows,
            CellBounds {
                row_start: 1,
                row_end: 2,
                col_start: 0,
                col_end: 1,
            },
            None,
        );
        assert_eq!(selection.range, "Data!C6:D7");
        assert_eq!(selection.row_offset, 4);
        assert_eq!(selection.col_offset, 2);
        assert_eq!(selection.row_start, 2);
        assert_eq!(selection.column_range, [0, 1]);
        assert_eq!(
            selection.text.lines().next().unwrap(),
            "Spreadsheet · books/offset.xlsx · Data!C6:D7"
        );
        assert_eq!(
            ViewerSelection::Table(selection.clone()).attachment_name(),
            "offset-Data!C6-D7.csv"
        );
        let value = serde_json::to_value(ViewerSelection::Table(selection)).unwrap();
        assert_eq!(value["rowOffset"], 4);
        assert_eq!(value["colOffset"], 2);
        assert_eq!(value["range"], "Data!C6:D7");

        // A single cell uses the absolute sheet coordinate too.
        let single = build_table_selection(
            &meta,
            &headers,
            &rows,
            CellBounds {
                row_start: 0,
                row_end: 0,
                col_start: 1,
                col_end: 1,
            },
            None,
        );
        assert_eq!(single.range, "Data!D5");
        // Zero offsets stay out of the JSON shape for A1-based sheets.
        let plain = ViewerSelection::Table(sqlite_table(4));
        let value = serde_json::to_value(plain).unwrap();
        assert!(value.get("rowOffset").is_none());
        assert!(value.get("colOffset").is_none());
    }

    #[test]
    fn parquet_column_toggles_filter_selected_columns() {
        let headers = vec![text("id"), text("name"), text("score")];
        let rows = vec![vec![text("1"), text("alpha"), text("9.5")]];
        let meta = TableMeta {
            source: "parquet",
            path: "rows.parquet",
            table: None,
            sheet: None,
            preview_cap: 200,
            row_offset: 0,
            col_offset: 0,
            note: None,
        };
        let selection = build_table_selection(
            &meta,
            &headers,
            &rows,
            CellBounds {
                row_start: 0,
                row_end: 0,
                col_start: 0,
                col_end: 2,
            },
            Some(&[true, false, true]),
        );
        assert_eq!(selection.columns, vec!["id", "score"]);
        assert_eq!(selection.rows, vec![vec![text("1"), text("9.5")]]);
        assert_eq!(selection.range, "rows 1–1");
        assert!(
            selection
                .text
                .starts_with("Parquet · rows.parquet · rows 1–1 of 1 preview rows")
        );
        assert!(selection.text.contains("```csv\nid,score\n1,9.5\n```"));
        assert_eq!(
            ViewerSelection::Table(selection).attachment_name(),
            "rows rows 1-1.csv"
        );
    }

    #[test]
    fn parquet_selection_with_every_column_disabled_has_no_csv_block() {
        let headers = vec![text("id"), text("name")];
        let rows = vec![vec![text("1"), text("alpha")]];
        let meta = TableMeta {
            source: "parquet",
            path: "rows.parquet",
            table: None,
            sheet: None,
            preview_cap: 200,
            row_offset: 0,
            col_offset: 0,
            note: None,
        };
        let selection = build_table_selection(
            &meta,
            &headers,
            &rows,
            CellBounds {
                row_start: 0,
                row_end: 0,
                col_start: 0,
                col_end: 1,
            },
            Some(&[false, false]),
        );
        assert!(selection.columns.is_empty());
        assert!(selection.rows[0].is_empty());
        assert!(!selection.text.contains("```"));
    }

    #[test]
    fn csv_fields_quote_commas_quotes_and_newlines() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("one, two"), "\"one, two\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("line\nbreak"), "\"line\nbreak\"");
        assert_eq!(csv_field(""), "");
        assert_eq!(
            csv_line(&[text("a"), text("b,c"), text("d\"e")]),
            "a,\"b,c\",\"d\"\"e\""
        );
    }

    #[test]
    fn table_text_truncates_at_the_cap_with_a_note() {
        let headers = vec![text("id"), text("payload")];
        let data: Vec<Vec<String>> = (0..500)
            .map(|row| vec![(row + 1).to_string(), "x".repeat(220)])
            .collect();
        let meta = TableMeta {
            source: "sqlite",
            path: "big.db",
            table: Some("blobs"),
            sheet: None,
            preview_cap: 500,
            row_offset: 0,
            col_offset: 0,
            note: None,
        };
        let selection = build_table_selection(
            &meta,
            &headers,
            &data,
            CellBounds {
                row_start: 0,
                row_end: 499,
                col_start: 0,
                col_end: 1,
            },
            None,
        );
        assert!(selection.text.len() <= SELECTION_TEXT_CAP);
        assert!(
            selection.text.ends_with(")_"),
            "{}",
            &selection.text[selection.text.len() - 40..]
        );
        assert!(selection.text.contains("Selection truncated"));
        assert!(selection.text.contains("more rows not shown"));
        assert!(selection.text.contains("```"));
        assert!(
            selection.rows.len() == 500,
            "snapshot keeps the full selection"
        );
    }

    #[test]
    fn passage_selection_formats_markdown_with_provenance() {
        let blocks = vec![
            PassageBlock {
                label: text("Paragraph 2"),
                text: text("Hello world"),
            },
            PassageBlock {
                label: text("Paragraph 3"),
                text: text("Second paragraph"),
            },
        ];
        let selection =
            build_passage_selection("docx", "docs/report.docx", "Paragraph", blocks, 1, 2);
        assert_eq!(selection.range, "Paragraphs 2–3");
        let lines: Vec<&str> = selection.text.lines().collect();
        assert_eq!(
            lines[0],
            "> Source: Word document · docs/report.docx · Paragraphs 2–3"
        );
        assert!(selection.text.contains("**Paragraph 2**\n\nHello world"));
        assert!(
            selection
                .text
                .contains("**Paragraph 3**\n\nSecond paragraph")
        );
        let snapshot = ViewerSelection::Passages(selection);
        assert_eq!(snapshot.attachment_name(), "report.docx Paragraphs 2–3.md");
        assert_eq!(
            snapshot.attachment_description(),
            "Word document · docs/report.docx · Paragraphs 2–3"
        );
    }

    #[test]
    fn single_passage_range_is_singular() {
        let blocks = vec![PassageBlock {
            label: text("Slide 1"),
            text: text("Intro"),
        }];
        let selection = build_passage_selection("pptx", "deck.pptx", "Slide", blocks, 0, 0);
        assert_eq!(selection.range, "Slide 1");
        assert!(
            selection
                .text
                .starts_with("> Source: PowerPoint · deck.pptx · Slide 1")
        );
    }

    #[test]
    fn passage_text_truncates_at_the_cap_with_a_note() {
        let blocks: Vec<PassageBlock> = (0..40)
            .map(|index| PassageBlock {
                label: format!("Paragraph {}", index + 1),
                text: "word ".repeat(600),
            })
            .collect();
        let selection = build_passage_selection("docx", "big.docx", "Paragraph", blocks, 0, 39);
        assert!(selection.text.len() <= SELECTION_TEXT_CAP);
        assert!(selection.text.contains("Selection truncated"));
        assert!(selection.text.contains("more passages not shown"));
        assert_eq!(selection.blocks.len(), 40);
    }

    #[test]
    fn oversized_single_passage_is_hard_capped() {
        let blocks = vec![PassageBlock {
            label: text("Paragraph 1"),
            text: "y".repeat(SELECTION_TEXT_CAP * 2),
        }];
        let selection = build_passage_selection("docx", "huge.docx", "Paragraph", blocks, 0, 0);
        assert!(selection.text.len() <= SELECTION_TEXT_CAP);
        assert!(selection.text.ends_with(")_"));
        assert!(selection.text.contains("Selection truncated"));
        assert!(std::str::from_utf8(selection.text.as_bytes()).is_ok());
    }

    #[test]
    fn selection_json_uses_camel_case_fields_and_kind_tags() {
        let table = sqlite_table(4);
        let value = serde_json::to_value(ViewerSelection::Table(table.clone())).unwrap();
        assert_eq!(value["kind"], "table");
        assert_eq!(value["source"], "sqlite");
        assert_eq!(value["rowStart"], 2);
        assert_eq!(value["rowEnd"], 3);
        assert_eq!(value["columnRange"][0], 0);
        assert_eq!(value["columnRange"][1], 1);
        assert_eq!(value["previewRows"], 4);
        assert_eq!(value["previewCap"], 500);
        assert!(value.get("row_start").is_none());
        let restored: ViewerSelection = serde_json::from_value(value).unwrap();
        assert_eq!(restored, ViewerSelection::Table(table));

        let blocks = vec![PassageBlock {
            label: text("Cell 1 (markdown)"),
            text: text("# Title"),
        }];
        let passages = build_passage_selection("notebook", "analysis.ipynb", "Cell", blocks, 0, 0);
        let value = serde_json::to_value(ViewerSelection::Passages(passages.clone())).unwrap();
        assert_eq!(value["kind"], "passages");
        assert_eq!(value["blocks"][0]["label"], "Cell 1 (markdown)");
        let restored: ViewerSelection = serde_json::from_value(value).unwrap();
        assert_eq!(restored, ViewerSelection::Passages(passages));
    }

    #[test]
    fn json_selection_omits_absent_table_and_sheet() {
        let headers = vec![text("id")];
        let rows = vec![vec![text("1")]];
        let meta = TableMeta {
            source: "parquet",
            path: "rows.parquet",
            table: None,
            sheet: None,
            preview_cap: 200,
            row_offset: 0,
            col_offset: 0,
            note: None,
        };
        let selection = build_table_selection(
            &meta,
            &headers,
            &rows,
            CellBounds {
                row_start: 0,
                row_end: 0,
                col_start: 0,
                col_end: 0,
            },
            None,
        );
        let value = serde_json::to_value(ViewerSelection::Table(selection)).unwrap();
        assert!(value.get("table").is_none());
        assert!(value.get("sheet").is_none());
    }

    #[test]
    fn csv_table_selection_keeps_note_and_csv_provenance() {
        let headers = vec![text("name"), text("score")];
        let rows = vec![vec![text("Ada"), text("9.5")]];
        let meta = TableMeta {
            source: "csv",
            path: "data/report.csv",
            table: None,
            sheet: None,
            preview_cap: 500,
            row_offset: 0,
            col_offset: 0,
            note: Some("filtered by \"Ada\", sorted by score descending"),
        };
        let selection = build_table_selection(
            &meta,
            &headers,
            &rows,
            CellBounds {
                row_start: 0,
                row_end: 0,
                col_start: 0,
                col_end: 1,
            },
            None,
        );
        assert_eq!(selection.source, "csv");
        let first = selection.text.lines().next().unwrap();
        assert!(
            first.starts_with("CSV · data/report.csv · rows 1"),
            "{first}"
        );
        assert!(first.contains("filtered by \"Ada\""), "{first}");
        assert!(selection.text.contains("```csv\nname,score\nAda,9.5\n```"));
        let value = serde_json::to_value(ViewerSelection::Table(selection.clone())).unwrap();
        assert_eq!(value["source"], "csv");
        assert!(
            value["note"]
                .as_str()
                .unwrap()
                .contains("sorted by score descending")
        );
        let restored: ViewerSelection = serde_json::from_value(value).unwrap();
        assert_eq!(restored, ViewerSelection::Table(selection));
        assert_eq!(
            ViewerSelection::Table(build_table_selection(
                &TableMeta { note: None, ..meta },
                &headers,
                &rows,
                CellBounds {
                    row_start: 0,
                    row_end: 0,
                    col_start: 0,
                    col_end: 1,
                },
                None,
            ))
            .attachment_name(),
            "report rows 1-1.csv"
        );
    }

    #[test]
    fn column_labels_and_preview_rows_follow_existing_conventions() {
        assert_eq!(column_label(0), "A");
        assert_eq!(column_label(25), "Z");
        assert_eq!(column_label(26), "AA");
        assert_eq!(column_label(59), "BH");
        assert_eq!(
            preview_rows_label(2, 3, 200, 200),
            "rows 2–3 of first 200 preview rows"
        );
        assert_eq!(
            preview_rows_label(2, 3, 199, 200),
            "rows 2–3 of 199 preview rows"
        );
    }
}
