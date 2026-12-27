use eframe::egui::{self, Id, Layout, Margin, RichText, Stroke, Ui, Vec2};

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::os_integration;
use crate::settings::{page_column, page_header};
use crate::theme::{self, Palette};
use crate::widgets;

const EXAMPLE_LINK: &str = "rchamber://session/ses_example";

#[derive(Clone, Default)]
struct DesktopUi {
    loaded: bool,
    hotkey_draft: String,
    hotkey_error: Option<String>,
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let state_id = Id::unique("rchamber.settings.desktop.ui");
    let mut state = ui
        .data(|data| data.get_temp::<DesktopUi>(state_id))
        .unwrap_or_default();
    if !state.loaded {
        state.loaded = true;
        state.hotkey_draft = app.settings.summon_hotkey.clone().unwrap_or_default();
    }

    let tray_supported = os_integration::tray_supported();
    let hotkey_supported = os_integration::hotkey_supported();
    let tray_active = app.os.tray_active();
    let tray_error = app.os.tray_error();
    let hotkey_status = app.os.hotkey_status();
    let notification_error = os_integration::last_notification_error();
    let config_dir = os_integration::config_dir();

    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        page_header(
            ui,
            p,
            "Desktop Integration",
            "Tray and menu-bar status, a summon shortcut, notifications, rchamber:// links, and extra windows.",
        );

        // ------------------------------------------------------------- tray
        card(ui, p, "Tray and menu bar", |ui| {
            let mut tray = tray_supported && app.settings.desktop_tray;
            let tray_description = if tray_supported {
                "A tray icon shows the server connection, whether the active session is working, and pending permission requests from any session. Its menu opens RustChamber, starts a new session, and quits."
            } else {
                "Tray and menu-bar status are available on Windows and macOS. On Linux use your desktop's notifications and the summon command below."
            };
            if toggle_row(
                ui,
                p,
                "Show RustChamber in the system tray or menu bar",
                tray_description,
                &mut tray,
                tray_supported,
            ) {
                app.settings.desktop_tray = tray;
                if !tray {
                    app.settings.close_to_tray = false;
                }
                app.settings.save();
                ui.ctx().request_repaint();
            }
            if tray_supported {
                ui.add_space(theme::SPACE_2);
                if tray_active {
                    status_line(ui, p, "Tray icon active.", p.success_text);
                } else if let Some(error) = tray_error.as_deref() {
                    status_line(ui, p, error, p.error_text);
                } else if app.settings.desktop_tray {
                    status_line(ui, p, "Tray icon is not active yet.", p.fg_muted);
                }
            }

            ui.add_space(theme::SPACE_3);
            divider(ui, p);
            ui.add_space(theme::SPACE_3);

            let mut close_to_tray = tray_supported && app.settings.close_to_tray;
            let close_enabled = tray_supported && app.settings.desktop_tray;
            if toggle_row(
                ui,
                p,
                "Close to tray",
                "The window's close button hides RustChamber to the tray while sessions, notifications, and the summon shortcut keep running. Only Quit from the tray menu exits.",
                &mut close_to_tray,
                close_enabled,
            ) {
                app.settings.close_to_tray = close_to_tray;
                app.settings.save();
                ui.ctx().request_repaint();
            }
            if !tray_supported {
                ui.add_space(theme::SPACE_2);
                muted(ui, p, "Close to tray is unavailable on Linux.");
            } else if app.settings.close_to_tray && app.settings.desktop_tray && !tray_active {
                ui.add_space(theme::SPACE_2);
                status_line(
                    ui,
                    p,
                    "Close to tray starts working once the tray icon is available.",
                    p.warning_text,
                );
            }
        });

