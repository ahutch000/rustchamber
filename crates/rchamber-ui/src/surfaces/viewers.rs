use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use calamine::{Reader as CalamineReader, open_workbook_auto};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Label, Layout, Margin, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2,
};
use egui_extras::{Column, TableBuilder};
use parquet::basic::ConvertedType;
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::Field;
use quick_xml::escape::unescape;
use quick_xml::events::Event;
use quick_xml::{Reader as XmlReader, XmlVersion};
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use zip::ZipArchive;

use crate::icons::{self, Icon};
use crate::markdown::Markdown;
use crate::surfaces;
use crate::theme::{self, Palette};
use crate::widgets;

mod delimited;
mod selection;
pub use selection::*;

const SQL_ROW_CAP: usize = 500;
const PARQUET_ROW_CAP: usize = 200;
const OFFICE_ROW_CAP: usize = 200;
const OFFICE_COL_CAP: usize = 60;
const OFFICE_XML_BYTES: usize = 16 * 1024 * 1024;
const ZIP_ENTRY_CAP: usize = 20_000;
const ZIP_PREVIEW_BYTES: usize = 1024 * 1024;
const NOTEBOOK_BYTES: usize = 8 * 1024 * 1024;
const NOTEBOOK_CELL_CAP: usize = 500;
const DOC_TEXT_CAP: usize = 2_000_000;
const CELL_CHARS: usize = 300;
const EXPORT_ROWS: usize = 1_048_576;
const EXPORT_COLS: usize = 16_384;

const TABLE_ROW_HEIGHT: f32 = 22.0;
const TABLE_HEADER_HEIGHT: f32 = 24.0;
const SELECTION_BAR_HEIGHT: f32 = 34.0;

/// What a viewer asks the shell to do after rendering a frame.
#[derive(Clone, Debug, Default)]
pub struct ViewerOutput {
    /// Attach this context snippet to the active composer.
    pub attach: Option<ContextSnippet>,
    /// Copy this text to the clipboard.
    pub copy: Option<String>,
    /// Present when the viewer's selection snapshot changed this frame.
    /// `Some(None)` means the selection was cleared.
    pub selection_update: Option<Option<Arc<ViewerSelection>>>,
}

/// Text bundle handed to `attachments::context_attachment`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextSnippet {
    pub text: String,
    pub name: String,
    pub description: String,
}

pub fn supported(path: &str) -> bool {
    matches!(
        extension(path).as_str(),
        "db" | "sqlite"
            | "sqlite3"
            | "parquet"
            | "zip"
            | "ipynb"
            | "xlsx"
            | "xls"
            | "xlsb"
            | "ods"
            | "docx"
            | "pptx"
            | "csv"
            | "tsv"
            | "tab"
            | "psv"
    )
}

pub fn is_csv(path: &str) -> bool {
    extension(path) == "csv"
}

pub fn show(ui: &mut Ui, p: &Palette, path: &str, local: &Path) -> ViewerOutput {
    let mut output = ViewerOutput::default();
    let current: Option<Arc<ViewerSelection>> = match extension(path).as_str() {
        "db" | "sqlite" | "sqlite3" => sqlite_view(ui, p, path, local, &mut output),
        "parquet" => parquet_view(ui, p, path, local, &mut output),
        "zip" => {
            zip_view(ui, p, path, local);
            None
        }
        "ipynb" => notebook_view(ui, p, path, local, &mut output),
        "xlsx" | "xls" | "xlsb" | "ods" => workbook_view(ui, p, path, local, &mut output),
        "docx" => docx_view(ui, p, path, local, &mut output),
        "pptx" => pptx_view(ui, p, path, local, &mut output),
        "csv" | "tsv" | "tab" | "psv" => delimited_view(ui, p, path, local, &mut output),
        _ => {
            error_view(
                ui,
                p,
                "Preview unavailable",
                "This file type has no viewer.",
            );
            None
        }
    };
    let exposed_id = Id::unique("viewers-exposed-selection");
    let exposed = ui
        .ctx()
        .data(|data| data.get_temp::<Option<Arc<ViewerSelection>>>(exposed_id))
        .flatten();
    if exposed != current {
        ui.ctx()
            .data_mut(|data| data.insert_temp(exposed_id, current.clone()));
        output.selection_update = Some(current);
    }
    output
}

/// Stores the selection snapshot JSON that extensions and later phases read
/// through [`current_selection_json`].
pub fn store_current_selection(ctx: &egui::Context, selection: Option<&ViewerSelection>) {
    let id = Id::unique("viewers-current-selection");
    match selection.and_then(|selection| serde_json::to_string(selection).ok()) {
        Some(json) => {
            ctx.data_mut(|data| {
                data.insert_temp(id, json);
            });
        }
        None => {
            ctx.data_mut(|data| {
                data.remove::<String>(id);
            });
        }
    }
}

/// The current viewer selection snapshot as camelCase JSON, if any viewer has
/// an active selection. Extensions use the same snapshot.
pub fn current_selection_json(ctx: &egui::Context) -> Option<String> {
    ctx.data(|data| data.get_temp::<String>(Id::unique("viewers-current-selection")))
}

/// Clears the snapshot and the viewer's exposed marker when a non-viewer file
/// is active.
pub fn clear_current_selection(ctx: &egui::Context) {
    store_current_selection(ctx, None);
    ctx.data_mut(|data| {
        data.remove::<Option<Arc<ViewerSelection>>>(Id::unique("viewers-exposed-selection"));
    });
}

pub fn export_csv(path: &Path) -> Result<PathBuf, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let rows = parse_csv(&text);
    if rows.len() > EXPORT_ROWS {
        return Err(format!(
            "The CSV has more than {EXPORT_ROWS} rows and cannot be exported to Excel."
        ));
    }
    if rows.iter().any(|row| row.len() > EXPORT_COLS) {
        return Err(format!(
            "The CSV has more than {EXPORT_COLS} columns and cannot be exported to Excel."
        ));
    }
    let target = unique_export_path(path, |candidate| candidate.exists());
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let sheet = workbook.add_worksheet();
    for (row_index, row) in rows.iter().enumerate() {
        for (column_index, value) in row.iter().enumerate() {
            let row_index = row_index as u32;
            let column_index = column_index as u16;
            if let Some(number) = csv_number(value) {
                sheet
                    .write_number(row_index, column_index, number)
                    .map_err(|error| error.to_string())?;
            } else {
                sheet
                    .write_string(row_index, column_index, value)
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    workbook
        .save(&target)
        .map_err(|error| format!("Could not write {}: {error}", target.display()))?;
    Ok(target)
}

/// Parses a CSV cell as a number only when the parsed value prints back
/// identically. That keeps IDs with leading zeros (`00123`), 16+ digit
/// integers beyond 2^53 (`9007199254740993`) and explicit formatting (`1.50`)
/// as text instead of silently changing their value or precision in Excel.
fn csv_number(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    let number = trimmed.parse::<f64>().ok()?;
    if !number.is_finite() {
        return None;
    }
    (number.to_string() == trimmed).then_some(number)
}

fn sqlite_view(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    local: &Path,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    let stamp = file_stamp(local);
    let tables_id = Id::unique(("viewers-sqlite-tables", path, stamp));
    let tables = match load_cached(ui.ctx(), tables_id, || sqlite_tables(local)) {
        Loaded::Ready(tables) => tables,
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read database", &error);
            return None;
        }
    };
    if tables.is_empty() {
        viewer_header(ui, p, "SQLite database", "no tables");
        empty_note(ui, p, "This database has no tables or views.");
        return None;
    }
    let selected_id = Id::unique(("viewers-sqlite-selected", path));
    let mut selected = selected_index(ui.ctx(), selected_id, tables.len());
    let meta = format!("SQLite · {} tables · click cells to attach", tables.len());
    if let Some(index) = section_strip(ui, p, ("sqlite", path), &tables, &mut selected, &meta) {
        selected = index;
        ui.ctx()
            .data_mut(|data| data.insert_temp(selected_id, selected));
    }
    let table = &tables[selected];
    let page_id = Id::unique(("viewers-sqlite-page", path, table, stamp));
    match load_cached(ui.ctx(), page_id, || sqlite_page(local, table)) {
        Loaded::Ready(page) => {
            if page.rows.is_empty() {
                empty_note(ui, p, "This table has no rows.");
            }
            let binding = TableMeta {
                source: "sqlite",
                path,
                table: Some(table),
                sheet: None,
                preview_cap: SQL_ROW_CAP,
                row_offset: 0,
                col_offset: 0,
                note: None,
            };
            let content_hash = table_content_hash(&page.headers, &page.rows);
            selectable_data_table(
                ui,
                p,
                ("sqlite-page", path, table, stamp, content_hash),
                &page.headers,
                &page.rows,
                &binding,
                None,
                output,
            )
        }
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read table", &error);
            None
        }
    }
}

fn sqlite_open(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("Could not open the database read-only: {error}"))
}

fn sqlite_tables(path: &Path) -> Result<Vec<String>, String> {
    let connection = sqlite_open(path)?;
    let mut statement = connection
        .prepare(
            "SELECT name FROM sqlite_master \
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .map_err(|error| format!("Could not list tables: {error}"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| format!("Could not list tables: {error}"))?;
    let mut tables = Vec::new();
    for row in rows {
        match row {
            Ok(name) => tables.push(name),
            Err(error) => return Err(format!("Could not list tables: {error}")),
        }
    }
    Ok(tables)
}

fn sqlite_page(path: &Path, table: &str) -> Result<TablePage, String> {
    let connection = sqlite_open(path)?;
    let sql = format!(
        "SELECT * FROM {} LIMIT {SQL_ROW_CAP}",
        quote_identifier(table)
    );
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| format!("Could not read {table}: {error}"))?;
    let headers: Vec<String> = statement
        .column_names()
        .map(|name| name.to_string())
        .collect();
    let column_count = statement.column_count();
    let mut query = statement
        .query([])
        .map_err(|error| format!("Could not read {table}: {error}"))?;
    let mut rows = Vec::new();
    while let Some(row) = query
        .next()
        .map_err(|error| format!("Could not read {table}: {error}"))?
    {
        let mut cells = Vec::with_capacity(column_count);
        for index in 0..column_count {
            let value = row
                .get_ref(index)
                .map_err(|error| format!("Could not read {table}: {error}"))?;
            cells.push(sqlite_cell(value));
        }
        rows.push(cells);
    }
    Ok(TablePage {
        headers,
        rows,
        row_offset: 0,
        col_offset: 0,
    })
}

fn sqlite_cell(value: ValueRef<'_>) -> String {
    match value {
        ValueRef::Null => "NULL".to_string(),
        ValueRef::Integer(value) => value.to_string(),
        ValueRef::Real(value) => value.to_string(),
        ValueRef::Text(value) => clip_cell(&String::from_utf8_lossy(value)),
        ValueRef::Blob(value) => format!("<blob {} bytes>", value.len()),
    }
}

fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn parquet_view(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    local: &Path,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    let stamp = file_stamp(local);
    let id = Id::unique(("viewers-parquet", path, stamp));
    let data = match load_cached(ui.ctx(), id, || parquet_data(local)) {
        Loaded::Ready(data) => data,
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read Parquet file", &error);
            return None;
        }
    };
    let meta = format!(
        "Parquet · {} columns · first {} rows · drag cells, Shift+click extends",
        data.columns.len(),
        PARQUET_ROW_CAP
    );
    viewer_header(ui, p, "Parquet", &meta);
    let columns_id = Id::unique(("viewers-parquet-columns", path, stamp));
    let mut enabled: Vec<bool> = ui
        .ctx()
        .data(|data| data.get_temp::<Vec<bool>>(columns_id))
        .unwrap_or_default();
    if enabled.len() != data.columns.len() {
        enabled = vec![true; data.columns.len()];
    }
    if !data.columns.is_empty() {
        let mut changed = false;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("Columns · click to include in attachments")
                    .font(theme::font(11.5))
                    .color(p.fg_muted),
            );
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(8.0);
            for (index, column) in data.columns.iter().enumerate() {
                let mut label = format!("{}: {}", column.name, column.type_name);
                if !column.converted.is_empty() {
                    label.push_str(&format!(" ({})", column.converted));
                }
                let on = enabled[index];
                let response = widgets::chip(ui, &label, None, on, p).on_hover_text(if on {
                    "Included in attachments · click to exclude"
                } else {
                    "Excluded from attachments · click to include"
                });
                if response.clicked() {
                    enabled[index] = !on;
                    changed = true;
                }
            }
        });
        if changed {
            ui.ctx()
                .data_mut(|data| data.insert_temp(columns_id, enabled.clone()));
            ui.ctx().request_repaint();
        }
        ui.add_space(4.0);
        surfaces::hairline(ui, p);
    }
    if data.rows.is_empty() {
        empty_note(ui, p, "This file has no rows.");
    }
    let binding = TableMeta {
        source: "parquet",
        path,
        table: None,
        sheet: None,
        preview_cap: PARQUET_ROW_CAP,
        row_offset: 0,
        col_offset: 0,
        note: None,
    };
    let content_hash = table_content_hash(&data.headers, &data.rows);
    selectable_data_table(
        ui,
        p,
        ("parquet-page", path, stamp, content_hash),
        &data.headers,
        &data.rows,
        &binding,
        Some(&enabled),
        output,
    )
}

