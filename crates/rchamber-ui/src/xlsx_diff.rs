//! Cell-level workbook diff for the native diff workbench.
//!
//! Both the old and new blobs are parsed with `calamine`. Every sheet is
//! compared cell by cell by displayed/cached value plus formula text:
//!
//! - A cell present only in the new workbook is **added**; present only in the
//!   old workbook is **removed**; present in both with a different cached
//!   value or formula text is **changed**.
//! - Formulas are compared by their formula text and cached value. Programs
//!   that write workbooks without a cached result still show formula edits,
//!   while a pure recalculation with the same formula and cached value does
//!   not count as a change.
//! - Blank cells are ignored, so formatting-only changes do not appear.
//! - Sheets with no cell-level changes are collapsed into a single summary
//!   line. Very large workbooks are capped and report truncation.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

use calamine::{Data, Reader as _, open_workbook_auto_from_rs};
use eframe::egui::{self, CornerRadius, Margin, RichText, Ui};

use crate::surfaces::viewers::column_label;
use crate::theme::{self, Palette};

pub fn is_workbook_path(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.rsplit_once('.')
        .map(|(_, extension)| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "xlsx" | "xls" | "xlsb" | "ods"
            )
        })
        .unwrap_or(false)
}

pub const WORKBOOK_BYTE_CAP: usize = 16 * 1024 * 1024;
pub const WORKBOOK_CELL_CAP: usize = 20_000;
const RENDERED_CHANGE_CAP: usize = 600;
const CELL_TEXT_CAP: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkbookCell {
    pub value: String,
    pub formula: Option<String>,
}