        // ---------------------------------------------------------- hotkey
        card(ui, p, "Summon shortcut", |ui| {
            if hotkey_supported {
                muted(
                    ui,
                    p,
                    "Show and focus RustChamber from any app. Start with Ctrl, Alt, or Cmd plus a key, for example Ctrl+Alt+K or Cmd+Shift+Space.",
                );
                ui.add_space(theme::SPACE_3);
                let draft_before = state.hotkey_draft.clone();
                let row_width = ui.available_width();
                let field_width = (row_width - 196.0).clamp(150.0, 320.0);
                let mut save = false;
                let mut clear = false;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                    ui.allocate_ui_with_layout(
                        Vec2::new(field_width, 0.0),
                        Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(field_width);
                            widgets::text_field_ex(
                                ui,
                                &mut state.hotkey_draft,
                                "Ctrl+Alt+K",
                                state.hotkey_error.is_some(),
                                true,
                                p,
                                Id::unique("rchamber.settings.desktop.hotkey"),
                            );
                        },
                    );
                    if widgets::primary_button(ui, "Save shortcut", None, p).clicked() {
                        save = true;
                    }
                    let can_clear = !state.hotkey_draft.trim().is_empty()
                        || app.settings.summon_hotkey.is_some();
                    ui.add_enabled_ui(can_clear, |ui| {
                        if widgets::ghost_button(ui, "Clear", None, p).clicked() {
                            clear = true;
                        }
                    });
                });
                if state.hotkey_draft != draft_before {
                    state.hotkey_error = None;
                }
                if save {
                    let trimmed = state.hotkey_draft.trim();
                    if trimmed.is_empty() {
                        state.hotkey_draft.clear();
                        state.hotkey_error = None;
                        if app.settings.summon_hotkey.take().is_some() {
                            app.settings.save();
                            ui.ctx().request_repaint();
                        }
                    } else {
                        match os_integration::validate_summon_chord(trimmed) {
                            Ok(canonical) => {
                                state.hotkey_draft = canonical.clone();
                                state.hotkey_error = None;
                                if app.settings.summon_hotkey.as_deref() != Some(canonical.as_str())
                                {
                                    app.settings.summon_hotkey = Some(canonical);
                                    app.settings.save();
                                    ui.ctx().request_repaint();
                                }
                            }
                            Err(error) => state.hotkey_error = Some(error),
                        }
                    }
                }
                if clear {
                    state.hotkey_draft.clear();
                    state.hotkey_error = None;
                    if app.settings.summon_hotkey.take().is_some() {
                        app.settings.save();
                    }
                    ui.ctx().request_repaint();
                }
                ui.add_space(theme::SPACE_2);
                if let Some(error) = state
                    .hotkey_error
                    .as_deref()
                    .or(hotkey_status.error.as_deref())
                {
                    status_line(ui, p, error, p.error_text);
                } else if let Some(chord) = hotkey_status.chord.as_deref() {
                    status_line(ui, p, &format!("Registered: {chord}"), p.success_text);
                } else if app.settings.summon_hotkey.is_some() {
                    status_line(
                        ui,
                        p,
                        "Saved. The shortcut is applied on the next frame.",
                        p.fg_muted,
                    );
                } else {
                    muted(ui, p, "No summon shortcut is set.");
                }
            } else {
                muted(
                    ui,
                    p,
                    "Linux desktop environments own global shortcuts. Bind the command below in your compositor or keyboard settings (GNOME Settings → Keyboard → Custom Shortcuts, KDE System Settings → Shortcuts, or your Wayland compositor config).",
                );
                ui.add_space(theme::SPACE_3);
                command_row(
                    ui,
                    p,
                    "rchamber --summon",
                    "Shows and focuses the running window from any app.",
                );
            }
        });

        // --------------------------------------------------- notifications
        card(ui, p, "Notifications", |ui| {
            let mut enabled = app.settings.desktop_notifications;
            if toggle_row(
                ui,
                p,
                "Desktop notifications",
                "Alert when an agent finishes while RustChamber is in the background, minimized, or hidden in the tray, when any session needs permission, and when the server connection fails. Notifications carry the session title and product text only, never message content.",
                &mut enabled,
                true,
            ) {
                app.settings.desktop_notifications = enabled;
                app.settings.save();
                ui.ctx().request_repaint();
            }
            ui.add_space(theme::SPACE_3);
            if widgets::secondary_button(ui, "Send test notification", Some(Icon::MessageSquare), p)
                .clicked()
            {
                app.os.send_test_notification();
                // Give the worker a moment, then refresh the error line.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(400));
            }
            if let Some(error) = notification_error.as_deref() {
                ui.add_space(theme::SPACE_2);
                status_line(ui, p, error, p.error_text);
            }
            ui.add_space(theme::SPACE_3);
            muted(
                ui,
                p,
                "Permission alerts cover every session, including sessions that are not open, and include Allow once, Deny, and Open actions. Nothing is ever approved as \"always\" from a notification, and Open brings the waiting session to the front. Alerts and actions keep working while the window is minimized or hidden in the tray.",
            );
        });

        // ------------------------------------------------------------- links
        card(ui, p, "Links (rchamber://)", |ui| {
            let (scheme_status, scheme_note) = scheme_status();
            widgets::pill(ui, scheme_status, p.success_text, p.success_soft, None);
            ui.add_space(theme::SPACE_2);
            muted(ui, p, scheme_note);
            ui.add_space(theme::SPACE_3);
            let example = app
                .model
                .active
                .as_ref()
                .map(|chat| format!("rchamber://session/{}", chat.session.id))
                .filter(|link| rchamber_ext::parse_session_link(link).is_some())
                .unwrap_or_else(|| EXAMPLE_LINK.to_string());
            ui.label(
                RichText::new(&example)
                    .font(theme::font_mono(theme::TEXT_META))
                    .color(p.fg),
            );
            ui.add_space(theme::SPACE_2);
            if widgets::secondary_button(ui, "Copy rchamber:// link", Some(Icon::Copy), p).clicked()
            {
                ui.ctx().copy_text(example.clone());
            }
            ui.add_space(theme::SPACE_3);
            muted(
                ui,
                p,
                "Supported links are rchamber://session/<id> and rchamber://extensions/install?path=<folder> or ?url=<https-url>. Extension links always open a review dialog before anything runs. RustChamber never changes the OS scheme registration from this page.",
            );
        });

        // ------------------------------------------------------ command line
        card(ui, p, "Command line and extra windows", |ui| {
            command_row(
                ui,
                p,
                "rchamber --open-session <id>",
                "Open a session in the running window, or at launch when none is running.",
            );
            command_row(
                ui,
                p,
                "rchamber --summon",
                "Show and focus the running window. Bind this command to a key on Linux.",
            );
            command_row(
                ui,
                p,
                "rchamber --new-instance",
                "Start another window as a separate process.",
            );
            command_row(
                ui,
                p,
                "rchamber --workspace <folder>",
                "Start with a project folder. While another instance is running, add --new-instance to open that folder in a new window.",
            );
            command_row(
                ui,
                p,
                "rchamber rchamber://session/<id>",
                "Send a link to the running instance, or open it at launch.",
            );
            muted(
                ui,
                p,
                "Each window is its own process. --new-instance skips the single-instance bridge, so that window keeps its own server connection, caches, tray icon, and notification queue. Memory use and background network activity grow with every extra window, and a second process cannot register the same global shortcut. Only the first instance receives links, --summon, and --open-session.",
            );
        });

        // ------------------------------------------------------- config dir
        card(ui, p, "Configuration folder", |ui| {
            muted(
                ui,
                p,
                "Settings, connections, and workspace data live in one folder. While RustChamber runs, instance.json in that folder holds the local single-instance port and token.",
            );
            ui.add_space(theme::SPACE_3);
            if let Some(dir) = config_dir.as_ref() {
                if widgets::secondary_button(ui, "Open config folder", Some(Icon::Folder), p)
                    .clicked()
                {
                    let _ = std::fs::create_dir_all(dir);
                    let _ = open::that_detached(dir);
                }
                ui.add_space(theme::SPACE_2);
                ui.add(
                    egui::Label::new(
                        RichText::new(dir.to_string_lossy().to_string())
                            .font(theme::font_mono(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                    )
                    .wrap(),
                );
            } else {
                muted(
                    ui,
                    p,
                    "No configuration folder is available on this system.",
                );
            }
        });
    });

    ui.data_mut(|data| data.insert_temp(state_id, state));
}