fn parquet_data(path: &Path) -> Result<ParquetData, String> {
    let file = File::open(path).map_err(|error| format!("Could not open the file: {error}"))?;
    let reader = SerializedFileReader::new(file)
        .map_err(|error| format!("Could not read the Parquet metadata: {error}"))?;
    let schema = reader.metadata().file_metadata().schema_descr();
    let columns: Vec<ParquetColumn> = schema
        .columns()
        .iter()
        .map(|column| {
            let converted = column.converted_type();
            ParquetColumn {
                name: column.name().to_string(),
                type_name: format!("{:?}", column.physical_type()),
                converted: if converted == ConvertedType::NONE {
                    String::new()
                } else {
                    format!("{converted:?}")
                },
            }
        })
        .collect();
    let mut headers = Vec::new();
    let mut rows = Vec::new();
    let iterator = reader
        .get_row_iter(None)
        .map_err(|error| format!("Could not read rows: {error}"))?;
    for row in iterator.take(PARQUET_ROW_CAP) {
        let row = row.map_err(|error| format!("Could not read rows: {error}"))?;
        if headers.is_empty() {
            headers = row
                .get_column_iter()
                .map(|(name, _)| name.clone())
                .collect();
        }
        rows.push(
            row.get_column_iter()
                .map(|(_, field)| parquet_cell(field))
                .collect(),
        );
    }
    if headers.is_empty() {
        headers = columns.iter().map(|column| column.name.clone()).collect();
    }
    Ok(ParquetData {
        columns,
        headers,
        rows,
    })
}

fn parquet_cell(field: &Field) -> String {
    match field {
        Field::Null => "NULL".to_string(),
        Field::Str(value) => clip_cell(value),
        Field::Bytes(value) => format!("<{} bytes>", value.data().len()),
        Field::Group(value) => format!("<group {} fields>", value.len()),
        Field::ListInternal(value) => format!("<list {} items>", value.len()),
        Field::MapInternal(value) => format!("<map {} entries>", value.len()),
        other => clip_cell(&other.to_string()),
    }
}

fn zip_view(ui: &mut Ui, p: &Palette, path: &str, local: &Path) {
    let stamp = file_stamp(local);
    let id = Id::unique(("viewers-zip", path, stamp));
    let data = match load_cached(ui.ctx(), id, || zip_entries(local)) {
        Loaded::Ready(data) => data,
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read ZIP archive", &error);
            return;
        }
    };
    let total: u64 = data.entries.iter().map(|entry| entry.size).sum();
    let mut meta = format!(
        "ZIP · {} entries · {}",
        data.entries.len(),
        human_bytes(total)
    );
    if data.truncated {
        meta.push_str(&format!(" · first {ZIP_ENTRY_CAP}"));
    }
    viewer_header(ui, p, "ZIP archive", &meta);
    if data.entries.is_empty() {
        empty_note(ui, p, "This archive is empty.");
        return;
    }
    let selected_id = Id::unique(("viewers-zip-selected", path));
    let mut selected: Option<(usize, String)> = ui
        .ctx()
        .data(|data| data.get_temp::<Option<(usize, String)>>(selected_id))
        .flatten();
    if let Some((index, _)) = &selected
        && *index >= data.entries.len()
    {
        selected = None;
    }
    let available = ui.available_height();
    let list_height = if selected.is_some() {
        (available * 0.45).clamp(120.0, (available - 100.0).max(120.0))
    } else {
        available.max(80.0)
    };
    let mut clicked = None;
    let mut close = false;
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), list_height),
        Layout::top_down(Align::Min),
        |ui| {
            let widths = [
                Column::remainder().at_least(160.0).clip(true),
                Column::initial(84.0).at_least(64.0).clip(true),
                Column::initial(84.0).at_least(64.0).clip(true),
                Column::initial(146.0).at_least(110.0).clip(true),
            ];
            TableBuilder::new(ui)
                .id_salt(("viewers-zip-table", path))
                .striped(true)
                .resizable(true)
                .sense(Sense::click())
                .cell_layout(Layout::left_to_right(Align::Center))
                .columns(widths[0], 1)
                .columns(widths[1], 1)
                .columns(widths[2], 1)
                .columns(widths[3], 1)
                .header(TABLE_HEADER_HEIGHT, |mut header| {
                    for label in ["Name", "Size", "Compressed", "Modified"] {
                        header.col(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(label)
                                        .font(theme::font_semibold(11.5))
                                        .color(p.fg_muted),
                                )
                                .truncate(),
                            );
                        });
                    }
                })
                .body(|body| {
                    body.rows(TABLE_ROW_HEIGHT, data.entries.len(), |mut row| {
                        let index = row.index();
                        let entry = &data.entries[index];
                        if let Some((selected_index, _)) = &selected {
                            row.set_selected(*selected_index == index);
                        }
                        row.col(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(&entry.name)
                                        .font(theme::font_mono(11.5))
                                        .color(if entry.is_dir { p.fg_muted } else { p.body }),
                                )
                                .truncate(),
                            );
                        });
                        row.col(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(if entry.is_dir {
                                        String::new()
                                    } else {
                                        human_bytes(entry.size)
                                    })
                                    .font(theme::font(11.5))
                                    .color(p.fg_muted),
                                )
                                .truncate(),
                            );
                        });
                        row.col(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(if entry.is_dir {
                                        String::new()
                                    } else {
                                        human_bytes(entry.compressed)
                                    })
                                    .font(theme::font(11.5))
                                    .color(p.fg_muted),
                                )
                                .truncate(),
                            );
                        });
                        row.col(|ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(entry.modified.clone().unwrap_or_default())
                                        .font(theme::font(11.5))
                                        .color(p.fg_muted),
                                )
                                .truncate(),
                            );
                        });
                        if row.response().clicked() && !entry.is_dir {
                            clicked = Some((index, entry.name.clone()));
                        }
                    });
                });
        },
    );
    if let Some((index, name)) = clicked {
        if selected
            .as_ref()
            .is_some_and(|(current, _)| *current == index)
        {
            selected = None;
        } else {
            selected = Some((index, name));
        }
        ui.ctx()
            .data_mut(|data| data.insert_temp(selected_id, selected.clone()));
    }
    let Some((index, name)) = selected else {
        return;
    };
    surfaces::hairline(ui, p);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
    let close_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 16.0, rect.center().y),
        Vec2::splat(22.0),
    );
    let close_response = ui.interact(
        close_rect,
        ui.scope_id().with("zip-preview-close"),
        Sense::click(),
    );
    icons::paint(
        ui,
        Icon::Close,
        Rect::from_center_size(close_rect.center(), Vec2::splat(11.0)),
        if close_response.hovered() {
            p.fg
        } else {
            p.fg_muted
        },
    );
    if close_response.clicked() {
        close = true;
    }
    let galley = surfaces::truncated_galley(
        ui,
        name,
        theme::font_mono(12.0),
        p.fg_muted,
        (rect.width() - 56.0).max(40.0),
    );
    ui.painter().galley(
        Pos2::new(rect.left() + 12.0, rect.center().y - galley.size().y * 0.5),
        galley,
        p.fg_muted,
    );
    if close {
        ui.ctx()
            .data_mut(|data| data.insert_temp(selected_id, Option::<(usize, String)>::None));
        return;
    }
    let archive_index = data
        .entries
        .get(index)
        .map(|entry| entry.index)
        .unwrap_or(index);
    let preview_id = Id::unique(("viewers-zip-preview", path, archive_index, stamp));
    match load_cached(ui.ctx(), preview_id, || zip_preview(local, archive_index)) {
        Loaded::Ready(preview) => {
            if preview.binary {
                empty_note(
                    ui,
                    p,
                    &format!("Binary entry · {}", human_bytes(preview.size)),
                );
            } else {
                ScrollArea::both()
                    .id_salt(("viewers-zip-preview-scroll", path, index))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.add(
                                Label::new(
                                    RichText::new(&preview.text)
                                        .font(theme::font_mono(11.5))
                                        .color(p.body),
                                )
                                .selectable(true),
                            );
                        });
                        if preview.truncated {
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new(format!(
                                        "Showing the first {}",
                                        human_bytes(ZIP_PREVIEW_BYTES as u64)
                                    ))
                                    .font(theme::font(12.0))
                                    .color(p.fg_muted),
                                );
                            });
                        }
                    });
            }
        }
        Loaded::Failed(error) => error_view(ui, p, "Could not read archive entry", &error),
    }
}

fn zip_entries(path: &Path) -> Result<ZipData, String> {
    let file = File::open(path).map_err(|error| format!("Could not open the archive: {error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("Could not read the archive: {error}"))?;
    let truncated = archive.len() > ZIP_ENTRY_CAP;
    let mut entries = Vec::with_capacity(archive.len().min(ZIP_ENTRY_CAP));
    for index in 0..archive.len().min(ZIP_ENTRY_CAP) {
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        entries.push(ZipEntryInfo {
            index,
            name: zip_entry_name(entry.name(), entry.is_dir()),
            size: entry.size(),
            compressed: entry.compressed_size(),
            modified: entry.last_modified().map(|value| value.to_string()),
            is_dir: entry.is_dir(),
        });
    }
    Ok(ZipData { entries, truncated })
}

fn zip_entry_name(name: &str, is_dir: bool) -> String {
    if is_dir && !name.ends_with('/') {
        format!("{name}/")
    } else {
        name.to_string()
    }
}

fn zip_preview(path: &Path, index: usize) -> Result<ZipPreview, String> {
    let file = File::open(path).map_err(|error| format!("Could not open the archive: {error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("Could not read the archive: {error}"))?;
    let entry = archive
        .by_index(index)
        .map_err(|error| format!("Could not read the entry: {error}"))?;
    let size = entry.size();
    let mut bytes = Vec::new();
    entry
        .take((ZIP_PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read the entry: {error}"))?;
    let truncated = bytes.len() > ZIP_PREVIEW_BYTES;
    bytes.truncate(ZIP_PREVIEW_BYTES);
    let binary = bytes.iter().take(1024).any(|byte| *byte == 0);
    let text = if binary {
        None
    } else {
        decode_preview(&bytes, truncated)
    };
    Ok(ZipPreview {
        text: text.clone().unwrap_or_default(),
        binary: binary || text.is_none(),
        truncated,
        size,
    })
}

fn decode_preview(bytes: &[u8], truncated: bool) -> Option<String> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some(text.to_string());
    }
    if !truncated {
        return None;
    }
    for cut in 1..=3 {
        let end = bytes.len().saturating_sub(cut);
        if let Ok(text) = std::str::from_utf8(&bytes[..end]) {
            return Some(text.to_string());
        }
    }
    None
}

fn notebook_view(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    local: &Path,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    let stamp = file_stamp(local);
    let id = Id::unique(("viewers-notebook", path, stamp));
    let data = match load_cached(ui.ctx(), id, || notebook_data(local)) {
        Loaded::Ready(data) => data,
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read notebook", &error);
            return None;
        }
    };
    let meta = format!(
        "Jupyter · {} cells · click a cell rail to attach",
        data.len()
    );
    viewer_header(ui, p, "Notebook", &meta);
    let blocks: Vec<PassageBlock> = data
        .iter()
        .enumerate()
        .map(|(index, cell)| notebook_block(index, cell))
        .collect();
    let key = Id::unique(("viewers-passage", path, "notebook", stamp));
    let mut session = PassageSession::new(ui.ctx(), key, "notebook", path, "Cell", &blocks);
    let _ = session.bar(
        ui,
        p,
        output,
        "Click a cell rail to select the cell for chat · Shift+click extends",
    );
    let shift = ui.input(|input| input.modifiers.shift);
    let mut markdown = Markdown::default();
    ScrollArea::vertical()
        .id_salt(("viewers-notebook-scroll", path))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let available = ui.available_width();
            let inner = available.clamp(240.0, 820.0);
            let side = ((available - inner) * 0.5).max(14.0);
            ui.horizontal(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_max_width(inner);
                    ui.add_space(10.0);
                    for (index, cell) in data.iter().enumerate() {
                        let inner =
                            ui.push_id(("viewers-notebook-cell", path, index), |ui| match cell {
                                NotebookCell::Markdown(text) => {
                                    markdown.show_at(
                                        ui,
                                        Id::unique(("viewers-notebook-md", path, index)),
                                        text,
                                        p,
                                    );
                                    ui.add_space(10.0);
                                }
                                NotebookCell::Code { source, outputs } => {
                                    code_cell(ui, p, path, index, source, outputs);
                                    ui.add_space(12.0);
                                }
                                NotebookCell::Raw(text) => {
                                    ui.add(
                                        Label::new(
                                            RichText::new(text)
                                                .font(theme::font_mono(11.5))
                                                .color(p.fg_muted),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(10.0);
                                }
                            });
                        let rect = inner.response.rect;
                        let selected = session.is_selected(index);
                        if selected {
                            ui.painter().rect_filled(
                                rect.expand2(Vec2::new(5.0, 3.0)),
                                CornerRadius::same(theme::radius::SM),
                                p.selection,
                            );
                        }
                        let rail = Rect::from_min_max(
                            Pos2::new(rect.left() - 18.0, rect.top()),
                            Pos2::new(rect.left() - 1.0, rect.bottom()),
                        );
                        let rail = ui.interact(
                            rail,
                            Id::unique(("viewers-notebook-rail", path, index)),
                            Sense::click(),
                        );
                        let bar = Rect::from_min_max(
                            Pos2::new(rect.left() - 11.0, rect.top() + 2.0),
                            Pos2::new(rect.left() - 8.0, rect.bottom() - 2.0),
                        );
                        let bar_color = if selected {
                            p.primary
                        } else if rail.hovered() {
                            p.fg_muted
                        } else {
                            p.wash(p.fg, 28)
                        };
                        ui.painter()
                            .rect_filled(bar, CornerRadius::same(2), bar_color);
                        if rail.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let rail = rail.on_hover_text(if selected {
                            "Selected for chat · Shift+click to extend"
                        } else {
                            "Click to select this cell for chat · Shift+click to extend"
                        });
                        if rail.clicked() {
                            session.click(index, shift);
                        }
                    }
                    ui.add_space(20.0);
                });
            });
        });
    session.finish()
}

fn notebook_block(index: usize, cell: &NotebookCell) -> PassageBlock {
    let number = index + 1;
    match cell {
        NotebookCell::Markdown(source) => PassageBlock {
            label: format!("Cell {number} (markdown)"),
            text: source.clone(),
        },
        NotebookCell::Code { source, outputs } => {
            let text = if outputs.is_empty() {
                source.clone()
            } else {
                format!("{}\n\nOutputs:\n{}", source.trim_end(), outputs.join("\n"))
            };
            PassageBlock {
                label: format!("Cell {number} (code)"),
                text,
            }
        }
        NotebookCell::Raw(source) => PassageBlock {
            label: format!("Cell {number} (raw)"),
            text: source.clone(),
        },
    }
}