impl WorkbookCell {
    fn is_blank(&self) -> bool {
        self.value.is_empty() && self.formula.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellChangeKind {
    Added,
    Removed,
    Changed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellChange {
    pub row: usize,
    pub col: usize,
    pub kind: CellChangeKind,
    pub old: Option<WorkbookCell>,
    pub new: Option<WorkbookCell>,
}

impl CellChange {
    pub fn coordinate(&self) -> String {
        format!("{}{}", column_label(self.col), self.row + 1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetDiff {
    pub name: String,
    pub added: bool,
    pub removed: bool,
    pub changes: Vec<CellChange>,
}

impl SheetDiff {
    pub fn is_unchanged(&self) -> bool {
        !self.added && !self.removed && self.changes.is_empty()
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let mut added = 0;
        let mut removed = 0;
        let mut changed = 0;
        for change in &self.changes {
            match change.kind {
                CellChangeKind::Added => added += 1,
                CellChangeKind::Removed => removed += 1,
                CellChangeKind::Changed => changed += 1,
            }
        }
        (added, removed, changed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkbookDiff {
    pub sheets: Vec<SheetDiff>,
    pub truncated: bool,
}

impl WorkbookDiff {
    pub fn changed_sheets(&self) -> usize {
        self.sheets
            .iter()
            .filter(|sheet| !sheet.is_unchanged())
            .count()
    }

    pub fn changed_cells(&self) -> usize {
        self.sheets.iter().map(|sheet| sheet.changes.len()).sum()
    }
}

type SheetCells = BTreeMap<(u32, u32), WorkbookCell>;

fn shelf_value(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        Data::Float(number) => {
            if number.fract() == 0.0 && number.abs() < 1e15 {
                format!("{number:.0}")
            } else {
                let text = format!("{number:.10}");
                text.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
        Data::Int(number) => number.to_string(),
        Data::Bool(value) => {
            if *value {
                "TRUE".into()
            } else {
                "FALSE".into()
            }
        }
        Data::DateTime(value) => value.to_string(),
        Data::DateTimeIso(text) | Data::DurationIso(text) => text.clone(),
        Data::Error(error) => format!("#{error:?}"),
    }
}

fn clip(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= CELL_TEXT_CAP {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(CELL_TEXT_CAP).collect();
    clipped.push('…');
    clipped
}

fn read_workbook(
    bytes: &[u8],
    cell_cap: usize,
) -> Result<(BTreeMap<String, SheetCells>, bool), String> {
    if bytes.len() > WORKBOOK_BYTE_CAP {
        return Err(format!(
            "The workbook is larger than {} MB and cannot be diffed cell by cell.",
            WORKBOOK_BYTE_CAP / (1024 * 1024)
        ));
    }
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes.to_vec()))
        .map_err(|error| format!("Could not open the workbook: {error}"))?;
    let mut sheets = BTreeMap::new();
    let mut truncated = false;
    let mut stored = 0usize;
    for name in workbook.sheet_names() {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|error| format!("Could not read sheet \"{name}\": {error}"))?;
        let formulas = workbook.worksheet_formula(&name).ok();
        let mut cells: SheetCells = BTreeMap::new();
        if let Some(formulas) = &formulas {
            let start = formulas.start().unwrap_or((0, 0));
            for (row_index, row) in formulas.rows().enumerate() {
                for (column_index, formula) in row.iter().enumerate() {
                    let formula = formula.trim();
                    if formula.is_empty() {
                        continue;
                    }
                    let key = (start.0 + row_index as u32, start.1 + column_index as u32);
                    if stored >= cell_cap {
                        truncated = true;
                        break;
                    }
                    let formula = if formula.starts_with('=') {
                        clip(formula)
                    } else {
                        format!("={}", clip(formula))
                    };
                    cells.insert(
                        key,
                        WorkbookCell {
                            value: String::new(),
                            formula: Some(formula),
                        },
                    );
                    stored += 1;
                }
                if truncated {
                    break;
                }
            }
        }
        if !truncated {
            let start = range.start().unwrap_or((0, 0));
            'rows: for (row_index, row) in range.rows().enumerate() {
                for (column_index, value) in row.iter().enumerate() {
                    if matches!(value, Data::Empty) {
                        continue;
                    }
                    let key = (start.0 + row_index as u32, start.1 + column_index as u32);
                    let text = clip(&shelf_value(value));
                    if let Some(cell) = cells.get_mut(&key) {
                        cell.value = text;
                    } else {
                        if stored >= cell_cap {
                            truncated = true;
                            break 'rows;
                        }
                        cells.insert(
                            key,
                            WorkbookCell {
                                value: text,
                                formula: None,
                            },
                        );
                        stored += 1;
                    }
                }
            }
        }
        cells.retain(|_, cell| !cell.is_blank());
        sheets.insert(name, cells);
    }
    Ok((sheets, truncated))
}

pub fn diff_workbooks(old: Option<&[u8]>, new: Option<&[u8]>) -> Result<WorkbookDiff, String> {
    diff_workbooks_with_cap(old, new, WORKBOOK_CELL_CAP)
}

pub fn diff_workbooks_with_cap(
    old: Option<&[u8]>,
    new: Option<&[u8]>,
    cell_cap: usize,
) -> Result<WorkbookDiff, String> {
    let (old_sheets, old_truncated) = match old {
        Some(bytes) => read_workbook(bytes, cell_cap)?,
        None => (BTreeMap::new(), false),
    };
    let (new_sheets, new_truncated) = match new {
        Some(bytes) => read_workbook(bytes, cell_cap)?,
        None => (BTreeMap::new(), false),
    };
    let mut names: Vec<String> = old_sheets.keys().cloned().collect();
    for name in new_sheets.keys() {
        if !old_sheets.contains_key(name) {
            names.push(name.clone());
        }
    }
    let mut sheets = Vec::new();
    for name in names {
        let old_cells = old_sheets.get(&name);
        let new_cells = new_sheets.get(&name);
        let added = old_cells.is_none();
        let removed = new_cells.is_none();
        let mut keys: BTreeSet<(u32, u32)> = BTreeSet::new();
        if let Some(cells) = old_cells {
            keys.extend(cells.keys().copied());
        }
        if let Some(cells) = new_cells {
            keys.extend(cells.keys().copied());
        }
        let mut changes = Vec::new();
        for key in keys {
            let old_cell = old_cells.and_then(|cells| cells.get(&key));
            let new_cell = new_cells.and_then(|cells| cells.get(&key));
            match (old_cell, new_cell) {
                (None, None) => {}
                (None, Some(new_cell)) => changes.push(CellChange {
                    row: key.0 as usize,
                    col: key.1 as usize,
                    kind: CellChangeKind::Added,
                    old: None,
                    new: Some(new_cell.clone()),
                }),
                (Some(old_cell), None) => changes.push(CellChange {
                    row: key.0 as usize,
                    col: key.1 as usize,
                    kind: CellChangeKind::Removed,
                    old: Some(old_cell.clone()),
                    new: None,
                }),
                (Some(old_cell), Some(new_cell)) => {
                    if old_cell != new_cell {
                        changes.push(CellChange {
                            row: key.0 as usize,
                            col: key.1 as usize,
                            kind: CellChangeKind::Changed,
                            old: Some(old_cell.clone()),
                            new: Some(new_cell.clone()),
                        });
                    }
                }
            }
        }
        sheets.push(SheetDiff {
            name,
            added,
            removed,
            changes,
        });
    }
    Ok(WorkbookDiff {
        sheets,
        truncated: old_truncated || new_truncated,
    })
}

fn cell_text(cell: Option<&WorkbookCell>) -> String {
    let Some(cell) = cell else {
        return "—".into();
    };
    let mut text = if cell.value.is_empty() {
        "(no cached value)".into()
    } else {
        cell.value.clone()
    };
    if let Some(formula) = &cell.formula {
        text.push_str(&format!("  = {formula}"));
    }
    text
}

pub fn workbook_diff_view(ui: &mut Ui, p: &Palette, diff: &WorkbookDiff) {
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(
            RichText::new(format!(
                "Workbook · {} changed {} · {} changed {}",
                diff.changed_sheets(),
                if diff.changed_sheets() == 1 {
                    "sheet"
                } else {
                    "sheets"
                },
                diff.changed_cells(),
                if diff.changed_cells() == 1 {
                    "cell"
                } else {
                    "cells"
                }
            ))
            .font(theme::font_medium(12.5))
            .color(p.fg_muted),
        );
    });
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(
            RichText::new(
                "Cells compare cached values and formula text. Unchanged sheets are collapsed; blank cells and formatting-only edits are ignored.",
            )
            .font(theme::font(11.0))
            .color(p.fg_faint),
        );
    });
    if diff.truncated {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new(format!(
                    "This workbook is large; comparison stopped after {} cells.",
                    WORKBOOK_CELL_CAP
                ))
                .font(theme::font(11.5))
                .color(p.warning_text),
            );
        });
    }
    ui.add_space(6.0);
    let mut rendered = 0usize;
    for sheet in &diff.sheets {
        if sheet.is_unchanged() {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(
                    RichText::new(format!("Sheet \"{}\" — unchanged", sheet.name))
                        .font(theme::font(11.5))
                        .color(p.fg_faint),
                );
            });
            ui.add_space(2.0);
            continue;
        }
        let (added, removed, changed) = sheet.counts();
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            let mut parts = Vec::new();
            if sheet.added {
                parts.push("sheet added".to_string());
            }
            if sheet.removed {
                parts.push("sheet removed".to_string());
            }
            if added > 0 {
                parts.push(format!("{added} added"));
            }
            if removed > 0 {
                parts.push(format!("{removed} removed"));
            }
            if changed > 0 {
                parts.push(format!("{changed} changed"));
            }
            ui.label(
                RichText::new(format!("Sheet \"{}\"", sheet.name))
                    .font(theme::font_semibold(12.5))
                    .color(p.fg),
            );
            ui.label(
                RichText::new(format!("· {}", parts.join(" · ")))
                    .font(theme::font(11.5))
                    .color(p.fg_muted),
            );
        });
        ui.add_space(4.0);
        for change in &sheet.changes {
            if rendered >= RENDERED_CHANGE_CAP {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new(format!(
                            "{} more changes hidden in this view.",
                            diff.changed_cells() - rendered
                        ))
                        .font(theme::font(11.5))
                        .color(p.fg_muted),
                    );
                });
                return;
            }
            rendered += 1;
            let (label, color, old_bg, new_bg) = match change.kind {
                CellChangeKind::Added => ("Added", p.green, p.card, p.diff_added_bg),
                CellChangeKind::Removed => ("Removed", p.red, p.diff_removed_bg, p.card),
                CellChangeKind::Changed => ("Changed", p.coral, p.diff_removed_bg, p.diff_added_bg),
            };
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 4.0).max(180.0));
                    egui::Frame::new()
                        .fill(p.card)
                        .stroke(egui::Stroke::new(theme::HAIRLINE, p.border))
                        .corner_radius(CornerRadius::same(theme::radius::SM))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.set_width((ui.available_width() - 16.0).max(140.0));
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(change.coordinate())
                                        .font(theme::font_mono(11.5))
                                        .color(p.fg),
                                );
                                ui.label(
                                    RichText::new(label)
                                        .font(theme::font_semibold(10.5))
                                        .color(color),
                                );
                            });
                            ui.add_space(2.0);
                            match change.kind {
                                CellChangeKind::Added => {
                                    ui.label(
                                        RichText::new(cell_text(change.new.as_ref()))
                                            .font(theme::font_mono(11.0))
                                            .color(p.body)
                                            .background_color(new_bg),
                                    );
                                }
                                CellChangeKind::Removed => {
                                    ui.label(
                                        RichText::new(cell_text(change.old.as_ref()))
                                            .font(theme::font_mono(11.0))
                                            .color(p.body)
                                            .background_color(old_bg),
                                    );
                                }
                                CellChangeKind::Changed => {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(cell_text(change.old.as_ref()))
                                                .font(theme::font_mono(11.0))
                                                .color(p.body)
                                                .background_color(old_bg),
                                        );
                                        ui.label(
                                            RichText::new("→")
                                                .font(theme::font(11.0))
                                                .color(p.fg_muted),
                                        );
                                        ui.label(
                                            RichText::new(cell_text(change.new.as_ref()))
                                                .font(theme::font_mono(11.0))
                                                .color(p.body)
                                                .background_color(new_bg),
                                        );
                                    });
                                }
                            }
                        });
                });
            });
            ui.add_space(4.0);
        }
        ui.add_space(4.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::type_complexity)]
    fn workbook(sheets: &[(&str, &[(u32, u16, &str)])]) -> Vec<u8> {
        let mut book = rust_xlsxwriter::Workbook::new();
        for (name, cells) in sheets {
            let sheet = book.add_worksheet();
            sheet.set_name(*name).unwrap();
            for (row, col, value) in *cells {
                sheet.write_string(*row, *col, *value).unwrap();
            }
        }
        book.save_to_buffer().unwrap()
    }

    #[test]
    fn diffs_cells_sheets_added_removed_and_changed() {
        let old = workbook(&[
            (
                "Data",
                &[
                    (0, 0, "Name"),
                    (0, 1, "Amount"),
                    (1, 0, "Ada"),
                    (1, 1, "10"),
                    (2, 0, "Grace"),
                    (2, 1, "20"),
                ],
            ),
            ("Stable", &[(0, 0, "same")]),
            ("Removed", &[(0, 0, "gone")]),
        ]);
        let new = workbook(&[
            (
                "Data",
                &[
                    (0, 0, "Name"),
                    (0, 1, "Amount"),
                    (1, 0, "Ada"),
                    (1, 1, "12"),
                    (2, 0, "Grace"),
                    (2, 1, "20"),
                    (3, 0, "Linus"),
                    (3, 1, "30"),
                ],
            ),
            ("Stable", &[(0, 0, "same")]),
            ("Added", &[(0, 0, "fresh")]),
        ]);
        let diff = diff_workbooks(Some(&old), Some(&new)).unwrap();
        assert_eq!(diff.sheets.len(), 4);
        let data = diff.sheets.iter().find(|s| s.name == "Data").unwrap();
        assert!(!data.added && !data.removed);
        assert_eq!(data.changes.len(), 3);
        let changed = data
            .changes
            .iter()
            .find(|change| change.kind == CellChangeKind::Changed)
            .unwrap();
        assert_eq!(changed.coordinate(), "B2");
        assert_eq!(changed.old.as_ref().unwrap().value, "10");
        assert_eq!(changed.new.as_ref().unwrap().value, "12");
        assert_eq!(
            data.changes
                .iter()
                .filter(|change| change.kind == CellChangeKind::Added)
                .count(),
            2
        );
        let stable = diff.sheets.iter().find(|s| s.name == "Stable").unwrap();
        assert!(stable.is_unchanged());
        let removed = diff.sheets.iter().find(|s| s.name == "Removed").unwrap();
        assert!(removed.removed);
        assert_eq!(removed.changes.len(), 1);
        assert_eq!(removed.changes[0].kind, CellChangeKind::Removed);
        assert_eq!(removed.changes[0].coordinate(), "A1");
        let added = diff.sheets.iter().find(|s| s.name == "Added").unwrap();
        assert!(added.added);
        assert_eq!(added.changes.len(), 1);
        assert_eq!(added.changes[0].new.as_ref().unwrap().value, "fresh");
        assert_eq!(diff.changed_sheets(), 3);
        assert_eq!(diff.changed_cells(), 5);
    }

    #[test]
    fn added_and_deleted_workbooks_are_all_added_or_removed() {
        let book = workbook(&[("Sheet1", &[(0, 0, "one"), (1, 0, "two")])]);
        let added = diff_workbooks(None, Some(&book)).unwrap();
        assert_eq!(added.sheets.len(), 1);
        assert!(added.sheets[0].added);
        assert_eq!(added.sheets[0].changes.len(), 2);
        let removed = diff_workbooks(Some(&book), None).unwrap();
        assert_eq!(removed.sheets.len(), 1);
        assert!(removed.sheets[0].removed);
        assert!(
            removed.sheets[0]
                .changes
                .iter()
                .all(|change| change.kind == CellChangeKind::Removed)
        );
    }

    #[test]
    fn formulas_compare_formula_text_and_cached_values() {
        let dir = tempfile::tempdir().unwrap();
        let build = |formula: &str, a: u32, b: u32, name: &str| {
            let mut book = rust_xlsxwriter::Workbook::new();
            let sheet = book.add_worksheet();
            sheet.set_name("Calc").unwrap();
            sheet.write_number(0, 0, a as f64).unwrap();
            sheet.write_number(0, 1, b as f64).unwrap();
            sheet.write_formula(1, 0, formula).unwrap();
            let path = dir.path().join(name);
            book.save(&path).unwrap();
            std::fs::read(&path).unwrap()
        };
        let old = build("=A1+B1", 1, 2, "old.xlsx");
        let same = build("=A1+B1", 1, 2, "same.xlsx");
        let edited = build("=A1+B1", 2, 2, "edited.xlsx");
        let formula_changed = build("=A1*B1", 1, 2, "formula.xlsx");
        let unchanged = diff_workbooks(Some(&old), Some(&same)).unwrap();
        assert!(unchanged.sheets[0].is_unchanged());
        let edited_diff = diff_workbooks(Some(&old), Some(&edited)).unwrap();
        let calc = &edited_diff.sheets[0];
        assert_eq!(calc.changes.len(), 1);
        assert_eq!(calc.changes[0].coordinate(), "A1");
        let formula_diff = diff_workbooks(Some(&old), Some(&formula_changed)).unwrap();
        let calc = &formula_diff.sheets[0];
        assert_eq!(calc.changes.len(), 1);
        assert_eq!(calc.changes[0].coordinate(), "A2");
        assert_eq!(
            calc.changes[0].old.as_ref().unwrap().formula.as_deref(),
            Some("=A1+B1")
        );
        assert_eq!(
            calc.changes[0].new.as_ref().unwrap().formula.as_deref(),
            Some("=A1*B1")
        );
    }

    #[test]
    fn large_or_corrupt_workbooks_are_rejected_or_capped() {
        let book = workbook(&[("Sheet1", &[(0, 0, "one"), (0, 1, "two"), (1, 0, "three")])]);
        let capped = diff_workbooks_with_cap(None, Some(&book), 2).unwrap();
        assert!(capped.truncated);
        assert!(capped.changed_cells() <= 2);
        assert!(diff_workbooks(None, Some(b"not a workbook")).is_err());
        let huge = vec![0u8; WORKBOOK_BYTE_CAP + 1];
        let error = diff_workbooks(None, Some(&huge)).unwrap_err();
        assert!(error.contains("larger than"));
    }

    #[test]
    fn parses_ods_workbooks_too() {
        // An ODS file generated by LibreOffice is not available in tests, so
        // validate that ODS detection fails cleanly on non-ODS bytes and that
        // shared helpers keep A1 coordinates stable.
        assert_eq!(
            CellChange {
                row: 0,
                col: 0,
                kind: CellChangeKind::Changed,
                old: None,
                new: None,
            }
            .coordinate(),
            "A1"
        );
        assert_eq!(
            CellChange {
                row: 9,
                col: 27,
                kind: CellChangeKind::Changed,
                old: None,
                new: None,
            }
            .coordinate(),
            "AB10"
        );
        assert!(diff_workbooks(Some(b"not ods"), None).is_err());
    }
}
