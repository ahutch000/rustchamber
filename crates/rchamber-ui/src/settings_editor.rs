use std::collections::BTreeMap;

use eframe::egui::{self, Align, Id, Layout, Margin, RichText, Stroke, Ui, Vec2};

use rchamber_app::Action;

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::settings::{page_column, page_header};
use crate::surfaces::editor_format;
use crate::theme::{self, Palette};
use crate::widgets;

#[derive(Clone, Default)]
struct EditorSettingsUi {
    loaded: bool,
    drafts: BTreeMap<String, String>,
    errors: BTreeMap<String, String>,
    saved: Option<String>,
    shell_error: Option<String>,
    shell_custom: String,
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let state_id = Id::unique("rchamber.settings.editor.ui");
    let mut state = ui
        .data(|data| data.get_temp::<EditorSettingsUi>(state_id))
        .unwrap_or_default();
    if !state.loaded {
        state.loaded = true;
        app.backend.send(Action::RefreshSearchStatus);
        state.shell_custom = app.settings.terminal_shell.clone().unwrap_or_default();
        for key in editor_format::FORMATTER_LANGUAGES {
            let command = editor_format::configured_formatter(&app.settings.editor_formatters, key)
                .unwrap_or_default()
                .to_string();
            state.drafts.insert(key.to_string(), command);
        }
    }

    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        page_header(
            ui,
            p,
            "Editor",
            "Tree-sitter highlighting, offline diagnostics, go-to-definition, format on save, and the local search index. No language server is required.",
        );

        card(ui, p, "Editing", |ui| {
            let mut highlight = app.settings.editor_highlight;
            if toggle_row(
                ui,
                p,
                "Syntax highlighting",
                "Color Rust, JSON, JavaScript, and Python with the bundled Tree-sitter grammars. Diagnostics and go-to-definition keep working when this is off.",
                &mut highlight,
                true,
            ) {
                app.settings.editor_highlight = highlight;
                app.settings.save();
            }
            ui.add_space(theme::SPACE_3);
            divider(ui, p);
            ui.add_space(theme::SPACE_3);
            let mut format_on_save = app.settings.editor_format_on_save;
            if toggle_row(
                ui,
                p,
                "Format on save",
                "Run the matching formatter below on a background thread before a local file is written. Formatting never touches remote, read-only, or large files. When formatting fails, times out, or no formatter is configured, the file is still saved unformatted and a toast explains why.",
                &mut format_on_save,
                true,
            ) {
                app.settings.editor_format_on_save = format_on_save;
                app.settings.save();
            }
        });