fn code_cell(ui: &mut Ui, p: &Palette, path: &str, index: usize, source: &str, outputs: &[String]) {
    egui::Frame::new()
        .fill(p.code_bg)
        .corner_radius(theme::radius::TABLE)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                Label::new(
                    RichText::new(source)
                        .font(theme::font_mono(theme::TEXT_CODE))
                        .color(p.body),
                )
                .wrap()
                .selectable(true),
            );
        });
    ui.push_id(("viewers-notebook-output", path, index), |ui| {
        for output in outputs {
            egui::Frame::new()
                .fill(p.wash(p.fg, if p.dark { 7 } else { 6 }))
                .corner_radius(theme::radius::SM)
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        Label::new(
                            RichText::new(output)
                                .font(theme::font_mono(11.5))
                                .color(p.fg_muted),
                        )
                        .wrap()
                        .selectable(true),
                    );
                });
            ui.add_space(4.0);
        }
    });
}

fn notebook_data(path: &Path) -> Result<Vec<NotebookCell>, String> {
    let text = read_text_file(path, NOTEBOOK_BYTES)?;
    notebook_cells(&text)
}

fn notebook_cells(text: &str) -> Result<Vec<NotebookCell>, String> {
    let root: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("Invalid notebook JSON: {error}"))?;
    let cells = root
        .get("cells")
        .and_then(|value| value.as_array())
        .ok_or_else(|| "The notebook has no cells.".to_string())?;
    let mut result = Vec::new();
    for cell in cells.iter().take(NOTEBOOK_CELL_CAP) {
        let kind = cell
            .get("cell_type")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let source = truncate_text(
            &cell.get("source").and_then(json_text).unwrap_or_default(),
            400_000,
        );
        match kind {
            "markdown" => {
                if !source.trim().is_empty() {
                    result.push(NotebookCell::Markdown(source));
                }
            }
            "code" => {
                let outputs = cell
                    .get("outputs")
                    .and_then(|value| value.as_array())
                    .map(|outputs| {
                        outputs
                            .iter()
                            .filter_map(notebook_output)
                            .filter(|output| !output.trim().is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                result.push(NotebookCell::Code { source, outputs });
            }
            _ => {
                if !source.trim().is_empty() {
                    result.push(NotebookCell::Raw(source));
                }
            }
        }
    }
    Ok(result)
}

fn notebook_output(output: &serde_json::Value) -> Option<String> {
    output
        .get("text")
        .and_then(json_text)
        .or_else(|| {
            output
                .get("data")
                .and_then(|data| data.get("text/plain"))
                .and_then(json_text)
        })
        .map(|text| truncate_text(&text, DOC_TEXT_CAP))
}

fn json_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Array(items) => Some(
            items
                .iter()
                .filter_map(|item| item.as_str())
                .collect::<Vec<_>>()
                .join(""),
        ),
        _ => None,
    }
}

fn workbook_view(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    local: &Path,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    let stamp = file_stamp(local);
    let names_id = Id::unique(("viewers-workbook-sheets", path, stamp));
    let names = match load_cached(ui.ctx(), names_id, || workbook_sheets(local)) {
        Loaded::Ready(names) => names,
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read spreadsheet", &error);
            return None;
        }
    };
    if names.is_empty() {
        viewer_header(ui, p, "Spreadsheet", "no sheets");
        empty_note(ui, p, "This workbook has no sheets.");
        return None;
    }
    let selected_id = Id::unique(("viewers-workbook-selected", path));
    let mut selected = selected_index(ui.ctx(), selected_id, names.len());
    let meta = format!(
        "Spreadsheet · {} sheets · cells use Sheet!A1:C4 labels",
        names.len()
    );
    if let Some(index) = section_strip(ui, p, ("workbook", path), &names, &mut selected, &meta) {
        selected = index;
        ui.ctx()
            .data_mut(|data| data.insert_temp(selected_id, selected));
    }
    let sheet = &names[selected];
    let page_id = Id::unique(("viewers-workbook-page", path, sheet, stamp));
    match load_cached(ui.ctx(), page_id, || workbook_page(local, sheet)) {
        Loaded::Ready(page) => {
            if page.headers.is_empty() || page.rows.is_empty() {
                empty_note(ui, p, "This sheet is empty.");
            }
            let binding = TableMeta {
                source: "spreadsheet",
                path,
                table: None,
                sheet: Some(sheet),
                preview_cap: OFFICE_ROW_CAP,
                row_offset: page.row_offset,
                col_offset: page.col_offset,
                note: None,
            };
            let content_hash = table_content_hash(&page.headers, &page.rows);
            selectable_data_table(
                ui,
                p,
                ("workbook-page", path, sheet, stamp, content_hash),
                &page.headers,
                &page.rows,
                &binding,
                None,
                output,
            )
        }
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read sheet", &error);
            None
        }
    }
}

fn workbook_sheets(path: &Path) -> Result<Vec<String>, String> {
    let workbook = open_workbook_auto(path)
        .map_err(|error| format!("Could not open the workbook: {error}"))?;
    Ok(workbook.sheet_names())
}

fn workbook_page(path: &Path, sheet: &str) -> Result<TablePage, String> {
    let mut workbook = open_workbook_auto(path)
        .map_err(|error| format!("Could not open the workbook: {error}"))?;
    let range = workbook
        .worksheet_range(sheet)
        .map_err(|error| format!("Could not read {sheet}: {error}"))?;
    // Sheets whose used range starts below row 1 or right of column A keep
    // their absolute origin: headers and Sheet!A1 ranges must point at the
    // real cells, not at a grid renumbered from A1.
    let (row_offset, col_offset) = range
        .start()
        .map(|(row, column)| (row as usize, column as usize))
        .unwrap_or((0, 0));
    let width = range.width().min(OFFICE_COL_CAP);
    let headers: Vec<String> = (0..width)
        .map(|index| column_label(col_offset + index))
        .collect();
    let mut rows = Vec::new();
    for row in range.rows().take(OFFICE_ROW_CAP) {
        let mut cells = Vec::with_capacity(width);
        for column in 0..width {
            cells.push(
                row.get(column)
                    .map(|value| clip_cell(&value.to_string()))
                    .unwrap_or_default(),
            );
        }
        rows.push(cells);
    }
    Ok(TablePage {
        headers,
        rows,
        row_offset,
        col_offset,
    })
}

#[derive(Clone, Default)]
struct DelimitedViewState {
    query: String,
    sort: Option<(usize, bool)>,
}

fn delimited_view(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    local: &Path,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    let stamp = file_stamp(local);
    let ext = delimited::extension(path);
    let id = Id::unique(("viewers-delimited", path, stamp));
    let table = match load_cached(ui.ctx(), id, || delimited::load_delimited(local, &ext)) {
        Loaded::Ready(table) => table,
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read delimited file", &error);
            return None;
        }
    };
    if table.headers.is_empty() {
        viewer_header(ui, p, "Delimited text", "no rows");
        empty_note(ui, p, "This file has no rows to show.");
        return None;
    }
    let state_key = Id::unique(("viewers-delimited-state", path));
    let mut state: DelimitedViewState = ui
        .ctx()
        .data(|data| data.get_temp::<DelimitedViewState>(state_key))
        .unwrap_or_default();
    if let Some((column, _)) = state.sort
        && column >= table.headers.len()
    {
        state.sort = None;
    }
    let meta = format!(
        "Delimited text · {} delimiter · {} rows × {} columns · drag cells, Shift+click extends",
        table.delimiter.label(),
        table.rows.len(),
        table.headers.len()
    );
    viewer_header(ui, p, "Delimited text", &meta);
    let mut notices: Vec<String> = Vec::new();
    if table.truncated_bytes {
        notices.push(format!(
            "File is larger than {} MB; only the beginning is shown.",
            delimited::DELIMITED_BYTE_CAP / (1024 * 1024)
        ));
    }
    if table.truncated_rows {
        notices.push(format!(
            "Showing the first {} rows; the table preview is capped.",
            delimited::DELIMITED_ROW_CAP
        ));
    }
    if table.truncated_columns {
        notices.push(format!(
            "Showing the first {} columns; extra columns are hidden.",
            delimited::DELIMITED_COL_CAP
        ));
    }
    for notice in &notices {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new(notice)
                    .font(theme::font(11.5))
                    .color(p.warning_text),
            );
        });
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.allocate_ui_with_layout(
            Vec2::new(260.0_f32.min(ui.available_width()), 32.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                widgets::text_field(
                    ui,
                    &mut state.query,
                    "Filter rows…",
                    p,
                    Id::unique(("viewers-delimited-filter", path)),
                );
            },
        );
        ui.add_space(8.0);
        if (!state.query.trim().is_empty() || state.sort.is_some())
            && widgets::chip(ui, "Clear view", None, false, p).clicked()
        {
            state.query.clear();
            state.sort = None;
        }
        ui.label(
            RichText::new(format!("{} × {}", table.rows.len(), table.headers.len()))
                .font(theme::font_mono(10.5))
                .color(p.fg_faint),
        );
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(
            RichText::new("Sort")
                .font(theme::font_medium(11.5))
                .color(p.fg_muted),
        );
        ScrollArea::horizontal()
            .id_salt(("viewers-delimited-sort", path))
            .max_height(30.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (index, header) in table.headers.iter().enumerate() {
                        let active = state.sort.is_some_and(|(column, _)| column == index);
                        let arrow = match state.sort {
                            Some((column, true)) if column == index => " ↑",
                            Some((column, false)) if column == index => " ↓",
                            _ => "",
                        };
                        let label = format!("{header}{arrow}");
                        if widgets::chip(ui, &label, None, active, p).clicked() {
                            state.sort = match state.sort {
                                Some((column, ascending)) if column == index => {
                                    if ascending {
                                        Some((index, false))
                                    } else {
                                        None
                                    }
                                }
                                _ => Some((index, true)),
                            };
                        }
                    }
                });
            });
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(
            RichText::new("Column stats")
                .font(theme::font_medium(11.5))
                .color(p.fg_muted),
        );
        ui.label(
            RichText::new("(over loaded rows)")
                .font(theme::font(10.5))
                .color(p.fg_faint),
        );
    });
    ui.add_space(4.0);
    let stats = delimited::column_stats(&table.headers, &table.rows);
    ScrollArea::horizontal()
        .id_salt(("viewers-delimited-stats", path))
        .max_height(64.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                for stat in &stats {
                    egui::Frame::new()
                        .fill(p.card)
                        .stroke(Stroke::new(theme::HAIRLINE, p.border))
                        .corner_radius(CornerRadius::same(theme::radius::SM))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(
                                    RichText::new(&stat.column)
                                        .font(theme::font_medium(11.5))
                                        .color(p.fg),
                                );
                                let detail = match &stat.numeric {
                                    Some(numeric) => format!(
                                        "numeric · count {} · min {} · max {} · distinct {}",
                                        numeric.count,
                                        delimited::format_stat_number(numeric.min),
                                        delimited::format_stat_number(numeric.max),
                                        numeric.distinct
                                    ),
                                    None => format!(
                                        "text · non-empty {} · distinct {}",
                                        stat.non_empty, stat.distinct
                                    ),
                                };
                                ui.label(
                                    RichText::new(detail)
                                        .font(theme::font_mono(10.0))
                                        .color(p.fg_muted),
                                );
                            });
                        });
                }
            });
        });
    ui.add_space(8.0);
    surfaces::hairline(ui, p);
    let needle = state.query.trim().to_lowercase();
    let mut visible: Vec<usize> = table
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            needle.is_empty() || row.iter().any(|cell| cell.to_lowercase().contains(&needle))
        })
        .map(|(index, _)| index)
        .collect();
    if let Some((column, ascending)) = state.sort {
        visible.sort_by(|left, right| {
            let left_cell = table.rows[*left]
                .get(column)
                .map(String::as_str)
                .unwrap_or("");
            let right_cell = table.rows[*right]
                .get(column)
                .map(String::as_str)
                .unwrap_or("");
            let order = match (
                delimited::numeric_value(left_cell),
                delimited::numeric_value(right_cell),
            ) {
                (Some(a), Some(b)) => a.total_cmp(&b),
                _ => left_cell.to_lowercase().cmp(&right_cell.to_lowercase()),
            };
            if ascending { order } else { order.reverse() }
        });
    }
    let rows: Vec<Vec<String>> = visible
        .iter()
        .map(|index| table.rows[*index].clone())
        .collect();
    if rows.is_empty() {
        empty_note(ui, p, "No rows match the filter.");
        return None;
    }
    let mut note_parts: Vec<String> = Vec::new();
    if !needle.is_empty() {
        let shown: String = state.query.trim().chars().take(40).collect();
        note_parts.push(format!("filtered by \"{shown}\""));
    }
    if let Some((column, ascending)) = state.sort
        && let Some(header) = table.headers.get(column)
    {
        note_parts.push(format!(
            "sorted by {} {}",
            header,
            if ascending { "ascending" } else { "descending" }
        ));
    }
    let note = (!note_parts.is_empty()).then(|| note_parts.join(", "));
    let binding = TableMeta {
        source: "csv",
        path,
        table: None,
        sheet: None,
        preview_cap: delimited::DELIMITED_ROW_CAP,
        row_offset: 0,
        col_offset: 0,
        note: note.as_deref(),
    };
    let content_hash = table_content_hash(&table.headers, &rows);
    ui.ctx().data_mut(|data| {
        data.insert_temp(state_key, state);
    });
    selectable_data_table(
        ui,
        p,
        ("delimited-page", path, stamp, content_hash),
        &table.headers,
        &rows,
        &binding,
        None,
        output,
    )
}

