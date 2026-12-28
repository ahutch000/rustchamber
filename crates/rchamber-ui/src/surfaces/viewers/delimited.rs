//! Delimited text (CSV/TSV/semicolon/pipe) parsing, delimiter sniffing and
//! column statistics for the native table viewer.

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::Path;

pub const DELIMITED_BYTE_CAP: usize = 4 * 1024 * 1024;
pub const DELIMITED_ROW_CAP: usize = 500;
pub const DELIMITED_COL_CAP: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delimiter {
    Comma,
    Tab,
    Semicolon,
    Pipe,
}

impl Delimiter {
    pub fn as_char(self) -> char {
        match self {
            Delimiter::Comma => ',',
            Delimiter::Tab => '\t',
            Delimiter::Semicolon => ';',
            Delimiter::Pipe => '|',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Delimiter::Comma => "comma",
            Delimiter::Tab => "tab",
            Delimiter::Semicolon => "semicolon",
            Delimiter::Pipe => "pipe",
        }
    }

    pub fn extension_default(extension: &str) -> Self {
        match extension {
            "tsv" | "tab" => Delimiter::Tab,
            "psv" => Delimiter::Pipe,
            _ => Delimiter::Comma,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelimitedTable {
    pub delimiter: Delimiter,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub truncated_rows: bool,
    pub truncated_bytes: bool,
    pub truncated_columns: bool,
    pub byte_len: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NumericStats {
    pub count: usize,
    pub min: f64,
    pub max: f64,
    pub distinct: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnStats {
    pub column: String,
    pub non_empty: usize,
    pub distinct: usize,
    pub numeric: Option<NumericStats>,
}

pub fn extension(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Reads at most [`DELIMITED_BYTE_CAP`] bytes, dropping a partial trailing line
/// when the file was larger.
fn read_limited(path: &Path) -> Result<(String, bool), String> {
    let file =
        std::fs::File::open(path).map_err(|error| format!("Could not open the file: {error}"))?;
    let mut bytes = Vec::new();
    file.take((DELIMITED_BYTE_CAP + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read the file: {error}"))?;
    let truncated_bytes = bytes.len() > DELIMITED_BYTE_CAP;
    if truncated_bytes {
        bytes.truncate(DELIMITED_BYTE_CAP);
        if let Some(last_newline) = bytes.iter().rposition(|byte| *byte == b'\n') {
            bytes.truncate(last_newline + 1);
        }
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| "This file is not UTF-8 text and cannot be shown as a table.".to_string())?;
    Ok((strip_bom(&text).to_string(), truncated_bytes))
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

pub fn load_delimited(path: &Path, extension_hint: &str) -> Result<DelimitedTable, String> {
    let (text, truncated_bytes) = read_limited(path)?;
    if text.trim().is_empty() {
        return Ok(DelimitedTable {
            delimiter: Delimiter::extension_default(extension_hint),
            headers: Vec::new(),
            rows: Vec::new(),
            truncated_rows: false,
            truncated_bytes,
            truncated_columns: false,
            byte_len: text.len(),
        });
    }
    let delimiter = sniff_delimiter(&text, extension_hint);
    let mut table = parse_table(&text, delimiter);
    table.truncated_bytes = truncated_bytes;
    table.byte_len = text.len();
    Ok(table)
}

/// Counts delimiter occurrences outside double-quoted fields in one line.
fn count_unquoted(line: &str, delimiter: char) -> usize {
    let mut count = 0usize;
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if character == delimiter && !in_quotes {
            count += 1;
        }
    }
    count
}

/// Picks the delimiter with the most consistent positive count across the
/// first lines, preferring the file extension on ties.
pub fn sniff_delimiter(text: &str, extension_hint: &str) -> Delimiter {
    let fallback = Delimiter::extension_default(extension_hint);
    let sample: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(20)
        .collect();
    if sample.is_empty() {
        return fallback;
    }
    let candidates = [
        Delimiter::Comma,
        Delimiter::Tab,
        Delimiter::Semicolon,
        Delimiter::Pipe,
    ];
    let mut best: Option<(Delimiter, usize, bool, bool)> = None;
    for candidate in candidates {
        let counts: Vec<usize> = sample
            .iter()
            .map(|line| count_unquoted(line, candidate.as_char()))
            .collect();
        let first = counts[0];
        if first == 0 {
            continue;
        }
        let consistent = counts.iter().all(|count| *count == first);
        let minimum = counts.iter().copied().min().unwrap_or(0);
        if minimum == 0 {
            continue;
        }
        let preferred = candidate == fallback;
        let score = (consistent, minimum, preferred);
        let replace = match &best {
            None => true,
            Some((_, best_min, best_consistent, best_preferred)) => {
                (consistent, minimum, preferred) > (*best_consistent, *best_min, *best_preferred)
            }
        };
        if replace {
            best = Some((candidate, score.1, consistent, preferred));
        }
    }
    best.map(|(delimiter, _, _, _)| delimiter)
        .unwrap_or(fallback)
}

pub fn parse_table(text: &str, delimiter: Delimiter) -> DelimitedTable {
    parse_rows(text, delimiter, DELIMITED_ROW_CAP, DELIMITED_COL_CAP)
}

pub fn parse_rows(
    text: &str,
    delimiter: Delimiter,
    row_cap: usize,
    col_cap: usize,
) -> DelimitedTable {
    let text = strip_bom(text);
    let delimiter_char = delimiter.as_char();
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut truncated_rows = false;
    let mut truncated_columns = false;
    let mut chars = text.chars().peekable();
    let mut record_complete = false;
    let flush_record = |records: &mut Vec<Vec<String>>,
                        row: &mut Vec<String>,
                        cell: &mut String,
                        truncated_rows: &mut bool,
                        truncated_columns: &mut bool|
     -> bool {
        row.push({
            let value = std::mem::take(cell);
            value.chars().take(300).collect()
        });
        if row.len() > col_cap {
            row.truncate(col_cap);
            *truncated_columns = true;
        }
        if records.len() > row_cap {
            *truncated_rows = true;
            row.clear();
            return false;
        }
        records.push(std::mem::take(row));
        true
    };
    while let Some(character) = chars.next() {
        if quoted {
            if character == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cell.push('"');
                } else {
                    quoted = false;
                }
            } else {
                cell.push(character);
            }
            continue;
        }
        if character == '"' && cell.is_empty() {
            quoted = true;
            continue;
        }
        if character == delimiter_char {
            row.push(std::mem::take(&mut cell));
            if row.len() > col_cap {
                row.truncate(col_cap);
                truncated_columns = true;
                // Skip the rest of this field without storing it.
                while let Some(next) = chars.peek().copied() {
                    if next == delimiter_char || next == '\n' || next == '\r' {
                        break;
                    }
                    chars.next();
                }
            }
            continue;
        }
        if character == '\n' || character == '\r' {
            if character == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if !row.is_empty() || !cell.is_empty() || record_complete {
                if !flush_record(
                    &mut records,
                    &mut row,
                    &mut cell,
                    &mut truncated_rows,
                    &mut truncated_columns,
                ) {
                    record_complete = true;
                    break;
                }
                record_complete = false;
            }
            continue;
        }
        cell.push(character);
    }
    if !record_complete && (!row.is_empty() || !cell.is_empty() || quoted) {
        let _ = flush_record(
            &mut records,
            &mut row,
            &mut cell,
            &mut truncated_rows,
            &mut truncated_columns,
        );
    }
    let mut columns = records.iter().map(Vec::len).max().unwrap_or(0);
    if columns > col_cap {
        columns = col_cap;
        truncated_columns = true;
    }
    let mut headers: Vec<String> = if records.is_empty() {
        Vec::new()
    } else {
        records.remove(0)
    };
    let mut rows = records;
    headers.resize(columns, String::new());
    for row in &mut rows {
        row.resize(columns, String::new());
    }
    for (index, header) in headers.iter_mut().enumerate() {
        if header.trim().is_empty() {
            *header = format!("Column {}", index + 1);
        }
    }
    DelimitedTable {
        delimiter,
        headers,
        rows,
        truncated_rows,
        truncated_bytes: false,
        truncated_columns,
        byte_len: text.len(),
    }
}

pub fn numeric_value(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = trimmed.parse::<f64>().ok()?;
    parsed.is_finite().then_some(parsed)
}

pub fn column_stats(headers: &[String], rows: &[Vec<String>]) -> Vec<ColumnStats> {
    let mut stats = Vec::with_capacity(headers.len());
    for (index, header) in headers.iter().enumerate() {
        let mut non_empty = 0usize;
        let mut distinct: BTreeSet<&str> = BTreeSet::new();
        let mut numeric_count = 0usize;
        let mut numeric_only = true;
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        let mut numeric_distinct: BTreeSet<String> = BTreeSet::new();
        for row in rows {
            let cell = row.get(index).map(String::as_str).unwrap_or("");
            let trimmed = cell.trim();
            if trimmed.is_empty() {
                continue;
            }
            non_empty += 1;
            distinct.insert(trimmed);
            match numeric_value(trimmed) {
                Some(value) => {
                    numeric_count += 1;
                    min = min.min(value);
                    max = max.max(value);
                    numeric_distinct.insert(cell.to_string());
                }
                None => numeric_only = false,
            }
        }
        let numeric = (numeric_only && numeric_count > 0 && numeric_count == non_empty).then_some(
            NumericStats {
                count: numeric_count,
                min,
                max,
                distinct: numeric_distinct.len(),
            },
        );
        stats.push(ColumnStats {
            column: header.clone(),
            non_empty,
            distinct: distinct.len(),
            numeric,
        });
    }
    stats
}

pub fn format_stat_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.0}")
    } else {
        let text = format!("{value:.6}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_comma_semicolon_tab_and_pipe() {
        assert_eq!(
            sniff_delimiter("a,b,c\n1,2,3\n4,5,6\n", "csv"),
            Delimiter::Comma
        );
        assert_eq!(
            sniff_delimiter("a;b;c\n1,5;2;3\n4;5;6\n", "csv"),
            Delimiter::Semicolon
        );
        assert_eq!(sniff_delimiter("a\tb\tc\n1\t2\t3\n", "csv"), Delimiter::Tab);
        assert_eq!(sniff_delimiter("a|b|c\n1|2|3\n", "txt"), Delimiter::Pipe);
        // Quoted commas inside a TSV file must not beat the tabs.
        assert_eq!(
            sniff_delimiter("name\tnote\n\"a,b,c\"\tone\n\"d,e\"\ttwo\n", "tsv"),
            Delimiter::Tab
        );
        // No delimiter at all falls back to the extension default.
        assert_eq!(sniff_delimiter("single\ncolumn\n", "tsv"), Delimiter::Tab);
        assert_eq!(sniff_delimiter("single\ncolumn\n", "csv"), Delimiter::Comma);
        assert_eq!(sniff_delimiter("", "csv"), Delimiter::Comma);
    }

    #[test]
    fn parses_quoted_fields_newlines_and_crlf() {
        let text = "\u{feff}name,note,value\r\n\"Ada\",\"hello, \"\"world\"\"\",1\r\n\"multi\nline\",plain,\r\n";
        let table = parse_table(text, Delimiter::Comma);
        assert_eq!(table.headers, vec!["name", "note", "value"]);
        assert_eq!(
            table.rows,
            vec![
                vec!["Ada".to_string(), "hello, \"world\"".into(), "1".into()],
                vec!["multi\nline".into(), "plain".into(), String::new()],
            ]
        );
        assert!(!table.truncated_rows);
        assert!(!table.truncated_columns);
    }

    #[test]
    fn fills_short_rows_and_blank_headers() {
        let table = parse_table("id,,name\n1,2\n3,4,5,6\n", Delimiter::Comma);
        assert_eq!(table.headers, vec!["id", "Column 2", "name", "Column 4"]);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0], vec!["1", "2", "", ""]);
    }

    #[test]
    fn enforces_row_and_column_caps() {
        let mut text = String::from("a,b,c,d\n");
        for index in 0..6 {
            text.push_str(&format!("{index},x,y,z\n"));
        }
        let table = parse_rows(&text, Delimiter::Comma, 3, 3);
        assert_eq!(table.headers, vec!["a", "b", "c"]);
        assert_eq!(table.rows.len(), 3);
        assert!(table.truncated_rows);
        assert!(table.truncated_columns);
        let table = parse_rows("a,b\n1,2\n", Delimiter::Comma, 50, 50);
        assert!(!table.truncated_rows);
        assert!(!table.truncated_columns);
    }

    #[test]
    fn computes_numeric_and_text_column_stats() {
        let headers = vec!["id".to_string(), "name".to_string(), "amount".to_string()];
        let rows = vec![
            vec!["1".into(), "Ada".into(), "10.5".into()],
            vec!["2".into(), "Grace".into(), "7".into()],
            vec!["2".into(), "".into(), "-3.25".into()],
            vec!["4".into(), "Ada".into(), "10.5".into()],
        ];
        let stats = column_stats(&headers, &rows);
        assert_eq!(stats.len(), 3);
        assert_eq!(stats[0].non_empty, 4);
        assert_eq!(stats[0].distinct, 3);
        let numeric = stats[0].numeric.as_ref().unwrap();
        assert_eq!(numeric.count, 4);
        assert_eq!(numeric.min, 1.0);
        assert_eq!(numeric.max, 4.0);
        assert_eq!(numeric.distinct, 3);
        assert!(stats[1].numeric.is_none());
        assert_eq!(stats[1].non_empty, 3);
        assert_eq!(stats[1].distinct, 2);
        let amount = stats[2].numeric.as_ref().unwrap();
        assert_eq!(amount.min, -3.25);
        assert_eq!(amount.max, 10.5);
        assert_eq!(amount.distinct, 3);
        assert_eq!(format_stat_number(10.5), "10.5");
        assert_eq!(format_stat_number(4.0), "4");
    }

    #[test]
    fn mixed_columns_are_not_reported_as_numeric() {
        let headers = vec!["value".to_string()];
        let rows = vec![vec!["1".into()], vec!["two".into()]];
        let stats = column_stats(&headers, &rows);
        assert!(stats[0].numeric.is_none());
    }

    #[test]
    fn loads_files_with_byte_cap_and_bom() {
        let dir = std::env::temp_dir().join(format!("rchamber-csv-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sample.tsv");
        std::fs::write(&path, "\u{feff}id\tname\n1\tAda\n2\tGrace\n").unwrap();
        let table = load_delimited(&path, "tsv").unwrap();
        assert_eq!(table.delimiter, Delimiter::Tab);
        assert_eq!(table.headers, vec!["id", "name"]);
        assert_eq!(table.rows.len(), 2);
        assert!(!table.truncated_bytes);
        let big = dir.join("big.csv");
        let mut data = String::from("a,b\n");
        while data.len() <= DELIMITED_BYTE_CAP + 100 {
            data.push_str("1234567890,abcdefghij\n");
        }
        std::fs::write(&big, data).unwrap();
        let table = load_delimited(&big, "csv").unwrap();
        assert!(table.truncated_bytes);
        assert!(table.rows.len() <= DELIMITED_ROW_CAP);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