fn scheme_status() -> (&'static str, &'static str) {
    #[cfg(target_os = "windows")]
    {
        (
            "Registered per user by the installer",
            "The Windows installer registers rchamber:// under HKCU\\Software\\Classes\\rchamber and the uninstaller removes it. Portable builds are not registered; pass the link to rchamber on the command line instead.",
        )
    }
    #[cfg(target_os = "macos")]
    {
        (
            "Declared in the app bundle Info.plist",
            "A link passed as a launch argument opens on a cold start, for example: open -a RustChamber --args rchamber://session/<id>. Links clicked while RustChamber is already running arrive as Apple Events, which winit 0.30 does not surface; use rchamber --open-session <id> for a running instance.",
        )
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        (
            "Advertised by the desktop entry",
            "The desktop entry declares x-scheme-handler/rchamber and Linux packages refresh the desktop database after install. Desktop environments and Flatpak hand rchamber:// links to the installed entry.",
        )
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

fn status_line(ui: &mut Ui, _p: &Palette, text: &str, color: eframe::egui::Color32) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_META))
                .color(color),
        )
        .wrap(),
    );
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
            Layout::top_down(egui::Align::Min),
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
        ui.with_layout(Layout::right_to_left(egui::Align::Min), |ui| {
            let response = widgets::switch_ex(ui, on, widgets::SwitchSize::Default, enabled, p);
            if enabled && response.clicked() {
                toggled = true;
            }
        });
    });
    toggled
}

fn command_row(ui: &mut Ui, p: &Palette, command: &str, description: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_2;
        ui.label(
            RichText::new(command)
                .font(theme::font_mono(theme::TEXT_META))
                .color(p.fg),
        );
        widgets::copy_button(ui, command, p).on_hover_text("Copy command");
    });
    ui.add_space(2.0);
    muted(ui, p, description);
    ui.add_space(theme::SPACE_3);
}