fn docx_view(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    local: &Path,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    let stamp = file_stamp(local);
    let id = Id::unique(("viewers-docx", path, stamp));
    let data = match load_cached(ui.ctx(), id, || docx_data(local)) {
        Loaded::Ready(data) => data,
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read Word document", &error);
            return None;
        }
    };
    let meta = format!(
        "Word · {} paragraphs · click a paragraph to attach",
        data.paragraphs.len()
    );
    viewer_header(ui, p, "Word document", &meta);
    let blocks: Vec<PassageBlock> = data
        .paragraphs
        .iter()
        .enumerate()
        .map(|(index, paragraph)| PassageBlock {
            label: format!("Paragraph {}", index + 1),
            text: paragraph.clone(),
        })
        .collect();
    let key = Id::unique(("viewers-passage", path, "docx", stamp));
    let mut session = PassageSession::new(ui.ctx(), key, "docx", path, "Paragraph", &blocks);
    if blocks.is_empty() {
        empty_note(ui, p, "This document has no visible text.");
        return session.finish();
    }
    let _ = session.bar(
        ui,
        p,
        output,
        "Click a paragraph to select it for chat · Shift+click extends · drag to select text",
    );
    let shift = ui.input(|input| input.modifiers.shift);
    prose_blocks_view(
        ui,
        p,
        ("docx", path),
        &blocks,
        data.truncated,
        &mut session,
        shift,
    );
    session.finish()
}

fn prose_blocks_view(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    blocks: &[PassageBlock],
    truncated: bool,
    session: &mut PassageSession<'_>,
    shift: bool,
) {
    ScrollArea::vertical()
        .id_salt(("viewers-prose-scroll", id_salt))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let available = ui.available_width();
            let inner = available.clamp(240.0, 760.0);
            let side = ((available - inner) * 0.5).max(14.0);
            ui.horizontal(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_max_width(inner);
                    ui.add_space(14.0);
                    for (index, block) in blocks.iter().enumerate() {
                        let response = ui.add(
                            Label::new(
                                RichText::new(&block.text)
                                    .font(theme::font(theme::TEXT_MARKDOWN))
                                    .color(p.body),
                            )
                            .wrap()
                            .selectable(true),
                        );
                        paint_block_state(ui, p, &response, session.is_selected(index));
                        if response.clicked() {
                            session.click(index, shift);
                        }
                        ui.add_space(10.0);
                    }
                    if truncated {
                        ui.label(
                            RichText::new("Showing the first part of the document.")
                                .font(theme::font(12.0))
                                .color(p.fg_muted),
                        );
                    }
                    ui.add_space(24.0);
                });
            });
        });
}

fn paint_block_state(ui: &Ui, p: &Palette, response: &egui::Response, selected: bool) {
    let wash = response.rect.expand2(Vec2::new(8.0, 5.0));
    if selected {
        ui.painter()
            .rect_filled(wash, CornerRadius::same(theme::radius::SM), p.selection);
        let bar = Rect::from_min_max(
            Pos2::new(wash.left(), wash.top() + 2.0),
            Pos2::new(wash.left() + 3.0, wash.bottom() - 2.0),
        );
        ui.painter()
            .rect_filled(bar, CornerRadius::same(1), p.primary);
    } else if response.hovered() {
        ui.painter().rect_filled(
            wash,
            CornerRadius::same(theme::radius::SM),
            p.wash(p.fg, if p.dark { 6 } else { 4 }),
        );
    }
}

fn docx_data(path: &Path) -> Result<DocData, String> {
    let bytes = zip_entry_bytes(path, "word/document.xml", OFFICE_XML_BYTES)?;
    let xml = String::from_utf8_lossy(&bytes);
    let paragraphs = extract_paragraphs(&xml)?;
    Ok(cap_document(paragraphs))
}

fn pptx_view(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    local: &Path,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    let stamp = file_stamp(local);
    let id = Id::unique(("viewers-pptx", path, stamp));
    let data = match load_cached(ui.ctx(), id, || pptx_data(local)) {
        Loaded::Ready(data) => data,
        Loaded::Failed(error) => {
            error_view(ui, p, "Could not read presentation", &error);
            return None;
        }
    };
    let meta = format!(
        "PowerPoint · {} slides · click a slide to attach",
        data.slides.len()
    );
    viewer_header(ui, p, "Presentation", &meta);
    let blocks: Vec<PassageBlock> = data
        .slides
        .iter()
        .enumerate()
        .map(|(index, slide)| PassageBlock {
            label: format!("Slide {}", index + 1),
            text: slide.join("\n\n"),
        })
        .collect();
    let key = Id::unique(("viewers-passage", path, "pptx", stamp));
    let mut session = PassageSession::new(ui.ctx(), key, "pptx", path, "Slide", &blocks);
    let _ = session.bar(
        ui,
        p,
        output,
        "Click a slide to select it for chat · Shift+click extends",
    );
    let shift = ui.input(|input| input.modifiers.shift);
    ScrollArea::vertical()
        .id_salt(("viewers-pptx-scroll", path))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let available = ui.available_width();
            let inner = available.clamp(240.0, 820.0);
            let side = ((available - inner) * 0.5).max(14.0);
            ui.horizontal(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_max_width(inner);
                    ui.add_space(12.0);
                    for (index, slide) in data.slides.iter().enumerate() {
                        let mut clicked = false;
                        let mut hovered = false;
                        let slide_ui = ui.push_id(("viewers-pptx-slide", path, index), |ui| {
                            let heading = ui.add(
                                Label::new(
                                    RichText::new(format!("Slide {}", index + 1))
                                        .font(theme::font_semibold(13.0))
                                        .color(p.fg_muted),
                                )
                                .sense(Sense::click()),
                            );
                            if heading.clicked() {
                                clicked = true;
                            }
                            hovered |= heading.hovered();
                            ui.add_space(6.0);
                            if slide.is_empty() {
                                ui.label(
                                    RichText::new("No text on this slide.")
                                        .font(theme::font(13.0))
                                        .color(p.fg_muted),
                                );
                            }
                            for paragraph in slide {
                                let response = ui.add(
                                    Label::new(
                                        RichText::new(paragraph)
                                            .font(theme::font(theme::TEXT_MARKDOWN))
                                            .color(p.body),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                                if response.clicked() {
                                    clicked = true;
                                }
                                hovered |= response.hovered();
                                ui.add_space(5.0);
                            }
                        });
                        let rect = slide_ui.response.rect;
                        let selected = session.is_selected(index);
                        let wash = rect.expand2(Vec2::new(8.0, 5.0));
                        if selected {
                            ui.painter().rect_filled(
                                wash,
                                CornerRadius::same(theme::radius::SM),
                                p.selection,
                            );
                            let bar = Rect::from_min_max(
                                Pos2::new(wash.left(), wash.top() + 2.0),
                                Pos2::new(wash.left() + 3.0, wash.bottom() - 2.0),
                            );
                            ui.painter()
                                .rect_filled(bar, CornerRadius::same(1), p.primary);
                        } else if hovered {
                            ui.painter().rect_filled(
                                wash,
                                CornerRadius::same(theme::radius::SM),
                                p.wash(p.fg, if p.dark { 6 } else { 4 }),
                            );
                        }
                        if clicked {
                            session.click(index, shift);
                        }
                        ui.add_space(14.0);
                    }
                    if data.truncated {
                        ui.label(
                            RichText::new("Showing the first slides that fit the preview limit.")
                                .font(theme::font(12.0))
                                .color(p.fg_muted),
                        );
                    }
                    ui.add_space(20.0);
                });
            });
        });
    session.finish()
}

fn pptx_data(path: &Path) -> Result<PptxData, String> {
    let file = File::open(path).map_err(|error| format!("Could not open the file: {error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("Could not read the archive: {error}"))?;
    let mut slides: Vec<(u32, usize)> = Vec::new();
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        if let Some(number) = slide_number(entry.name()) {
            slides.push((number, index));
        }
    }
    slides.sort_by_key(|(number, _)| *number);
    let mut result = Vec::new();
    let mut used = 0;
    let mut truncated = false;
    for (_, index) in slides {
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        if entry.size() as usize > OFFICE_XML_BYTES {
            truncated = true;
            break;
        }
        // A forged ZIP header can understate the uncompressed size, so the
        // stream itself is bounded and one extra byte flags the overflow.
        let Some(bytes) = read_limited_entry(entry, OFFICE_XML_BYTES)
            .map_err(|error| format!("Could not read a slide: {error}"))?
        else {
            truncated = true;
            break;
        };
        let xml = String::from_utf8_lossy(&bytes);
        let paragraphs = extract_paragraphs(&xml)?;
        used += paragraphs
            .iter()
            .map(|paragraph| paragraph.len())
            .sum::<usize>();
        result.push(paragraphs);
        if used > DOC_TEXT_CAP {
            truncated = true;
            break;
        }
    }
    Ok(PptxData {
        slides: result,
        truncated,
    })
}

fn slide_number(name: &str) -> Option<u32> {
    name.strip_prefix("ppt/slides/slide")?
        .strip_suffix(".xml")?
        .parse()
        .ok()
}

fn extract_paragraphs(xml: &str) -> Result<Vec<String>, String> {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut paragraphs = Vec::new();
    let mut paragraph = String::new();
    let mut in_text = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => match event.local_name().as_ref() {
                "t" => in_text += 1,
                "tab" => paragraph.push('\t'),
                "br" => paragraph.push('\n'),
                _ => {}
            },
            Ok(Event::Empty(event)) => match event.local_name().as_ref() {
                "tab" => paragraph.push('\t'),
                "br" => paragraph.push('\n'),
                _ => {}
            },
            Ok(Event::Text(event)) if in_text > 0 => {
                let content = event.xml_content(XmlVersion::Implicit1_0);
                match unescape(&content) {
                    Ok(text) => paragraph.push_str(&text),
                    Err(_) => paragraph.push_str(&content),
                }
            }
            Ok(Event::GeneralRef(event)) if in_text > 0 => {
                if let Ok(Some(character)) = event.resolve_char_ref() {
                    paragraph.push(character);
                } else if let Some(character) = named_entity(&event) {
                    paragraph.push(character);
                }
            }
            Ok(Event::End(event)) => match event.local_name().as_ref() {
                "t" => in_text = in_text.saturating_sub(1),
                "p" => {
                    let text = paragraph.trim();
                    if !text.is_empty() {
                        paragraphs.push(text.to_string());
                    }
                    paragraph.clear();
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("Could not parse the document XML: {error}")),
            _ => {}
        }
    }
    let text = paragraph.trim();
    if !text.is_empty() {
        paragraphs.push(text.to_string());
    }
    Ok(paragraphs)
}

fn named_entity(reference: &str) -> Option<char> {
    match reference {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => None,
    }
}

fn cap_document(paragraphs: Vec<String>) -> DocData {
    let mut result = Vec::new();
    let mut used = 0;
    let mut truncated = false;
    for paragraph in paragraphs {
        used += paragraph.len();
        if used > DOC_TEXT_CAP {
            truncated = true;
            break;
        }
        result.push(paragraph);
    }
    DocData {
        paragraphs: result,
        truncated,
    }
}

/// Reads an archive entry up to `limit` bytes. Returns `Ok(None)` when the
/// stream is longer than `limit`, so forged ZIP headers cannot bypass caps.
fn read_limited_entry(reader: impl Read, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > limit {
        return Ok(None);
    }
    Ok(Some(bytes))
}

fn zip_entry_bytes(path: &Path, name: &str, limit: usize) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|error| format!("Could not open the file: {error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("Could not read the archive: {error}"))?;
    let entry = archive
        .by_name(name)
        .map_err(|_| format!("The archive does not contain {name}."))?;
    if entry.size() as usize > limit {
        return Err(format!("{name} is too large to preview."));
    }
    match read_limited_entry(entry, limit)
        .map_err(|error| format!("Could not read {name}: {error}"))?
    {
        Some(bytes) => Ok(bytes),
        None => Err(format!("{name} is too large to preview.")),
    }
}

fn read_text_file(path: &Path, limit: usize) -> Result<String, String> {
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("Could not read the file: {error}"))?;
    if metadata.len() as usize > limit {
        return Err(format!(
            "The file is {}; this preview supports up to {}.",
            human_bytes(metadata.len()),
            human_bytes(limit as u64)
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("Could not read the file: {error}"))?;
    String::from_utf8(bytes).map_err(|_| "The file is not valid UTF-8.".to_string())
}

fn viewer_header(ui: &mut Ui, p: &Palette, title: &str, meta: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
    ui.painter().text(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        theme::font_semibold(13.0),
        p.fg,
    );
    if !meta.is_empty() {
        let galley = surfaces::truncated_galley(
            ui,
            meta.to_string(),
            theme::font(11.5),
            p.fg_muted,
            (rect.width() * 0.55).max(40.0),
        );
        ui.painter().galley(
            Pos2::new(
                rect.right() - 12.0 - galley.size().x,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            p.fg_muted,
        );
    }
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.25,
        Stroke::new(0.5, surfaces::edge_muted(p)),
    );
}

fn section_strip(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    labels: &[String],
    selected: &mut usize,
    meta: &str,
) -> Option<usize> {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.25,
        Stroke::new(0.5, surfaces::edge_muted(p)),
    );
    let meta_galley = surfaces::truncated_galley(
        ui,
        meta.to_string(),
        theme::font(11.5),
        p.fg_muted,
        (rect.width() * 0.5).max(40.0),
    );
    let meta_width = if meta.is_empty() {
        0.0
    } else {
        meta_galley.size().x + 24.0
    };
    let strip_rect = Rect::from_min_max(
        rect.min,
        Pos2::new(
            (rect.right() - meta_width).max(rect.left() + 40.0),
            rect.bottom(),
        ),
    );
    let mut strip_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(strip_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    strip_ui.spacing_mut().item_spacing.x = 6.0;
    let mut chosen = None;
    ScrollArea::horizontal()
        .id_salt(("viewers-strip", id_salt))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, true])
        .show(&mut strip_ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                for (index, label) in labels.iter().enumerate() {
                    if widgets::chip(ui, label, None, *selected == index, p).clicked() {
                        chosen = Some(index);
                    }
                }
            });
        });
    if meta_width > 0.0 {
        ui.painter().galley(
            Pos2::new(
                rect.right() - meta_width + 12.0,
                rect.center().y - meta_galley.size().y * 0.5,
            ),
            meta_galley,
            p.fg_muted,
        );
    }
    chosen
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectionAction {
    Attach,
    Copy,
    Clear,
}

