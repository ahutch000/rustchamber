//! Media previews for the native diff workbench: image before/after, binary
//! metadata with a hex preview, and notebook cell alignment.

use std::collections::HashMap;

use eframe::egui::{self, Context, Id, Margin, RichText, Ui};

use crate::theme::{self, Palette};

pub const IMAGE_BYTE_LIMIT: usize = 8 * 1024 * 1024;
const IMAGE_MAX_DIMENSION: u32 = 8_192;
const IMAGE_MAX_PIXELS: u64 = 24_000_000;
const IMAGE_PREVIEW_MAX: u32 = 900;
const IMAGE_CACHE_ENTRIES: usize = 32;
const HEX_PREVIEW_BYTES: usize = 128;
const NOTEBOOK_CELL_CAP: usize = 400;
const NOTEBOOK_SOURCE_CAP: usize = 40_000;
const NOTEBOOK_OUTPUT_CAP: usize = 8_000;

#[derive(Clone)]
enum CachedImage {
    Ready(egui::TextureHandle),
    Failed(String),
}

#[derive(Default, Clone)]
struct ImageCache {
    revision: u64,
    entries: HashMap<String, CachedImage>,
}

pub fn human_size(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

fn extension(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_image_path(path: &str) -> bool {
    matches!(
        extension(path).as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
    )
}

pub fn is_notebook_path(path: &str) -> bool {
    extension(path) == "ipynb"
}

pub fn patch_is_binary(patch: &str) -> bool {
    patch.lines().any(|line| {
        line.starts_with("Binary files ")
            || line.starts_with("Binary file ")
            || line == "GIT binary patch"
    })
}

fn decode_image(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.len() > IMAGE_BYTE_LIMIT {
        return Err(format!(
            "Image is larger than {} and cannot be previewed.",
            human_size(IMAGE_BYTE_LIMIT)
        ));
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("Could not read image header: {error}"))?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| format!("Could not read image dimensions: {error}"))?;
    if width == 0 || height == 0 {
        return Err("The image has no pixels.".into());
    }
    if width > IMAGE_MAX_DIMENSION
        || height > IMAGE_MAX_DIMENSION
        || u64::from(width) * u64::from(height) > IMAGE_MAX_PIXELS
    {
        return Err("Image dimensions are too large to preview.".into());
    }
    let decoded = image::load_from_memory(bytes)
        .map_err(|error| format!("Could not decode image: {error}"))?
        .to_rgba8();
    let preview = if width > IMAGE_PREVIEW_MAX || height > IMAGE_PREVIEW_MAX {
        let scale = (IMAGE_PREVIEW_MAX as f32 / width.max(height) as f32).min(1.0);
        let target_width = ((width as f32 * scale).round() as u32).max(1);
        let target_height = ((height as f32 * scale).round() as u32).max(1);
        image::imageops::thumbnail(&decoded, target_width, target_height)
    } else {
        decoded
    };
    let (preview_width, preview_height) = preview.dimensions();
    Ok((preview_width, preview_height, preview.into_raw()))
}

fn image_cache_id() -> Id {
    Id::unique("diff-image-cache")
}

/// Decodes `bytes` into a texture, caching per diff revision so a refresh frees
/// stale textures. `key` identifies the blob spec (for example `:logo.png`).
pub fn image_texture(
    ctx: &Context,
    revision: u64,
    key: &str,
    bytes: &[u8],
) -> Result<egui::TextureHandle, String> {
    let mut cache = ctx
        .data(|data| data.get_temp::<ImageCache>(image_cache_id()))
        .unwrap_or_default();
    if cache.revision != revision {
        cache = ImageCache {
            revision,
            entries: HashMap::new(),
        };
    }
    if let Some(entry) = cache.entries.get(key) {
        return match entry {
            CachedImage::Ready(texture) => Ok(texture.clone()),
            CachedImage::Failed(message) => Err(message.clone()),
        };
    }
    if cache.entries.len() >= IMAGE_CACHE_ENTRIES {
        cache.entries.clear();
    }
    let entry = match decode_image(bytes) {
        Ok((width, height, rgba)) => {
            let color =
                egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
            let texture = ctx.load_texture(
                format!("diff-image:{key}:{revision}"),
                color,
                egui::TextureOptions::LINEAR,
            );
            CachedImage::Ready(texture)
        }
        Err(message) => CachedImage::Failed(message),
    };
    let result = match &entry {
        CachedImage::Ready(texture) => Ok(texture.clone()),
        CachedImage::Failed(message) => Err(message.clone()),
    };
    cache.entries.insert(key.to_string(), entry);
    ctx.data_mut(|data| data.insert_temp(image_cache_id(), cache));
    result
}

pub fn format_hex_preview(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "(empty file)".into();
    }
    let shown = bytes.len().min(HEX_PREVIEW_BYTES);
    let mut lines = Vec::new();
    for (row, chunk) in bytes[..shown].chunks(16).enumerate() {
        let mut line = format!("{:08x}  ", row * 16);
        for index in 0..16 {
            if let Some(byte) = chunk.get(index) {
                line.push_str(&format!("{byte:02x} "));
            } else {
                line.push_str("   ");
            }
            if index == 7 {
                line.push(' ');
            }
        }
        line.push(' ');
        for byte in chunk {
            line.push(if (0x20..=0x7e).contains(byte) {
                *byte as char
            } else {
                '.'
            });
        }
        lines.push(line);
    }
    if bytes.len() > shown {
        lines.push(format!("… {} more bytes", bytes.len() - shown));
    }
    lines.join("\n")
}