        card(ui, p, "Search index", |ui| {
            muted(
                ui,
                p,
                "Message search and the palette index are stored in search.sqlite in the config folder. It is a local, rebuildable cache with private permissions: never sealed by the vault, never included in export bundles, and safe to clear at any time. Clearing or rebuilding never deletes sessions.",
            );
            ui.add_space(theme::SPACE_3);
            let status = app.model.search_status.clone();
            let size = if status.size_bytes < 1024 {
                format!("{} B", status.size_bytes)
            } else if status.size_bytes < 1024 * 1024 {
                format!("{:.1} KB", status.size_bytes as f64 / 1024.0)
            } else {
                format!("{:.1} MB", status.size_bytes as f64 / (1024.0 * 1024.0))
            };
            let state_label = if status.indexing {
                format!("Indexing {}/{}", status.done, status.total)
            } else if status.error.is_some() {
                "Index error".to_string()
            } else {
                "Up to date".to_string()
            };
            let (pill_fg, pill_bg) = if status.error.is_some() {
                (p.error_text, p.error_soft)
            } else if status.indexing {
                (p.info_text, p.info_soft)
            } else {
                (p.success_text, p.success_soft)
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                widgets::pill(ui, &state_label, pill_fg, pill_bg, None);
            });
            ui.add_space(theme::SPACE_2);
            muted(
                ui,
                p,
                &format!(
                    "{} {} · {} {} · {}",
                    status.sessions,
                    if status.sessions == 1 {
                        "session"
                    } else {
                        "sessions"
                    },
                    status.messages,
                    if status.messages == 1 {
                        "message"
                    } else {
                        "messages"
                    },
                    size
                ),
            );
            if let Some(error) = status.error.as_deref() {
                ui.add_space(theme::SPACE_2);
                ui.add(
                    egui::Label::new(
                        RichText::new(error)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.error_text),
                    )
                    .wrap(),
                );
            }
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                if widgets::secondary_button(ui, "Rebuild index", Some(Icon::Refresh), p).clicked()
                {
                    app.backend.send(Action::ReindexSearch);
                }
                if widgets::ghost_button(ui, "Clear index", Some(Icon::Trash), p).clicked() {
                    app.backend.send(Action::ClearSearchIndex);
                }
            });
        });

        terminal_card(ui, app, p, &mut state);

        card(ui, p, "Built-in editor services", |ui| {
            hint_row(
                ui,
                p,
                "Diagnostics",
                "Parse errors appear as gutter markers, a toolbar error count, and a dismissible strip above the editor. Click an error to jump to its line.",
            );
            hint_row(
                ui,
                p,
                "Go to definition",
                "Press F12, Ctrl+Click (Cmd+Click on macOS) an identifier, or right-click → Go to definition. Same-file definitions jump immediately; several candidates open a chooser. Local workspaces are scanned in the background (same language, up to 5000 files and 3 seconds, skipping .git, target, node_modules, and dist). Remote workspaces never run definition lookup.",
            );
            hint_row(
                ui,
                p,
                "Format document",
                "Press Shift+Alt+F (Shift+Option+F on macOS) or use the Format button in the file toolbar to format without saving. Format on save uses the same command.",
            );
            hint_row(
                ui,
                p,
                "Offline by design",
                "Highlighting, diagnostics, and go-to-definition are built in and run offline. Formatting only calls the commands you configure below.",
            );
        });

        card(ui, p, "Formatters", |ui| {
            muted(
                ui,
                p,
                "Commands run directly, without a shell, with the file text on stdin and formatted text read back from stdout (up to 4 MB, 10 second timeout). Arguments are split with quote support; quote paths that contain spaces. Use {path} where a tool expects the local file path. The workspace folder is the working directory.",
            );
            ui.add_space(theme::SPACE_2);
            muted(
                ui,
                p,
                "Examples: rustfmt --edition 2024 --emit stdout · prettier --stdin-filepath {path} · ruff format --stdin-filename {path} - · taplo fmt --stdin-filepath {path} -",
            );
            for key in editor_format::FORMATTER_LANGUAGES {
                ui.add_space(theme::SPACE_3);
                divider(ui, p);
                ui.add_space(theme::SPACE_3);
                formatter_row(ui, app, p, &mut state, key);
            }
            ui.add_space(theme::SPACE_3);
            divider(ui, p);
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                if widgets::ghost_button(ui, "Reset all formatters", Some(Icon::Trash), p).clicked() {
                    for key in editor_format::FORMATTER_LANGUAGES {
                        state.drafts.insert(key.to_string(), String::new());
                        editor_format::clear_formatter(&mut app.settings.editor_formatters, key);
                    }
                    app.settings.editor_formatters.clear();
                    state.errors.clear();
                    state.saved = None;
                    app.settings.save();
                }
                muted_inline(
                    ui,
                    p,
                    "Clearing leaves format on save without a command; saves then report the missing formatter.",
                );
            });
        });
    });

    ui.data_mut(|data| data.insert_temp(state_id, state));
}