fn selection_bar_frame(ui: &mut Ui, p: &Palette, fill: Color32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), SELECTION_BAR_HEIGHT),
        Sense::hover(),
    );
    ui.painter().rect_filled(rect, 0.0, fill);
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.25,
        Stroke::new(0.5, surfaces::edge_muted(p)),
    );
    rect
}

fn selection_bar_inner(rect: Rect) -> Rect {
    Rect::from_min_max(
        Pos2::new(rect.left() + 12.0, rect.top()),
        Pos2::new(rect.right() - 8.0, rect.bottom()),
    )
}

/// Same-height hint shown while nothing is selected, so the action bar never
/// shifts the table or prose under the pointer on the first click.
fn selection_hint_bar(ui: &mut Ui, p: &Palette, hint: &str) {
    let rect = selection_bar_frame(ui, p, p.wash(p.fg, 8));
    let mut bar = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(selection_bar_inner(rect))
            .layout(Layout::left_to_right(Align::Center)),
    );
    bar.add(
        Label::new(
            RichText::new(hint)
                .font(theme::font(12.0))
                .color(p.fg_muted),
        )
        .truncate(),
    );
}

fn selection_bar(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    can_attach: bool,
    tip: &str,
) -> Option<SelectionAction> {
    let rect = selection_bar_frame(ui, p, p.accent_soft);
    let mut chosen = None;
    let mut bar = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(selection_bar_inner(rect))
            .layout(Layout::left_to_right(Align::Center)),
    );
    bar.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if widgets::chip(ui, "Clear", None, false, p).clicked() {
            chosen = Some(SelectionAction::Clear);
        }
        if widgets::chip(ui, "Copy", Some(Icon::Copy), false, p).clicked() {
            chosen = Some(SelectionAction::Copy);
        }
        let attach = widgets::chip_ex(
            ui,
            "Attach to chat",
            Some(Icon::Paperclip),
            false,
            can_attach,
            p,
        );
        if attach.clicked() {
            chosen = Some(SelectionAction::Attach);
        }
        let _ = attach.on_hover_text(tip);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(
                Label::new(
                    RichText::new(label)
                        .font(theme::font_medium(12.0))
                        .color(p.fg),
                )
                .truncate(),
            );
        });
    });
    chosen
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PassageState {
    anchor: usize,
    focus: usize,
}

impl PassageState {
    fn range(self, count: usize) -> Option<(usize, usize)> {
        if count == 0 {
            return None;
        }
        let anchor = self.anchor.min(count - 1);
        let focus = self.focus.min(count - 1);
        Some((anchor.min(focus), anchor.max(focus)))
    }
}

struct PassageSession<'a> {
    ctx: egui::Context,
    key: Id,
    cache_id: Id,
    source: &'a str,
    path: &'a str,
    unit: &'a str,
    blocks: &'a [PassageBlock],
    state: Option<PassageState>,
    changed: bool,
}

impl<'a> PassageSession<'a> {
    fn new(
        ctx: &egui::Context,
        key: Id,
        source: &'a str,
        path: &'a str,
        unit: &'a str,
        blocks: &'a [PassageBlock],
    ) -> Self {
        let state = ctx
            .data(|data| data.get_temp::<PassageState>(key))
            .filter(|state| state.range(blocks.len()).is_some());
        Self {
            ctx: ctx.clone(),
            key,
            cache_id: key.with("snapshot"),
            source,
            path,
            unit,
            blocks,
            state,
            changed: false,
        }
    }

    fn is_selected(&self, index: usize) -> bool {
        self.state
            .and_then(|state| state.range(self.blocks.len()))
            .is_some_and(|(start, end)| index >= start && index <= end)
    }

    fn click(&mut self, index: usize, extend: bool) {
        if index >= self.blocks.len() {
            return;
        }
        let next = match (extend, self.state) {
            (true, Some(previous)) => PassageState {
                anchor: previous.anchor,
                focus: index,
            },
            _ => PassageState {
                anchor: index,
                focus: index,
            },
        };
        if self.state != Some(next) {
            self.state = Some(next);
            self.changed = true;
        }
    }

    fn snapshot(&self) -> Option<Arc<ViewerSelection>> {
        let state = self.state?;
        let (start, end) = state.range(self.blocks.len())?;
        let cached = self.ctx.data(|data| {
            data.get_temp::<(PassageState, usize, Arc<ViewerSelection>)>(self.cache_id)
        });
        if let Some((cached_state, cached_blocks, snapshot)) = cached
            && cached_state == state
            && cached_blocks == self.blocks.len()
        {
            return Some(snapshot);
        }
        let selected = self.blocks[start..=end].to_vec();
        let snapshot = Arc::new(ViewerSelection::Passages(build_passage_selection(
            self.source,
            self.path,
            self.unit,
            selected,
            start,
            end,
        )));
        self.ctx.data_mut(|data| {
            data.insert_temp(self.cache_id, (state, self.blocks.len(), snapshot.clone()));
        });
        Some(snapshot)
    }

    fn bar(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        output: &mut ViewerOutput,
        hint: &str,
    ) -> Option<Arc<ViewerSelection>> {
        let snapshot = self.snapshot();
        let Some(snapshot_ref) = snapshot.as_ref() else {
            selection_hint_bar(ui, p, hint);
            return None;
        };
        let ViewerSelection::Passages(selection) = &**snapshot_ref else {
            return snapshot;
        };
        let count = selection.blocks.len();
        let label = format!(
            "{count} {} · {}",
            if count == 1 { "passage" } else { "passages" },
            selection.range
        );
        match selection_bar(
            ui,
            p,
            &label,
            true,
            "Attach this selection to the chat composer",
        ) {
            Some(SelectionAction::Attach) => {
                output.attach = Some(ContextSnippet {
                    text: selection.text.clone(),
                    name: snapshot_ref.attachment_name(),
                    description: snapshot_ref.attachment_description(),
                });
            }
            Some(SelectionAction::Copy) => output.copy = Some(selection.text.clone()),
            Some(SelectionAction::Clear) => {
                if self.state.take().is_some() {
                    self.changed = true;
                    self.ctx.request_repaint();
                }
            }
            None => {}
        }
        snapshot
    }

    fn finish(self) -> Option<Arc<ViewerSelection>> {
        let snapshot = self.snapshot();
        if self.changed {
            match self.state {
                Some(state) => {
                    self.ctx.data_mut(|data| {
                        data.insert_temp(self.key, state);
                    });
                }
                None => {
                    self.ctx.data_mut(|data| {
                        data.remove::<PassageState>(self.key);
                    });
                }
            }
            self.ctx.request_repaint();
        }
        snapshot
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellSelection {
    anchor_row: usize,
    anchor_col: usize,
    focus_row: usize,
    focus_col: usize,
}

impl CellSelection {
    fn bounds(self) -> CellBounds {
        CellBounds::from_points(
            (self.anchor_row, self.anchor_col),
            (self.focus_row, self.focus_col),
        )
    }

    fn clamped(mut self, rows: usize, cols: usize) -> Option<Self> {
        if rows == 0 || cols == 0 {
            return None;
        }
        self.anchor_row = self.anchor_row.min(rows - 1);
        self.focus_row = self.focus_row.min(rows - 1);
        self.anchor_col = self.anchor_col.min(cols - 1);
        self.focus_col = self.focus_col.min(cols - 1);
        Some(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellEvent {
    Press {
        row: usize,
        col: usize,
        extend: bool,
    },
    Drag {
        row: usize,
        col: usize,
    },
}

#[derive(Clone, PartialEq, Eq)]
struct CachedTableSnapshot {
    selection: CellSelection,
    enabled: Option<Vec<bool>>,
    rows: usize,
    cols: usize,
    snapshot: Arc<ViewerSelection>,
}

#[cfg(test)]
fn data_table(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    headers: &[String],
    rows: &[Vec<String>],
) {
    let mut output = ViewerOutput::default();
    let _ = draw_data_table(
        ui,
        p,
        Id::unique(("viewers-data-table", id_salt)),
        headers,
        rows,
        None,
        None,
        &mut output,
    );
}

fn selectable_data_table(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    headers: &[String],
    rows: &[Vec<String>],
    meta: &TableMeta<'_>,
    enabled_columns: Option<&[bool]>,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    draw_data_table(
        ui,
        p,
        Id::unique(("viewers-data-table", id_salt)),
        headers,
        rows,
        Some(meta),
        enabled_columns,
        output,
    )
}

fn draw_data_table(
    ui: &mut Ui,
    p: &Palette,
    salt: Id,
    headers: &[String],
    rows: &[Vec<String>],
    meta: Option<&TableMeta<'_>>,
    enabled_columns: Option<&[bool]>,
    output: &mut ViewerOutput,
) -> Option<Arc<ViewerSelection>> {
    if headers.is_empty() {
        if rows.is_empty() {
            empty_note(ui, p, "No rows to show.");
        }
        return None;
    }
    let ctx = ui.ctx().clone();
    let state_id = salt.with("cell-selection");
    let snapshot_id = salt.with("cell-snapshot");
    let enabled_key = enabled_columns.map(|enabled| enabled.to_vec());
    let mut selection: Option<CellSelection> = if meta.is_some() {
        ctx.data(|data| data.get_temp::<CellSelection>(state_id))
            .and_then(|selection| selection.clamped(rows.len(), headers.len()))
    } else {
        None
    };
    let mut snapshot: Option<Arc<ViewerSelection>> = None;
    if let (Some(meta), Some(current)) = (meta, selection) {
        let cached = ctx
            .data(|data| data.get_temp::<CachedTableSnapshot>(snapshot_id))
            .filter(|cached| {
                cached.selection == current
                    && cached.enabled == enabled_key
                    && cached.rows == rows.len()
                    && cached.cols == headers.len()
            });
        snapshot = Some(match cached {
            Some(cached) => cached.snapshot,
            None => {
                let built = Arc::new(ViewerSelection::Table(build_table_selection(
                    meta,
                    headers,
                    rows,
                    current.bounds(),
                    enabled_columns,
                )));
                ctx.data_mut(|data| {
                    data.insert_temp(
                        snapshot_id,
                        CachedTableSnapshot {
                            selection: current,
                            enabled: enabled_key.clone(),
                            rows: rows.len(),
                            cols: headers.len(),
                            snapshot: built.clone(),
                        },
                    );
                });
                built
            }
        });
    } else {
        ctx.data_mut(|data| data.remove::<CachedTableSnapshot>(snapshot_id));
    }
    let interactive = meta.is_some();
    let mut clear_selection = false;
    if interactive {
        if let (Some(snapshot_ref), Some(current)) = (snapshot.as_ref(), selection)
            && let ViewerSelection::Table(selected) = &**snapshot_ref
        {
            let bounds = current.bounds();
            let rows_selected = bounds.rows();
            let cols_selected = selected.columns.len();
            let label = if cols_selected == 0 {
                format!(
                    "{rows_selected} {} · no columns enabled",
                    if rows_selected == 1 { "row" } else { "rows" }
                )
            } else {
                format!("{rows_selected}×{cols_selected} cells · {}", selected.range)
            };
            let can_attach = cols_selected > 0 && rows_selected > 0;
            let tip = if can_attach {
                "Attach this selection to the chat composer"
            } else {
                "Enable at least one selected column to attach this range"
            };
            match selection_bar(ui, p, &label, can_attach, tip) {
                Some(SelectionAction::Attach) if can_attach => {
                    output.attach = Some(ContextSnippet {
                        text: selected.text.clone(),
                        name: snapshot_ref.attachment_name(),
                        description: snapshot_ref.attachment_description(),
                    });
                }
                Some(SelectionAction::Copy) if can_attach => {
                    output.copy = Some(selected.text.clone());
                }
                Some(SelectionAction::Clear) => {
                    clear_selection = true;
                }
                _ => {}
            }
        } else {
            selection_hint_bar(
                ui,
                p,
                if enabled_columns.is_some() {
                    "Click or drag cells to attach them to chat · Shift+click extends · column chips filter the attachment"
                } else {
                    "Click or drag cells to attach them to chat · Shift+click extends"
                },
            );
        }
    }
    if clear_selection {
        selection = None;
        snapshot = None;
        ctx.data_mut(|data| {
            data.remove::<CellSelection>(state_id);
            data.remove::<CachedTableSnapshot>(snapshot_id);
        });
        ctx.request_repaint();
    }

    let bounds = selection.map(CellSelection::bounds);
    let pointer_down = ctx.input(|input| input.pointer.primary_down());
    let pressed_now = ctx.input(|input| input.pointer.primary_pressed());
    let shift = ctx.input(|input| input.modifiers.shift);
    let column_on = |column: usize| {
        enabled_columns.is_none_or(|enabled| enabled.get(column).copied().unwrap_or(true))
    };
    let mut cell_event: Option<CellEvent> = None;
    let layer = ui.layer_id();
    let clip = ui.clip_rect();
    let column_width = if headers.len() > 8 { 132.0 } else { 168.0 };
    let content_width = (headers.len() as f32 * (column_width + 8.0)).max(ui.available_width());
    ScrollArea::horizontal()
        .id_salt(salt.with("scroll-x"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(content_width);
            let mut table = TableBuilder::new(ui)
                .id_salt(salt)
                .striped(true)
                .resizable(true)
                .cell_layout(Layout::left_to_right(Align::Center));
            if interactive {
                table = table.sense(Sense::click_and_drag());
            }
            table
                .columns(
                    Column::initial(column_width).at_least(72.0).clip(true),
                    headers.len(),
                )
                .header(TABLE_HEADER_HEIGHT, |mut header| {
                    for (column, label) in headers.iter().enumerate() {
                        header.col(|ui| {
                            let excluded = interactive && !column_on(column);
                            ui.add(
                                Label::new(
                                    RichText::new(label)
                                        .font(theme::font_semibold(11.5))
                                        .color(if excluded { p.disabled } else { p.fg_muted }),
                                )
                                .truncate(),
                            );
                        });
                    }
                })
                .body(|body| {
                    body.rows(TABLE_ROW_HEIGHT, rows.len(), |mut row| {
                        let index = row.index();
                        let cells = &rows[index];
                        for column in 0..headers.len() {
                            let value = cells.get(column).map(String::as_str).unwrap_or_default();
                            let excluded = interactive && !column_on(column);
                            let selected = bounds
                                .is_some_and(|bounds| bounds.contains(index, column))
                                && !excluded;
                            let (cell_rect, _) = row.col(|ui| {
                                if selected {
                                    ui.painter().rect_filled(ui.max_rect(), 0.0, p.selection);
                                }
                                ui.add(
                                    Label::new(
                                        RichText::new(value)
                                            .font(theme::font_mono(11.5))
                                            .color(if excluded { p.disabled } else { p.body }),
                                    )
                                    .truncate(),
                                );
                            });
                            if interactive
                                && pointer_down
                                && ctx.rect_contains_pointer(layer, clip.intersect(cell_rect))
                            {
                                if pressed_now {
                                    cell_event = Some(CellEvent::Press {
                                        row: index,
                                        col: column,
                                        extend: shift,
                                    });
                                } else if !matches!(cell_event, Some(CellEvent::Press { .. })) {
                                    cell_event = Some(CellEvent::Drag {
                                        row: index,
                                        col: column,
                                    });
                                }
                            }
                        }
                    });
                });
        });

    if let Some(event) = cell_event
        && interactive
    {
        let next = match event {
            CellEvent::Press { row, col, extend } => {
                let anchor = match (extend, selection) {
                    (true, Some(previous)) => (previous.anchor_row, previous.anchor_col),
                    _ => (row, col),
                };
                Some(CellSelection {
                    anchor_row: anchor.0,
                    anchor_col: anchor.1,
                    focus_row: row,
                    focus_col: col,
                })
            }
            CellEvent::Drag { row, col } => selection.map(|previous| CellSelection {
                focus_row: row,
                focus_col: col,
                ..previous
            }),
        };
        if let Some(next) = next.and_then(|next| next.clamped(rows.len(), headers.len()))
            && selection != Some(next)
        {
            ctx.data_mut(|data| data.insert_temp(state_id, next));
            ctx.request_repaint();
        }
    }
    snapshot
}

fn empty_note(ui: &mut Ui, p: &Palette, message: &str) {
    surfaces::inline_empty(ui, p, message);
}

fn error_view(ui: &mut Ui, p: &Palette, title: &str, message: &str) {
    ui.add_space(18.0);
    ui.horizontal(|ui| {
        ui.add_space(16.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                icons::icon(ui, Icon::Warning, 14.0, p.status_text(p.red));
                ui.label(
                    RichText::new(title)
                        .font(theme::font_semibold(13.0))
                        .color(p.fg),
                );
            });
            ui.add_space(6.0);
            ui.add(
                Label::new(
                    RichText::new(message)
                        .font(theme::font(12.5))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        });
    });
}

fn human_bytes(bytes: u64) -> String {
    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < 1024.0 * 1024.0 {
        format!("{:.1} KB", value / 1024.0)
    } else if value < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", value / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", value / (1024.0 * 1024.0 * 1024.0))
    }
}

fn clip_cell(value: &str) -> String {
    clip_text(value, CELL_CHARS)
}

fn clip_text(value: &str, limit: usize) -> String {
    let cleaned = value.replace(['\n', '\r', '\t'], " ");
    truncate_text(&cleaned, limit)
}

fn truncate_text(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        value.to_string()
    } else {
        let mut clipped: String = value.chars().take(limit).collect();
        clipped.push('…');
        clipped
    }
}

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_stamp(path: &Path) -> (u64, u64) {
    let Ok(metadata) = std::fs::metadata(path) else {
        return (0, 0);
    };
    let modified = metadata
        .modified()
        .ok()
        .and_then(|value| value.duration_since(UNIX_EPOCH).ok())
        .map(|value| value.as_nanos() as u64)
        .unwrap_or(0);
    (metadata.len(), modified)
}

enum Loaded<T> {
    Ready(Arc<T>),
    Failed(String),
}

impl<T> Clone for Loaded<T> {
    fn clone(&self) -> Self {
        match self {
            Loaded::Ready(value) => Loaded::Ready(value.clone()),
            Loaded::Failed(error) => Loaded::Failed(error.clone()),
        }
    }
}

fn load_cached<T: Send + Sync + 'static>(
    ctx: &egui::Context,
    id: Id,
    load: impl FnOnce() -> Result<T, String>,
) -> Loaded<T> {
    if let Some(value) = ctx.data(|data| data.get_temp::<Loaded<T>>(id)) {
        return value;
    }
    let value = match load() {
        Ok(value) => Loaded::Ready(Arc::new(value)),
        Err(error) => Loaded::Failed(error),
    };
    ctx.data_mut(|data| data.insert_temp(id, value.clone()));
    value
}