pub fn preview_size(texture: &egui::TextureHandle, max_width: f32, max_height: f32) -> egui::Vec2 {
    let natural = texture.size_vec2();
    let width = natural.x.max(1.0);
    let height = natural.y.max(1.0);
    let scale = (max_width / width)
        .min(max_height / height)
        .clamp(0.05, 1.0);
    egui::vec2((width * scale).max(40.0), (height * scale).max(40.0))
}

// --- Notebook diff ---------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotebookCell {
    Markdown(String),
    Code {
        source: String,
        outputs: Vec<String>,
    },
    Raw(String),
}

impl NotebookCell {
    fn same_content(&self, other: &NotebookCell) -> bool {
        self == other
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotebookChange {
    Unchanged,
    Modified,
    Added,
    Removed,
}

#[derive(Clone, Debug)]
pub struct NotebookDiffRow {
    pub change: NotebookChange,
    pub old: Option<NotebookCell>,
    pub new: Option<NotebookCell>,
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut clipped = text.chars().take(limit).collect::<String>();
    clipped.push('…');
    clipped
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
        .map(|text| truncate_chars(&text, NOTEBOOK_OUTPUT_CAP))
}

pub fn notebook_cells(text: &str) -> Result<Vec<NotebookCell>, String> {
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
        let source = truncate_chars(
            &cell.get("source").and_then(json_text).unwrap_or_default(),
            NOTEBOOK_SOURCE_CAP,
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
                            .take(20)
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

enum CellOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

fn align_notebook_cells(old: &[NotebookCell], new: &[NotebookCell]) -> Vec<NotebookDiffRow> {
    let n = old.len();
    let m = new.len();
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if old[i].same_content(&new[j]) {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old[i].same_content(&new[j]) {
            ops.push(CellOp::Equal(i, j));
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            ops.push(CellOp::Delete(i));
            i += 1;
        } else {
            ops.push(CellOp::Insert(j));
            j += 1;
        }
    }
    while i < n {
        ops.push(CellOp::Delete(i));
        i += 1;
    }
    while j < m {
        ops.push(CellOp::Insert(j));
        j += 1;
    }
    let mut rows = Vec::new();
    let mut index = 0;
    while index < ops.len() {
        match ops[index] {
            CellOp::Equal(oi, nj) => {
                rows.push(NotebookDiffRow {
                    change: NotebookChange::Unchanged,
                    old: Some(old[oi].clone()),
                    new: Some(new[nj].clone()),
                });
                index += 1;
            }
            _ => {
                let mut deletes = Vec::new();
                let mut inserts = Vec::new();
                while index < ops.len() {
                    match ops[index] {
                        CellOp::Delete(oi) => deletes.push(oi),
                        CellOp::Insert(nj) => inserts.push(nj),
                        CellOp::Equal(..) => break,
                    }
                    index += 1;
                }
                let paired = deletes.len().min(inserts.len());
                for pair in 0..paired {
                    let old_cell = old[deletes[pair]].clone();
                    let new_cell = new[inserts[pair]].clone();
                    let change = if old_cell.same_content(&new_cell) {
                        NotebookChange::Unchanged
                    } else {
                        NotebookChange::Modified
                    };
                    rows.push(NotebookDiffRow {
                        change,
                        old: Some(old_cell),
                        new: Some(new_cell),
                    });
                }
                for &oi in &deletes[paired..] {
                    rows.push(NotebookDiffRow {
                        change: NotebookChange::Removed,
                        old: Some(old[oi].clone()),
                        new: None,
                    });
                }
                for &nj in &inserts[paired..] {
                    rows.push(NotebookDiffRow {
                        change: NotebookChange::Added,
                        old: None,
                        new: Some(new[nj].clone()),
                    });
                }
            }
        }
    }
    rows
}

pub fn notebook_diff(old: Option<&str>, new: Option<&str>) -> Result<Vec<NotebookDiffRow>, String> {
    let old_cells = match old {
        Some(text) => notebook_cells(text)?,
        None => Vec::new(),
    };
    let new_cells = match new {
        Some(text) => notebook_cells(text)?,
        None => Vec::new(),
    };
    Ok(align_notebook_cells(&old_cells, &new_cells))
}

pub fn changed_cell_count(rows: &[NotebookDiffRow]) -> usize {
    rows.iter()
        .filter(|row| row.change != NotebookChange::Unchanged)
        .count()
}

fn cell_preview(ui: &mut Ui, p: &Palette, label: &str, cell: &NotebookCell, tint: egui::Color32) {
    ui.label(
        RichText::new(label)
            .font(theme::font_semibold(10.5))
            .color(tint),
    );
    match cell {
        NotebookCell::Markdown(text) | NotebookCell::Raw(text) => {
            ui.add(
                egui::Label::new(
                    RichText::new(truncate_chars(text, 4000))
                        .font(theme::font_mono(theme::TEXT_CODE))
                        .color(p.body),
                )
                .wrap(),
            );
        }
        NotebookCell::Code { source, outputs } => {
            ui.add(
                egui::Label::new(
                    RichText::new(truncate_chars(source, 4000))
                        .font(theme::font_mono(theme::TEXT_CODE))
                        .color(p.body),
                )
                .wrap(),
            );
            if !outputs.is_empty() {
                ui.add_space(2.0);
                for output in outputs.iter().take(4) {
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate_chars(output, 600))
                                .font(theme::font_mono(11.0))
                                .color(p.fg_muted),
                        )
                        .wrap(),
                    );
                }
            }
        }
    }
}

pub fn notebook_diff_view(ui: &mut Ui, p: &Palette, rows: &[NotebookDiffRow]) {
    let changed = changed_cell_count(rows);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(
            RichText::new(format!(
                "Notebook · {changed} changed {}",
                if changed == 1 { "cell" } else { "cells" }
            ))
            .font(theme::font_medium(12.5))
            .color(p.fg_muted),
        );
    });
    ui.add_space(4.0);
    if changed == 0 {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("No cell content changes in this notebook diff.")
                    .font(theme::font(12.5))
                    .color(p.fg_muted),
            );
        });
        ui.add_space(6.0);
        return;
    }
    for (index, row) in rows.iter().enumerate() {
        if row.change == NotebookChange::Unchanged {
            continue;
        }
        let (label, color) = match row.change {
            NotebookChange::Modified => ("Modified", p.coral),
            NotebookChange::Added => ("Added", p.green),
            NotebookChange::Removed => ("Removed", p.red),
            NotebookChange::Unchanged => continue,
        };
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 4.0).max(160.0));
                egui::Frame::new()
                    .fill(p.card)
                    .corner_radius(egui::CornerRadius::same(theme::radius::MD))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width((ui.available_width() - 20.0).max(120.0));
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(label)
                                    .font(theme::font_semibold(11.5))
                                    .color(color),
                            );
                            ui.label(
                                RichText::new(format!("cell {}", index + 1))
                                    .font(theme::font(11.5))
                                    .color(p.fg_faint),
                            );
                        });
                        ui.add_space(4.0);
                        match row.change {
                            NotebookChange::Removed => {
                                if let Some(old) = &row.old {
                                    cell_preview(ui, p, "Before", old, p.red);
                                }
                            }
                            NotebookChange::Added => {
                                if let Some(new) = &row.new {
                                    cell_preview(ui, p, "After", new, p.green);
                                }
                            }
                            _ => {
                                if let Some(old) = &row.old {
                                    cell_preview(ui, p, "Before", old, p.red);
                                }
                                if let Some(new) = &row.new {
                                    ui.add_space(4.0);
                                    cell_preview(ui, p, "After", new, p.green);
                                }
                            }
                        }
                    });
            });
        });
        ui.add_space(6.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_hex_preview_are_readable() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(2 * 1024 * 1024), "2.0 MB");
        let hex = format_hex_preview(b"PNG\x00\x01");
        assert!(hex.starts_with("00000000  50 4e 47 00 01 "));
        assert!(hex.contains("PNG.."));
        assert_eq!(format_hex_preview(&[]), "(empty file)");
        let long = vec![0xab; HEX_PREVIEW_BYTES + 10];
        let preview = format_hex_preview(&long);
        assert!(preview.contains("10 more bytes"));
    }

    #[test]
    fn invalid_image_bytes_fail_without_panicking() {
        assert!(decode_image(b"not an image").is_err());
        assert!(decode_image(&[]).is_err());
    }

    #[test]
    fn image_and_notebook_detection_use_extensions() {
        assert!(is_image_path("assets/logo.PNG"));
        assert!(is_image_path("photo.jpeg"));
        assert!(!is_image_path("icon.svg"));
        assert!(!is_image_path("code.rs"));
        assert!(is_notebook_path("notebooks/analysis.ipynb"));
        assert!(patch_is_binary("Binary files a/x and b/x differ\n"));
        assert!(patch_is_binary("GIT binary patch\nliteral 3\n"));
        assert!(!patch_is_binary("+let x = 1;\n"));
    }

    #[test]
    fn notebook_cells_read_markdown_code_and_outputs() {
        let notebook = r##"{
            "cells": [
                {"cell_type": "markdown", "source": ["# Title\n", "Body"]},
                {"cell_type": "code", "source": "print(1)\n", "outputs": [
                    {"output_type": "stream", "text": ["1\n"]},
                    {"output_type": "execute_result", "data": {"text/plain": ["2"]}}
                ]}
            ]
        }"##;
        let cells = notebook_cells(notebook).unwrap();
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0], NotebookCell::Markdown("# Title\nBody".into()));
        match &cells[1] {
            NotebookCell::Code { source, outputs } => {
                assert_eq!(source, "print(1)\n");
                assert_eq!(outputs, &vec!["1\n".to_string(), "2".to_string()]);
            }
            _ => panic!("expected a code cell"),
        }
        assert!(notebook_cells("{}").is_err());
        assert!(notebook_cells("not json").is_err());
    }

    #[test]
    fn notebook_alignment_marks_modified_added_and_removed_cells() {
        let old = r#"{"cells": [
            {"cell_type": "markdown", "source": "intro"},
            {"cell_type": "code", "source": "x = 1", "outputs": []},
            {"cell_type": "code", "source": "y = 2", "outputs": []}
        ]}"#;
        let new = r#"{"cells": [
            {"cell_type": "markdown", "source": "intro"},
            {"cell_type": "code", "source": "x = 1", "outputs": [{"text": "1"}]},
            {"cell_type": "code", "source": "z = 3", "outputs": []}
        ]}"#;
        let rows = notebook_diff(Some(old), Some(new)).unwrap();
        assert_eq!(
            rows.iter().map(|row| row.change).collect::<Vec<_>>(),
            vec![
                NotebookChange::Unchanged,
                NotebookChange::Modified,
                NotebookChange::Modified,
            ]
        );
        assert_eq!(changed_cell_count(&rows), 2);

        let added = notebook_diff(
            Some(old),
            Some(
                r#"{"cells": [
            {"cell_type": "markdown", "source": "intro"},
            {"cell_type": "code", "source": "x = 1", "outputs": []},
            {"cell_type": "code", "source": "y = 2", "outputs": []},
            {"cell_type": "markdown", "source": "outro"}
        ]}"#,
            ),
        )
        .unwrap();
        assert_eq!(added.last().unwrap().change, NotebookChange::Added);
        assert!(
            added
                .iter()
                .filter(|row| row.change == NotebookChange::Unchanged)
                .count()
                == 3
        );

        let removed = notebook_diff(
            Some(old),
            Some(r#"{"cells": [{"cell_type": "markdown", "source": "intro"}]}"#),
        )
        .unwrap();
        assert_eq!(
            removed
                .iter()
                .filter(|row| row.change == NotebookChange::Removed)
                .count(),
            2
        );

        // A new notebook has every cell added; a deleted one has every cell removed.
        let fresh = notebook_diff(
            None,
            Some(r#"{"cells": [{"cell_type": "code", "source": "a"}]}"#),
        )
        .unwrap();
        assert_eq!(fresh[0].change, NotebookChange::Added);
        let gone = notebook_diff(
            Some(r#"{"cells": [{"cell_type": "code", "source": "a"}]}"#),
            None,
        )
        .unwrap();
        assert_eq!(gone[0].change, NotebookChange::Removed);
    }

    #[test]
    fn notebook_output_changes_show_as_modified_cells() {
        let old = r#"{"cells": [{"cell_type": "code", "source": "print(1)", "outputs": [{"text": "1"}]}]}"#;
        let new = r#"{"cells": [{"cell_type": "code", "source": "print(1)", "outputs": [{"text": "2"}]}]}"#;
        let rows = notebook_diff(Some(old), Some(new)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].change, NotebookChange::Modified);
    }
}