fn terminal_card(ui: &mut Ui, app: &mut RustChamber, p: &Palette, state: &mut EditorSettingsUi) {
    card(ui, p, "Terminal", |ui| {
        muted(
            ui,
            p,
            "The shell choice applies to new terminal tabs only. Open tabs keep the shell they started with.",
        );
        ui.add_space(theme::SPACE_3);

        let catalog = rchamber_term::shell_catalog();
        let saved = app.settings.terminal_shell.clone();
        let saved_check = rchamber_term::resolve_shell(saved.as_deref());

        ui.label(
            RichText::new("Shell for new tabs")
                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                .color(p.fg),
        );
        ui.add_space(theme::SPACE_2);

        let mut options: Vec<(String, String)> = vec![(
            String::new(),
            format!(
                "Platform default — {} ({})",
                rchamber_term::label_for(&catalog.default),
                catalog.default
            ),
        )];
        for shell in &catalog.shells {
            options.push((
                shell.path.clone(),
                format!("{} — {}", shell.label, shell.path),
            ));
        }
        let mut selected = match &saved_check {
            Ok(Some(path)) => path.clone(),
            _ => String::new(),
        };
        if widgets::select(ui, &mut selected, &options, "Platform default", p) {
            let requested = if selected.is_empty() {
                None
            } else {
                Some(selected.as_str())
            };
            match rchamber_term::resolve_shell(requested) {
                Ok(resolved) => {
                    app.settings.terminal_shell = resolved.clone();
                    state.shell_error = None;
                    state.shell_custom = resolved.unwrap_or_default();
                    app.settings.save();
                }
                Err(message) => state.shell_error = Some(message),
            }
        }
        if let Err(message) = &saved_check {
            ui.add_space(theme::SPACE_2);
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Saved shell is not available: {message} New tabs use the platform default until you choose another shell."
                    ))
                    .font(theme::font(theme::TEXT_META))
                    .color(p.error_text),
                )
                .wrap(),
            );
        }

        ui.add_space(theme::SPACE_3);
        ui.label(
            RichText::new("Use a specific path")
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg_muted),
        );
        ui.add_space(theme::SPACE_2);
        let mut apply_custom = false;
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_2;
            let buttons_width = 176.0;
            let field_width = (ui.available_width() - buttons_width).max(140.0);
            let response = ui
                .allocate_ui_with_layout(
                    Vec2::new(field_width, widgets::INPUT_HEIGHT),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_width(field_width);
                        let response = widgets::text_field_ex(
                            ui,
                            &mut state.shell_custom,
                            "Full path to a shell executable",
                            state.shell_error.is_some(),
                            true,
                            p,
                            Id::unique("settings.editor.terminal.shell_path"),
                        );
                        widgets::name(&response, "Terminal shell path");
                        response
                    },
                )
                .inner;
            if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                apply_custom = true;
            }
            if widgets::secondary_button(ui, "Use path", None, p).clicked() {
                apply_custom = true;
            }
            if widgets::ghost_button(ui, "Default", None, p).clicked() {
                reset = true;
            }
        });
        if apply_custom {
            let raw = state.shell_custom.trim().to_string();
            let requested = (!raw.is_empty()).then_some(raw.as_str());
            match rchamber_term::resolve_shell(requested) {
                Ok(resolved) => {
                    app.settings.terminal_shell = resolved.clone();
                    state.shell_custom = resolved.unwrap_or_default();
                    state.shell_error = None;
                    app.settings.save();
                }
                Err(message) => state.shell_error = Some(message),
            }
        }
        if reset {
            state.shell_custom.clear();
            state.shell_error = None;
            if app.settings.terminal_shell.is_some() {
                app.settings.terminal_shell = None;
                app.settings.save();
            }
        }
        if let Some(message) = &state.shell_error {
            ui.add_space(theme::SPACE_2);
            ui.add(
                egui::Label::new(
                    RichText::new(message)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.error_text),
                )
                .wrap(),
            );
        }
        muted(
            ui,
            p,
            &format!("Available on this machine: {}", catalog.shells.len()),
        );

        ui.add_space(theme::SPACE_3);
        divider(ui, p);
        ui.add_space(theme::SPACE_3);
        let mut login = app.settings.terminal_login_shell;
        let login_enabled = !cfg!(windows);
        if toggle_row(
            ui,
            p,
            "Login shell",
            "Start new shells as login shells (passes -l so profile scripts run). macOS and Linux only; Windows shells ignore it. Existing tabs are not restarted.",
            &mut login,
            login_enabled,
        ) {
            app.settings.terminal_login_shell = login;
            app.settings.save();
        }
        if !login_enabled {
            muted(ui, p, "Windows shells do not take a login flag.");
        }
    });
}

fn formatter_row(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    state: &mut EditorSettingsUi,
    key: &'static str,
) {
    let label = editor_format::formatter_display_name(key);
    let configured =
        editor_format::configured_formatter(&app.settings.editor_formatters, key).is_some();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_2;
        ui.label(
            RichText::new(label)
                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                .color(p.fg),
        );
        let (pill_label, pill_fg, pill_bg) = if configured {
            ("Configured", p.success_text, p.success_soft)
        } else {
            ("Not set", p.fg_muted, p.tag_bg)
        };
        widgets::pill(ui, pill_label, pill_fg, pill_bg, None);
        if state.saved.as_deref() == Some(key) {
            widgets::pill(ui, "Saved", p.info_text, p.info_soft, None);
        }
    });
    ui.add_space(theme::SPACE_2);

    let error = state.errors.get(key).cloned();
    let example = formatter_example(key);
    let mut save = false;
    let mut clear = false;
    let has_value = !state.drafts.get(key).map(String::is_empty).unwrap_or(true) || configured;
    {
        let draft = state.drafts.entry(key.to_string()).or_default();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_2;
            let buttons_width = 136.0;
            let field_width = (ui.available_width() - buttons_width).max(140.0);
            ui.allocate_ui_with_layout(
                Vec2::new(field_width, widgets::INPUT_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(field_width);
                    let response = formatter_field(ui, p, key, draft, error.is_some());
                    if response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter))
                    {
                        save = true;
                    }
                },
            );
            if widgets::secondary_button(ui, "Save", None, p).clicked() {
                save = true;
            }
            ui.add_enabled_ui(has_value, |ui| {
                if widgets::ghost_button(ui, "Clear", None, p).clicked() {
                    clear = true;
                }
            });
        });
    }

    if save {
        let command = state
            .drafts
            .get(key)
            .map(|draft| draft.trim().to_string())
            .unwrap_or_default();
        if command.is_empty() {
            editor_format::clear_formatter(&mut app.settings.editor_formatters, key);
            state.errors.remove(key);
            state.saved = None;
            app.settings.save();
        } else {
            match editor_format::formatter_plan(&command, "{path}") {
                Ok(_) => {
                    state.drafts.insert(key.to_string(), command.clone());
                    editor_format::set_formatter(
                        &mut app.settings.editor_formatters,
                        key,
                        &command,
                    );
                    state.errors.remove(key);
                    state.saved = Some(key.to_string());
                    app.settings.save();
                }
                Err(message) => {
                    state.errors.insert(key.to_string(), message);
                    state.saved = None;
                }
            }
        }
    }
    if clear {
        state.drafts.insert(key.to_string(), String::new());
        editor_format::clear_formatter(&mut app.settings.editor_formatters, key);
        state.errors.remove(key);
        state.saved = None;
        app.settings.save();
    }

    ui.add_space(theme::SPACE_2);
    if let Some(message) = state.errors.get(key) {
        ui.add(
            egui::Label::new(
                RichText::new(message)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.error_text),
            )
            .wrap(),
        );
        ui.add_space(2.0);
    }
    muted(ui, p, &format!("Example: {example}"));
}