fn selected_index(ctx: &egui::Context, id: Id, count: usize) -> usize {
    let value = ctx.data(|data| data.get_temp::<usize>(id)).unwrap_or(0);
    if count == 0 { 0 } else { value.min(count - 1) }
}

struct TablePage {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    /// 0-based sheet origin of the preview grid (zero for SQLite pages).
    row_offset: usize,
    col_offset: usize,
}

/// Cheap fingerprint of the visible table page. Combined with the file stamp in
/// the selection/table salts, it invalidates cached snapshots when the file is
/// replaced with equal dimensions in the same timestamp tick or another
/// workspace exposes a different file at the same relative path.
fn table_content_hash(headers: &[String], rows: &[Vec<String>]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    headers.hash(&mut hasher);
    for row in rows {
        row.hash(&mut hasher);
    }
    hasher.finish()
}

struct ParquetData {
    columns: Vec<ParquetColumn>,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

struct ParquetColumn {
    name: String,
    type_name: String,
    converted: String,
}

struct ZipData {
    entries: Vec<ZipEntryInfo>,
    truncated: bool,
}

struct ZipEntryInfo {
    index: usize,
    name: String,
    size: u64,
    compressed: u64,
    modified: Option<String>,
    is_dir: bool,
}

struct ZipPreview {
    text: String,
    binary: bool,
    truncated: bool,
    size: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum NotebookCell {
    Markdown(String),
    Code {
        source: String,
        outputs: Vec<String>,
    },
    Raw(String),
}

struct DocData {
    paragraphs: Vec<String>,
    truncated: bool,
}

struct PptxData {
    slides: Vec<Vec<String>>,
    truncated: bool,
}

fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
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
        match character {
            '"' if cell.is_empty() => quoted = true,
            ',' => row.push(std::mem::take(&mut cell)),
            '\n' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            _ => cell.push(character),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

fn unique_export_path(path: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("export");
    let mut candidate = parent.join(format!("{stem}.xlsx"));
    let mut suffix = 1;
    while exists(&candidate) {
        candidate = parent.join(format!("{stem}-{suffix}.xlsx"));
        suffix += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "rchamber-viewers-{label}-{}-{stamp}-{count}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn extension_detection_supports_native_formats() {
        assert!(supported("data.db"));
        assert!(supported("DATA.SQLITE3"));
        assert!(supported("rows.parquet"));
        assert!(supported("bundle.zip"));
        assert!(supported("analysis.ipynb"));
        assert!(supported("book.xlsx"));
        assert!(supported("slides.pptx"));
        assert!(!supported("notes.md"));
        assert!(supported("data.csv"));
        assert!(supported("data.tsv"));
        assert!(supported("data.TAB"));
        assert!(supported("data.psv"));
    }

    #[test]
    fn zip_entry_label_parts_stay_readable() {
        let entry = ZipEntryInfo {
            index: 3,
            name: "docs/readme.txt".to_string(),
            size: 1536,
            compressed: 512,
            modified: Some("2024-05-01 12:30:00".to_string()),
            is_dir: false,
        };
        assert_eq!(entry.name, "docs/readme.txt");
        assert_eq!(human_bytes(entry.size), "1.5 KB");
        assert_eq!(human_bytes(entry.compressed), "512 B");
        assert_eq!(entry.modified.as_deref(), Some("2024-05-01 12:30:00"));
        assert_eq!(zip_entry_name("docs", true), "docs/");
        assert_eq!(zip_entry_name("docs/", true), "docs/");
        assert_eq!(zip_entry_name("docs/readme.txt", false), "docs/readme.txt");
    }

    #[test]
    fn notebook_extraction_reads_markdown_code_and_outputs() {
        let notebook = r##"{
            "cells": [
                {"cell_type": "markdown", "source": ["# Title\n", "Body"]},
                {"cell_type": "code", "source": ["print('hi')\n"], "outputs": [
                    {"output_type": "stream", "text": ["hi\n", "there"]},
                    {"output_type": "display_data", "data": {"text/plain": ["<obj>"]}}
                ]}
            ]
        }"##;
        let cells = notebook_cells(notebook).unwrap();
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0], NotebookCell::Markdown("# Title\nBody".into()));
        match &cells[1] {
            NotebookCell::Code { source, outputs } => {
                assert_eq!(source, "print('hi')\n");
                assert_eq!(outputs, &vec!["hi\nthere".to_string(), "<obj>".to_string()]);
            }
            _ => panic!("expected a code cell"),
        }
    }

    #[test]
    fn docx_extraction_keeps_paragraphs_and_entities() {
        let xml = r#"<w:document><w:body>
            <w:p><w:r><w:t>Hello &amp; world</w:t></w:r></w:p>
            <w:p><w:r><w:t>Second</w:t></w:r><w:r><w:tab/><w:t>line</w:t></w:r></w:p>
        </w:body></w:document>"#;
        let paragraphs = extract_paragraphs(xml).unwrap();
        assert_eq!(paragraphs, vec!["Hello & world", "Second\tline"]);
    }

    #[test]
    fn csv_export_targets_avoid_overwriting() {
        let path = Path::new("/tmp/report.csv");
        let fresh = unique_export_path(path, |_| false);
        assert_eq!(fresh, PathBuf::from("/tmp/report.xlsx"));
        let next = unique_export_path(path, |candidate| candidate == Path::new("/tmp/report.xlsx"));
        assert_eq!(next, PathBuf::from("/tmp/report-1.xlsx"));
        let later = unique_export_path(path, |candidate| {
            candidate == Path::new("/tmp/report.xlsx")
                || candidate == Path::new("/tmp/report-1.xlsx")
        });
        assert_eq!(later, PathBuf::from("/tmp/report-2.xlsx"));
    }

    #[test]
    fn csv_parser_handles_quotes_and_newlines() {
        let rows = parse_csv("a,b\n\"one, two\",\"line\nthree\"\n");
        assert_eq!(
            rows,
            vec![
                vec!["a".to_string(), "b".to_string()],
                vec!["one, two".to_string(), "line\nthree".to_string()],
            ]
        );
    }

    #[test]
    fn column_labels_follow_sheet_order() {
        assert_eq!(column_label(0), "A");
        assert_eq!(column_label(25), "Z");
        assert_eq!(column_label(26), "AA");
        assert_eq!(column_label(59), "BH");
    }

    #[test]
    fn data_tables_render_without_panicking() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let p = Palette::dark();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0));
        let headers: Vec<String> = (0..60).map(column_label).collect();
        let rows: Vec<Vec<String>> = (0..300)
            .map(|row| {
                (0..60)
                    .map(|column| format!("cell {row}/{column}"))
                    .collect()
            })
            .collect();
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_min_height(620.0);
            data_table(ui, &p, ("smoke", 0), &headers, &rows);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn viewer_entry_points_render_a_frame() {
        let directory = temp_dir("show");
        let database = directory.join("data.db");
        {
            let connection = Connection::open(&database).unwrap();
            connection
                .execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);")
                .unwrap();
        }
        let archive = directory.join("bundle.zip");
        {
            let file = File::create(&archive).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("hello.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"hello").unwrap();
            writer.finish().unwrap();
        }

        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let p = Palette::dark();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0));
        for path in [&database, &archive] {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let name = path.to_string_lossy().to_string();
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_min_height(620.0);
                show(ui, &p, &name, path);
            });
            output.textures_delta.clear();
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn parquet_reader_reads_schema_and_rows() {
        use parquet::data_type::{ByteArray, ByteArrayType, Int32Type};
        use parquet::file::writer::SerializedFileWriter;
        use parquet::schema::parser::parse_message_type;

        let directory = temp_dir("parquet");
        let path = directory.join("rows.parquet");
        let schema = Arc::new(
            parse_message_type(
                "message schema { REQUIRED INT32 id; REQUIRED BYTE_ARRAY name (UTF8); }",
            )
            .unwrap(),
        );
        let file = File::create(&path).unwrap();
        let mut writer = SerializedFileWriter::new(file, schema, Default::default()).unwrap();
        let mut group = writer.next_row_group().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<Int32Type>()
            .write_batch(&[1, 2], None, None)
            .unwrap();
        column.close().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<ByteArrayType>()
            .write_batch(
                &[ByteArray::from("alpha"), ByteArray::from("beta")],
                None,
                None,
            )
            .unwrap();
        column.close().unwrap();
        group.close().unwrap();
        writer.close().unwrap();

        let data = parquet_data(&path).unwrap();
        assert_eq!(data.columns.len(), 2);
        assert_eq!(data.columns[0].name, "id");
        assert_eq!(data.headers, vec!["id", "name"]);
        assert_eq!(
            data.rows,
            vec![
                vec!["1".to_string(), "alpha".to_string()],
                vec!["2".to_string(), "beta".to_string()],
            ]
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn csv_export_writes_sibling_workbooks_without_overwriting() {
        let directory = temp_dir("csv");
        let path = directory.join("report.csv");
        std::fs::write(&path, "name,count\nalpha,42\n").unwrap();
        let first = export_csv(&path).unwrap();
        assert_eq!(first, directory.join("report.xlsx"));
        assert!(first.is_file());
        let second = export_csv(&path).unwrap();
        assert_eq!(second, directory.join("report-1.xlsx"));
        assert!(second.is_file());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn sqlite_reader_lists_tables_and_rows() {
        let directory = temp_dir("sqlite");
        let path = directory.join("data.db");
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);\
                     INSERT INTO notes (body) VALUES ('one'), ('two');",
                )
                .unwrap();
        }
        let tables = sqlite_tables(&path).unwrap();
        assert_eq!(tables, vec!["notes"]);
        let page = sqlite_page(&path, "notes").unwrap();
        assert_eq!(page.headers, vec!["id", "body"]);
        assert_eq!(page.rows.len(), 2);
        assert_eq!(page.rows[1][1], "two");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn zip_reader_lists_and_previews_entries() {
        let directory = temp_dir("zip");
        let path = directory.join("bundle.zip");
        {
            let file = File::create(&path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("docs/hello.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"hello from the archive").unwrap();
            writer.finish().unwrap();
        }
        let data = zip_entries(&path).unwrap();
        assert_eq!(data.entries.len(), 1);
        assert_eq!(data.entries[0].name, "docs/hello.txt");
        let preview = zip_preview(&path, data.entries[0].index).unwrap();
        assert!(!preview.binary);
        assert_eq!(preview.text, "hello from the archive");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn workbook_reader_reads_sheets_and_cells() {
        let directory = temp_dir("xlsx");
        let path = directory.join("book.xlsx");
        {
            let mut workbook = rust_xlsxwriter::Workbook::new();
            let sheet = workbook.add_worksheet();
            sheet.write_string(0, 0, "Name").unwrap();
            sheet.write_string(0, 1, "Count").unwrap();
            sheet.write_string(1, 0, "alpha").unwrap();
            sheet.write_number(1, 1, 42).unwrap();
            workbook.save(&path).unwrap();
        }
        let sheets = workbook_sheets(&path).unwrap();
        assert_eq!(sheets.len(), 1);
        let page = workbook_page(&path, &sheets[0]).unwrap();
        assert_eq!(page.headers, vec!["A", "B"]);
        assert_eq!(page.rows[0], vec!["Name", "Count"]);
        assert_eq!(page.rows[1], vec!["alpha", "42"]);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn pptx_reader_orders_slides_numerically() {
        let directory = temp_dir("pptx");
        let path = directory.join("slides.pptx");
        {
            let file = File::create(&path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            for (slide, text) in [(10, "Ten"), (2, "Two")] {
                writer
                    .start_file(
                        format!("ppt/slides/slide{slide}.xml"),
                        zip::write::SimpleFileOptions::default(),
                    )
                    .unwrap();
                writer
                    .write_all(
                        format!(
                            "<p:sld><p:cSld><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:cSld></p:sld>"
                        )
                        .as_bytes(),
                    )
                    .unwrap();
            }
            writer.finish().unwrap();
        }
        let data = pptx_data(&path).unwrap();
        assert_eq!(
            data.slides,
            vec![vec!["Two".to_string()], vec!["Ten".to_string()]]
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn docx_reader_reads_visible_text_from_the_archive() {
        let directory = temp_dir("docx");
        let path = directory.join("document.docx");
        {
            let file = File::create(&path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file(
                    "word/document.xml",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            writer
                .write_all(
                    br#"<w:document><w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p><w:p><w:r><w:t>World</w:t></w:r></w:p></w:body></w:document>"#,
                )
                .unwrap();
            writer.finish().unwrap();
        }
        let data = docx_data(&path).unwrap();
        assert_eq!(data.paragraphs, vec!["Hello", "World"]);
        let _ = std::fs::remove_dir_all(directory);
    }

    fn text_center(output: &egui::FullOutput, needle: &str) -> Option<Pos2> {
        fn walk(shape: &egui::Shape, needle: &str, found: &mut Option<Pos2>) {
            if found.is_some() {
                return;
            }
            match shape {
                egui::Shape::Vec(items) => {
                    for item in items {
                        walk(item, needle, found);
                    }
                }
                egui::Shape::Text(text) if text.galley.text().contains(needle) => {
                    *found = Some(text.pos + text.galley.size() * 0.5);
                }
                _ => {}
            }
        }
        let mut found = None;
        for clipped in &output.shapes {
            walk(&clipped.shape, needle, &mut found);
        }
        found
    }

    fn press_at(pos: Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    fn release_at(pos: Pos2) -> Vec<egui::Event> {
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]
    }

    fn run_viewer_frame(
        ctx: &egui::Context,
        p: &Palette,
        name: &str,
        path: &Path,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> (ViewerOutput, egui::FullOutput) {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0));
        let mut all_events = Vec::new();
        if modifiers != egui::Modifiers::default() {
            all_events.push(egui::Event::ModifiersChanged(modifiers));
        }
        all_events.extend(events);
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events: all_events,
            ..Default::default()
        };
        let mut result = None;
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_min_height(620.0);
            result = Some(show(ui, p, name, path));
        });
        output.textures_delta.clear();
        (result.unwrap(), output)
    }

    fn seeded_sqlite_database(directory: &Path) -> PathBuf {
        let database = directory.join("data.db");
        let connection = Connection::open(&database).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);\
                 INSERT INTO notes (id, body) VALUES (1,'one'),(2,'two'),(3,'three'),(4,'four'),(5,'five');",
            )
            .unwrap();
        database
    }

    fn sqlite_context() -> (egui::Context, Palette) {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        (ctx, Palette::dark())
    }

    #[test]
    fn selection_snapshot_stores_and_clears_json() {
        let ctx = egui::Context::default();
        assert!(current_selection_json(&ctx).is_none());
        let meta = TableMeta {
            source: "sqlite",
            path: "data.db",
            table: Some("notes"),
            sheet: None,
            preview_cap: SQL_ROW_CAP,
            row_offset: 0,
            col_offset: 0,
            note: None,
        };
        let selection = ViewerSelection::Table(build_table_selection(
            &meta,
            &["id".to_string(), "body".to_string()],
            &[vec!["1".to_string(), "one".to_string()]],
            CellBounds {
                row_start: 0,
                row_end: 0,
                col_start: 0,
                col_end: 1,
            },
            None,
        ));
        store_current_selection(&ctx, Some(&selection));
        let json = current_selection_json(&ctx).expect("selection json");
        let parsed: ViewerSelection = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, selection);
        assert!(json.contains("\"kind\":\"table\""));
        clear_current_selection(&ctx);
        assert!(current_selection_json(&ctx).is_none());
    }

    #[test]
    fn seeded_sqlite_selection_renders_bar_and_attaches_snippet() {
        let directory = temp_dir("sqlite-attach");
        let database = seeded_sqlite_database(&directory);
        let name = database.to_string_lossy().to_string();
        let (ctx, p) = sqlite_context();
        let table = "notes".to_string();
        let page = sqlite_page(&database, &table).unwrap();
        let salt = Id::unique((
            "viewers-data-table",
            (
                "sqlite-page",
                name.as_str(),
                &table,
                file_stamp(&database),
                table_content_hash(&page.headers, &page.rows),
            ),
        ));
        ctx.data_mut(|data| {
            data.insert_temp(
                salt.with("cell-selection"),
                CellSelection {
                    anchor_row: 1,
                    anchor_col: 0,
                    focus_row: 2,
                    focus_col: 1,
                },
            );
        });

        let (first, full) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &database,
            Vec::new(),
            egui::Modifiers::default(),
        );
        assert!(text_center(&full, "2×2 cells · rows 2–3").is_some());
        let selection = match first.selection_update {
            Some(Some(selection)) => selection,
            other => panic!("expected published selection, got {:?}", other.is_some()),
        };
        match &*selection {
            ViewerSelection::Table(selected) => {
                assert_eq!(selected.source, "sqlite");
                assert_eq!(selected.table.as_deref(), Some("notes"));
                assert_eq!(selected.row_start, 2);
                assert_eq!(selected.row_end, 3);
                assert_eq!(selected.columns, vec!["id", "body"]);
                assert_eq!(
                    selected.rows,
                    vec![
                        vec!["2".to_string(), "two".to_string()],
                        vec!["3".to_string(), "three".to_string()],
                    ]
                );
                assert!(selected.text.starts_with("SQLite · "));
                assert!(selected.text.contains("rows 2–3 of 5 preview rows"));
                assert!(selected.text.contains("not database row ids"));
                assert!(
                    selected
                        .text
                        .contains("```csv\nid,body\n2,two\n3,three\n```")
                );
            }
            other => panic!("expected table selection, got {other:?}"),
        }
        let attach_pos = text_center(&full, "Attach to chat").expect("attach chip");
        let clear_pos = text_center(&full, "Clear").expect("clear chip");

        let (pressed, _) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &database,
            press_at(attach_pos),
            egui::Modifiers::default(),
        );
        assert!(pressed.attach.is_none());
        let (released, _) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &database,
            release_at(attach_pos),
            egui::Modifiers::default(),
        );
        let snippet = released.attach.expect("attach request from the chip");
        assert_eq!(snippet.name, "notes rows 2-3.csv");
        assert!(snippet.description.contains("SQLite · "));
        assert!(
            snippet
                .text
                .contains("```csv\nid,body\n2,two\n3,three\n```")
        );
        assert!(released.selection_update.is_none());

        run_viewer_frame(
            &ctx,
            &p,
            &name,
            &database,
            press_at(clear_pos),
            egui::Modifiers::default(),
        );
        let (cleared, _) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &database,
            release_at(clear_pos),
            egui::Modifiers::default(),
        );
        assert!(cleared.attach.is_none());
        assert!(
            cleared
                .selection_update
                .is_some_and(|update| update.is_none()),
            "clearing publishes a cleared selection"
        );
        let (after, full) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &database,
            Vec::new(),
            egui::Modifiers::default(),
        );
        assert!(after.selection_update.is_none());
        assert!(text_center(&full, "Attach to chat").is_none());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn clicking_sqlite_cells_selects_and_shift_click_extends_the_rectangle() {
        let directory = temp_dir("sqlite-click");
        let database = directory.join("items.db");
        {
            let connection = Connection::open(&database).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);\
                     INSERT INTO items (id, label) VALUES (1,'alpha'),(2,'bravo'),(3,'charlie');",
                )
                .unwrap();
        }
        let name = database.to_string_lossy().to_string();
        let (ctx, p) = sqlite_context();
        let none = egui::Modifiers::default();

        let (initial, full) = run_viewer_frame(&ctx, &p, &name, &database, Vec::new(), none);
        assert!(initial.selection_update.is_none());
        let bravo = text_center(&full, "bravo").expect("bravo cell");
        // The hint bar keeps the table height stable, so cell positions stay valid.
        let charlie = text_center(&full, "charlie").expect("charlie cell");

        assert!(
            run_viewer_frame(&ctx, &p, &name, &database, press_at(bravo), none)
                .0
                .selection_update
                .is_none()
        );
        let (single, full) = run_viewer_frame(&ctx, &p, &name, &database, release_at(bravo), none);
        assert!(text_center(&full, "1×1 cells · rows 2–2").is_some());
        match single.selection_update {
            Some(Some(selection)) => match &*selection {
                ViewerSelection::Table(selected) => {
                    assert_eq!(selected.row_start, 2);
                    assert_eq!(selected.row_end, 2);
                    assert_eq!(selected.columns, vec!["label"]);
                    assert_eq!(selected.column_range, [1, 1]);
                    assert_eq!(selected.rows, vec![vec!["bravo".to_string()]]);
                }
                other => panic!("expected table selection, got {other:?}"),
            },
            other => panic!("expected selection update, got {:?}", other.is_some()),
        }

        let shift = egui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let mut shift_press = press_at(charlie);
        for event in &mut shift_press {
            if let egui::Event::PointerButton { modifiers, .. } = event {
                *modifiers = shift;
            }
        }
        run_viewer_frame(&ctx, &p, &name, &database, shift_press, shift);
        let mut shift_release = release_at(charlie);
        for event in &mut shift_release {
            if let egui::Event::PointerButton { modifiers, .. } = event {
                *modifiers = shift;
            }
        }
        let (extended, full) = run_viewer_frame(&ctx, &p, &name, &database, shift_release, shift);
        assert!(text_center(&full, "2×1 cells · rows 2–3").is_some());
        match extended.selection_update {
            Some(Some(selection)) => match &*selection {
                ViewerSelection::Table(selected) => {
                    assert_eq!(selected.row_start, 2);
                    assert_eq!(selected.row_end, 3);
                    assert_eq!(selected.columns, vec!["label"]);
                    assert_eq!(
                        selected.rows,
                        vec![vec!["bravo".to_string()], vec!["charlie".to_string()]]
                    );
                    assert_eq!(selected.column_range, [1, 1]);
                }
                other => panic!("expected table selection, got {other:?}"),
            },
            other => panic!("expected selection update, got {:?}", other.is_some()),
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn dragging_across_sqlite_cells_extends_the_rectangle() {
        let directory = temp_dir("sqlite-drag");
        let database = seeded_sqlite_database(&directory);
        let name = database.to_string_lossy().to_string();
        let (ctx, p) = sqlite_context();
        let none = egui::Modifiers::default();
        let (initial, full) = run_viewer_frame(&ctx, &p, &name, &database, Vec::new(), none);
        assert!(initial.selection_update.is_none());
        assert!(text_center(&full, "Click or drag cells to attach them to chat").is_some());
        let two = text_center(&full, "two").expect("two cell");
        let four = text_center(&full, "four").expect("four cell");

        let (pressed, _) = run_viewer_frame(&ctx, &p, &name, &database, press_at(two), none);
        assert!(pressed.selection_update.is_none());
        let (dragged, _) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &database,
            vec![egui::Event::PointerMoved(four)],
            none,
        );
        match dragged.selection_update {
            Some(Some(selection)) => match &*selection {
                ViewerSelection::Table(selected) => {
                    // Anchor from the press frame; the focus moves this frame.
                    assert_eq!((selected.row_start, selected.row_end), (2, 2));
                }
                other => panic!("expected table selection, got {other:?}"),
            },
            other => panic!("expected anchor selection, got {:?}", other.is_some()),
        }
        let (released, full) = run_viewer_frame(&ctx, &p, &name, &database, release_at(four), none);
        assert!(text_center(&full, "3×1 cells · rows 2–4").is_some());
        match released.selection_update {
            Some(Some(selection)) => match &*selection {
                ViewerSelection::Table(selected) => {
                    assert_eq!(selected.row_start, 2);
                    assert_eq!(selected.row_end, 4);
                    assert_eq!(selected.columns, vec!["body"]);
                    assert_eq!(
                        selected.rows,
                        vec![
                            vec!["two".to_string()],
                            vec!["three".to_string()],
                            vec!["four".to_string()],
                        ]
                    );
                }
                other => panic!("expected table selection, got {other:?}"),
            },
            other => panic!("expected selection update, got {:?}", other.is_some()),
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn seeded_docx_passages_publish_selection_and_attach_markdown() {
        let directory = temp_dir("docx-attach");
        let path = directory.join("report.docx");
        {
            let file = File::create(&path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file(
                    "word/document.xml",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            writer
                .write_all(
                    br#"<w:document><w:body><w:p><w:r><w:t>Alpha paragraph.</w:t></w:r></w:p><w:p><w:r><w:t>Beta paragraph.</w:t></w:r></w:p><w:p><w:r><w:t>Gamma paragraph.</w:t></w:r></w:p></w:body></w:document>"#,
                )
                .unwrap();
            writer.finish().unwrap();
        }
        let name = path.to_string_lossy().to_string();
        let (ctx, p) = sqlite_context();
        let key = Id::unique(("viewers-passage", name.as_str(), "docx", file_stamp(&path)));
        ctx.data_mut(|data| {
            data.insert_temp(
                key,
                PassageState {
                    anchor: 1,
                    focus: 2,
                },
            );
        });

        let (first, full) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &path,
            Vec::new(),
            egui::Modifiers::default(),
        );
        assert!(text_center(&full, "2 passages · Paragraphs 2–3").is_some());
        let selection = match first.selection_update {
            Some(Some(selection)) => selection,
            other => panic!("expected published selection, got {:?}", other.is_some()),
        };
        match &*selection {
            ViewerSelection::Passages(selected) => {
                assert_eq!(selected.source, "docx");
                assert_eq!(selected.range, "Paragraphs 2–3");
                assert_eq!(selected.blocks.len(), 2);
                assert_eq!(selected.blocks[0].label, "Paragraph 2");
                assert_eq!(selected.blocks[0].text, "Beta paragraph.");
                assert_eq!(selected.blocks[1].label, "Paragraph 3");
                assert_eq!(selected.blocks[1].text, "Gamma paragraph.");
                assert!(selected.text.starts_with("> Source: Word document · "));
                assert!(selected.text.contains("**Paragraph 2**\n\nBeta paragraph."));
                assert!(!selected.text.contains("Alpha paragraph."));
            }
            other => panic!("expected passage selection, got {other:?}"),
        }
        let attach_pos = text_center(&full, "Attach to chat").expect("attach chip");
        run_viewer_frame(
            &ctx,
            &p,
            &name,
            &path,
            press_at(attach_pos),
            egui::Modifiers::default(),
        );
        let (released, _) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &path,
            release_at(attach_pos),
            egui::Modifiers::default(),
        );
        let snippet = released.attach.expect("attach request from passage bar");
        assert_eq!(snippet.name, "report.docx Paragraphs 2–3.md");
        assert!(snippet.description.contains("Word document · "));
        assert!(snippet.text.contains("Gamma paragraph."));

        // Plain click on a paragraph selects it; Shift+click extends the range.
        let (_, full) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &path,
            Vec::new(),
            egui::Modifiers::default(),
        );
        let beta_pos = text_center(&full, "Beta paragraph.").expect("beta block");
        let gamma_pos = text_center(&full, "Gamma paragraph.").expect("gamma block");
        run_viewer_frame(
            &ctx,
            &p,
            &name,
            &path,
            press_at(beta_pos),
            egui::Modifiers::default(),
        );
        let (single, _) = run_viewer_frame(
            &ctx,
            &p,
            &name,
            &path,
            release_at(beta_pos),
            egui::Modifiers::default(),
        );
        match single.selection_update {
            Some(Some(selection)) => match &*selection {
                ViewerSelection::Passages(selected) => {
                    assert_eq!(selected.range, "Paragraph 2");
                    assert_eq!(selected.blocks.len(), 1);
                    assert_eq!(selected.blocks[0].text, "Beta paragraph.");
                }
                other => panic!("expected single passage, got {other:?}"),
            },
            other => panic!("expected selection update, got {:?}", other.is_some()),
        }

        let shift = egui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let mut shift_press = press_at(gamma_pos);
        for event in &mut shift_press {
            if let egui::Event::PointerButton { modifiers, .. } = event {
                *modifiers = shift;
            }
        }
        run_viewer_frame(&ctx, &p, &name, &path, shift_press, shift);
        let mut shift_release = release_at(gamma_pos);
        for event in &mut shift_release {
            if let egui::Event::PointerButton { modifiers, .. } = event {
                *modifiers = shift;
            }
        }
        let (extended, _) = run_viewer_frame(&ctx, &p, &name, &path, shift_release, shift);
        match extended.selection_update {
            Some(Some(selection)) => match &*selection {
                ViewerSelection::Passages(selected) => {
                    assert_eq!(selected.range, "Paragraphs 2–3");
                    assert_eq!(selected.blocks.len(), 2);
                }
                other => panic!("expected extended passage range, got {other:?}"),
            },
            other => panic!("expected selection update, got {:?}", other.is_some()),
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn csv_number_only_accepts_canonical_lossless_numbers() {
        assert_eq!(csv_number("42"), Some(42.0));
        assert_eq!(csv_number("  -3.25  "), Some(-3.25));
        assert_eq!(csv_number("0"), Some(0.0));
        assert_eq!(csv_number("1.5"), Some(1.5));
        assert_eq!(csv_number("0.000001"), Some(0.000001));
        assert_eq!(csv_number("00123"), None);
        assert_eq!(csv_number("9007199254740993"), None);
        assert_eq!(csv_number("1.50"), None);
        assert_eq!(csv_number("+1"), None);
        assert_eq!(csv_number("1e3"), None);
        assert_eq!(csv_number("NaN"), None);
        assert_eq!(csv_number("inf"), None);
        assert_eq!(csv_number(""), None);
        assert_eq!(csv_number("alpha"), None);
    }

    #[test]
    fn csv_export_keeps_ids_and_large_integers_as_text() {
        let directory = temp_dir("csv-export-types");
        let path = directory.join("report.csv");
        std::fs::write(
            &path,
            "id,code,big,amount\n00123,001,9007199254740993,42.5\n",
        )
        .unwrap();
        let exported = export_csv(&path).unwrap();
        let mut workbook = open_workbook_auto(&exported).unwrap();
        let range = workbook.worksheet_range("Sheet1").unwrap();
        use calamine::Data;
        assert!(
            matches!(range.get_value((1, 0)), Some(Data::String(value)) if value == "00123"),
            "{:?}",
            range.get_value((1, 0))
        );
        assert!(
            matches!(range.get_value((1, 1)), Some(Data::String(value)) if value == "001"),
            "{:?}",
            range.get_value((1, 1))
        );
        assert!(
            matches!(range.get_value((1, 2)), Some(Data::String(value)) if value == "9007199254740993"),
            "{:?}",
            range.get_value((1, 2))
        );
        assert!(
            matches!(range.get_value((1, 3)), Some(Data::Float(value)) if (*value - 42.5).abs() < f64::EPSILON),
            "{:?}",
            range.get_value((1, 3))
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn workbook_page_preserves_sheet_origin_for_headers_and_ranges() {
        let directory = temp_dir("xlsx-origin");
        let path = directory.join("offset.xlsx");
        {
            let mut workbook = rust_xlsxwriter::Workbook::new();
            let sheet = workbook.add_worksheet();
            // Used range starts at C5 (row index 4, column index 2).
            sheet.write_string(4, 2, "Name").unwrap();
            sheet.write_string(4, 3, "Count").unwrap();
            sheet.write_string(5, 2, "alpha").unwrap();
            sheet.write_number(5, 3, 42).unwrap();
            workbook.save(&path).unwrap();
        }
        let sheets = workbook_sheets(&path).unwrap();
        let sheet = &sheets[0];
        let page = workbook_page(&path, sheet).unwrap();
        assert_eq!(page.row_offset, 4);
        assert_eq!(page.col_offset, 2);
        assert_eq!(page.headers, vec!["C", "D"]);
        assert_eq!(page.rows[0], vec!["Name", "Count"]);
        assert_eq!(page.rows[1], vec!["alpha", "42"]);
        let meta = TableMeta {
            source: "spreadsheet",
            path: "offset.xlsx",
            table: None,
            sheet: Some(sheet.as_str()),
            preview_cap: OFFICE_ROW_CAP,
            row_offset: page.row_offset,
            col_offset: page.col_offset,
            note: None,
        };
        let selection = build_table_selection(
            &meta,
            &page.headers,
            &page.rows,
            CellBounds {
                row_start: 0,
                row_end: 1,
                col_start: 0,
                col_end: 1,
            },
            None,
        );
        assert_eq!(selection.range, format!("{sheet}!C5:D6"));
        assert_eq!(selection.row_offset, 4);
        assert_eq!(selection.col_offset, 2);
        assert!(
            selection
                .text
                .starts_with(&format!("Spreadsheet · offset.xlsx · {sheet}!C5:D6")),
            "{}",
            selection.text
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn table_selection_refreshes_after_external_edit_with_same_dimensions() {
        let directory = temp_dir("sqlite-reload");
        let database = directory.join("items.db");
        {
            let connection = Connection::open(&database).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT);\
                     INSERT INTO items (id, label) VALUES (1,'alpha'),(2,'bravo'),(3,'charlie');",
                )
                .unwrap();
        }
        let name = database.to_string_lossy().to_string();
        let (ctx, p) = sqlite_context();
        let none = egui::Modifiers::default();

        let (initial, full) = run_viewer_frame(&ctx, &p, &name, &database, Vec::new(), none);
        assert!(initial.selection_update.is_none());
        let bravo = text_center(&full, "bravo").expect("bravo cell");
        run_viewer_frame(&ctx, &p, &name, &database, press_at(bravo), none);
        let (single, _) = run_viewer_frame(&ctx, &p, &name, &database, release_at(bravo), none);
        match single.selection_update {
            Some(Some(selection)) => match &*selection {
                ViewerSelection::Table(selected) => {
                    assert_eq!(selected.rows, vec![vec!["bravo".to_string()]]);
                }
                other => panic!("expected table selection, got {other:?}"),
            },
            other => panic!("expected selection update, got {:?}", other.is_some()),
        }

        // Replace the cell value externally; row/column counts stay identical
        // (3 rows × 2 columns), only the text (and file stamp) change.
        std::thread::sleep(std::time::Duration::from_millis(25));
        {
            let connection = Connection::open(&database).unwrap();
            connection
                .execute_batch("UPDATE items SET label = 'BRAVISSIMO' WHERE id = 2;")
                .unwrap();
        }
        let (after_edit, full) = run_viewer_frame(&ctx, &p, &name, &database, Vec::new(), none);
        assert!(
            after_edit
                .selection_update
                .is_some_and(|update| update.is_none()),
            "stale selection must be cleared when the file changes"
        );
        assert!(text_center(&full, "Click or drag cells").is_some());
        let updated = text_center(&full, "BRAVISSIMO").expect("updated cell");
        run_viewer_frame(&ctx, &p, &name, &database, press_at(updated), none);
        let (refreshed, _) =
            run_viewer_frame(&ctx, &p, &name, &database, release_at(updated), none);
        match refreshed.selection_update {
            Some(Some(selection)) => match &*selection {
                ViewerSelection::Table(selected) => {
                    assert_eq!(selected.rows, vec![vec!["BRAVISSIMO".to_string()]]);
                    assert!(selected.text.contains("BRAVISSIMO"));
                    assert!(!selected.text.contains("bravo"));
                    assert!(selected.text.contains("rows 2–2 of 3 preview rows"));
                }
                other => panic!("expected refreshed table selection, got {other:?}"),
            },
            other => panic!("expected selection update, got {:?}", other.is_some()),
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn capped_entry_reads_reject_streams_longer_than_the_limit() {
        let data = vec![b'x'; 64];
        assert!(
            read_limited_entry(std::io::Cursor::new(data.as_slice()), 16)
                .unwrap()
                .is_none()
        );
        assert!(
            read_limited_entry(std::io::Cursor::new(data.as_slice()), 63)
                .unwrap()
                .is_none()
        );
        let exact = read_limited_entry(std::io::Cursor::new(data.as_slice()), 64)
            .unwrap()
            .unwrap();
        assert_eq!(exact.len(), 64);
        let smaller = read_limited_entry(std::io::Cursor::new(&data[..10]), 64)
            .unwrap()
            .unwrap();
        assert_eq!(smaller.len(), 10);
    }

    #[test]
    fn zip_entry_bytes_enforces_the_limit_even_for_small_caps() {
        let directory = temp_dir("zip-cap");
        let path = directory.join("bundle.zip");
        {
            let file = File::create(&path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("doc.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(&[b'a'; 64]).unwrap();
            writer.finish().unwrap();
        }
        let exact = zip_entry_bytes(&path, "doc.xml", 64).unwrap();
        assert_eq!(exact.len(), 64);
        let error = zip_entry_bytes(&path, "doc.xml", 63).unwrap_err();
        assert!(error.contains("too large"), "{error}");
        let missing = zip_entry_bytes(&path, "missing.xml", 64).unwrap_err();
        assert!(missing.contains("does not contain"), "{missing}");
        let _ = std::fs::remove_dir_all(directory);
    }
}