/// Accessible name for a formatter command field. The visible placeholder is
/// the example command, so the field is named explicitly by language instead
/// of letting assistive tech announce the example as the field's label.
fn formatter_accessible_name(key: &str) -> String {
    format!(
        "{} formatter command",
        editor_format::formatter_display_name(key)
    )
}

fn formatter_field(
    ui: &mut Ui,
    p: &Palette,
    key: &'static str,
    draft: &mut String,
    error: bool,
) -> egui::Response {
    let response = widgets::text_field_ex(
        ui,
        draft,
        formatter_example(key),
        error,
        true,
        p,
        Id::unique(("settings.editor.formatter", key)),
    );
    widgets::name(&response, &formatter_accessible_name(key));
    response
}

fn formatter_example(key: &str) -> &'static str {
    match key {
        "rust" => "rustfmt --edition 2024 --emit stdout",
        "json" | "ts" | "js" | "markdown" => "prettier --stdin-filepath {path}",
        "python" => "ruff format --stdin-filename {path} -",
        "toml" => "taplo fmt --stdin-filepath {path} -",
        _ => "",
    }
}

fn card(ui: &mut Ui, p: &Palette, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::XL)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.label(
                RichText::new(title)
                    .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add_space(theme::SPACE_3);
            add(ui);
        });
    ui.add_space(theme::SPACE_4);
}

fn divider(ui: &mut Ui, p: &Palette) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(theme::HAIRLINE, p.border_soft),
    );
}

fn muted(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn muted_inline(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_MICRO))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn hint_row(ui: &mut Ui, p: &Palette, title: &str, text: &str) {
    ui.label(
        RichText::new(title)
            .font(theme::font_medium(theme::TEXT_UI_LABEL))
            .color(p.fg),
    );
    ui.add_space(2.0);
    muted(ui, p, text);
    ui.add_space(theme::SPACE_3);
}

fn toggle_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    description: &str,
    on: &mut bool,
    enabled: bool,
) -> bool {
    let width = ui.available_width();
    let text_width = (width - 60.0).max(120.0);
    let mut toggled = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_2;
        ui.allocate_ui_with_layout(
            Vec2::new(text_width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_width(text_width);
                ui.label(
                    RichText::new(label)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(if enabled { p.fg } else { p.fg_muted }),
                );
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(description)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    )
                    .wrap(),
                );
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            let response = widgets::switch_ex(ui, on, widgets::SwitchSize::Default, enabled, p);
            if enabled && response.clicked() {
                toggled = true;
            }
        });
    });
    toggled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_formatter_slot_has_an_example_command() {
        for key in editor_format::FORMATTER_LANGUAGES {
            let example = formatter_example(key);
            assert!(!example.is_empty(), "missing example for {key}");
            let plan = editor_format::formatter_plan(example, "C:\\work\\file.txt")
                .unwrap_or_else(|error| panic!("bad example for {key}: {error}"));
            assert!(!plan.program.is_empty());
            let name = formatter_accessible_name(key);
            assert!(name.contains("formatter command"), "{name}");
            assert!(!name.contains(&plan.program), "{name}");
        }
        assert_eq!(formatter_accessible_name("rust"), "Rust formatter command");
        assert_eq!(
            formatter_accessible_name("js"),
            "JavaScript formatter command"
        );
        assert_eq!(
            formatter_accessible_name("ts"),
            "TypeScript formatter command"
        );
    }

    #[test]
    fn formatter_fields_are_named_by_language_not_by_example() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = Palette::dark();
        let mut draft = String::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            formatter_field(ui, &p, "rust", &mut draft, false);
        });
        output.textures_delta.clear();
        let update = output
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        let labels: Vec<&str> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label())
            .collect();
        assert!(
            labels.contains(&"Rust formatter command"),
            "labels: {labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label.contains("rustfmt")),
            "example leaked into accessible name: {labels:?}"
        );
    }
}
