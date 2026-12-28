use eframe::egui::{
    self, Align, CornerRadius, Id, Layout, Margin, RichText, ScrollArea, Stroke, Ui, Vec2,
};
use rchamber_app::Action;
use rchamber_ext::{InstalledExtension, StoreEntry};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::settings::{page_column, page_header};
use crate::theme::{self, Palette};
use crate::widgets;

const STORE_RESULTS_LIMIT: usize = 20;

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
        page_header(
            ui,
            p,
            "Extensions",
            "Native extensions add panels, status sections, commands, mentions, actions and chat blocks.",
        );
        if app.policy.is_present() {
            let allow_local = app.policy.local_extensions_allowed();
            let allowlist = match &app.policy.allowed_extensions {
                Some(list) if app.policy.is_valid() => {
                    if list.is_empty() {
                        "Extensions are disabled by managed policy.".to_string()
                    } else {
                        format!("Managed policy allows only: {}.", list.join(", "))
                    }
                }
                _ => String::new(),
            };
            let message = if app.policy.error.is_some() {
                "Managed policy is invalid, so extensions are disabled until the policy file is fixed."
                    .to_string()
            } else if !allow_local {
                format!("Managed policy disables folder and archive installs. {allowlist}")
            } else if !allowlist.is_empty() {
                allowlist
            } else {
                String::new()
            };
            if !message.is_empty() {
                egui::Frame::new()
                    .fill(p.tag_bg)
                    .corner_radius(CornerRadius::same(theme::radius::MD))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(message)
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        );
                    });
                ui.add_space(10.0);
            }
        }
        add_row(ui, app, p);
        ui.add_space(18.0);
        store_section(ui, app, p);
        ui.add_space(18.0);
        if app.model.extensions.installed.is_empty() {
            empty(ui, app, p);
        } else {
            let installed = app.model.extensions.installed.clone();
            for extension in &installed {
                card(ui, app, p, extension);
                ui.add_space(12.0);
            }
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "An extension runs in a sandbox with only the permissions you approve. Folder installs reload when you save; archives are copied into RustChamber.",
            )
            .font(theme::font(theme::TEXT_META))
            .color(p.fg_faint),
        );
    });
    approval_dialog(ui, app, p);
    remove_dialog(ui, app, p);
}

fn store_section(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    if !app.ui.extension_store_requested && !app.model.extensions.store.requested {
        app.ui.extension_store_requested = true;
        app.backend
            .send(Action::LoadExtensionStore { force: false });
    }
    let store = &app.model.extensions.store;
    let loading = store.loading;
    let error = store.error.clone();
    let entries = store.entries.clone();
    let busy = store.busy.clone();
    let installed = app.model.extensions.installed.clone();
    let entries: Vec<StoreEntry> = entries
        .into_iter()
        .filter(|entry| app.policy.extension_allowed(&entry.id))
        .collect();
    let updates = rchamber_app::extensions::store_updates(&installed, &entries);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        icons::icon(ui, Icon::Store, 16.0, p.fg_muted);
        ui.label(
            RichText::new("Extension store")
                .font(theme::font_semibold(15.0))
                .color(p.fg),
        );
        if loading {
            widgets::spinner(ui, 12.0, p.fg_muted);
            ui.label(
                RichText::new("Checking…")
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !loading && widgets::ghost_button(ui, "Refresh", Some(Icon::Refresh), p).clicked() {
                app.backend.send(Action::LoadExtensionStore { force: true });
            }
            if entries.is_empty() {
                return;
            }
            let label = if entries.len() == 1 {
                "1 package".to_string()
            } else {
                format!("{} packages", entries.len())
            };
            ui.label(
                RichText::new(label)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_faint),
            );
        });
    });
    ui.label(
        RichText::new(
            "Searchable Lua packages from the signed RustChamber registry. Every package is verified against the pinned registry key before it is installed.",
        )
        .font(theme::font(theme::TEXT_META))
        .color(p.fg_muted),
    );
    if let Some(error) = &error {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Could not refresh the store: {error}"))
                    .font(theme::font(theme::TEXT_META))
                    .color(p.red),
            );
            if !loading && widgets::ghost_button(ui, "Retry", Some(Icon::Refresh), p).clicked() {
                app.backend.send(Action::LoadExtensionStore { force: true });
            }
        });
    }
    if loading && entries.is_empty() {
        ui.add_space(8.0);
        ui.label(
            RichText::new("Loading the signed extension store…")
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg_muted),
        );
        return;
    }
    if entries.is_empty() && !loading && error.is_none() {
        ui.add_space(8.0);
        ui.label(
            RichText::new("No extensions are published in the store yet.")
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg_muted),
        );
        return;
    }
    if !updates.is_empty() {
        ui.add_space(4.0);
        egui::Frame::new()
            .fill(p.bg_soft)
            .stroke(Stroke::new(theme::HAIRLINE, p.border_soft))
            .corner_radius(CornerRadius::same(theme::radius::MD))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    icons::icon(ui, Icon::Download, 14.0, p.primary);
                    let label = if updates.len() == 1 {
                        format!(
                            "1 update available: {} v{}",
                            updates[0].0.name, updates[0].0.version
                        )
                    } else {
                        format!("{} updates available", updates.len())
                    };
                    ui.label(
                        RichText::new(label)
                            .font(theme::font(theme::TEXT_UI_LABEL))
                            .color(p.fg),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let any_busy = updates.iter().any(|(entry, _)| busy.contains(&entry.id));
                        if !any_busy
                            && widgets::primary_button(ui, "Update all", Some(Icon::Download), p)
                                .clicked()
                        {
                            for (entry, _) in &updates {
                                app.backend.send(Action::UpdateStoreExtension {
                                    id: entry.id.clone(),
                                });
                            }
                        }
                    });
                });
            });
    }
    if !entries.is_empty() {
        ui.add_space(6.0);
        let field = egui::TextEdit::singleline(&mut app.ui.extension_store_query)
            .hint_text("Search extensions, categories, permissions…")
            .font(theme::font(theme::TEXT_UI_LABEL))
            .text_color(p.fg)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(9, 7));
        ui.add(field);
        let query = app.ui.extension_store_query.clone();
        let mut matches: Vec<&StoreEntry> = entries
            .iter()
            .filter(|entry| store_matches(entry, &query))
            .collect();
        matches.sort_by_key(|entry| entry.name.to_lowercase());
        if matches.is_empty() {
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "No extensions match \"{}\". Try a name, category or capability.",
                    query.trim()
                ))
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg_muted),
            );
            return;
        }
        let total = matches.len();
        let installed_for = |id: &str| {
            installed
                .iter()
                .find(|item| item.manifest.id == id)
                .cloned()
        };
        ui.add_space(4.0);
        for entry in matches.into_iter().take(STORE_RESULTS_LIMIT) {
            let installed_extension = installed_for(&entry.id);
            store_card(
                ui,
                app,
                p,
                entry,
                installed_extension.as_ref(),
                busy.contains(&entry.id),
            );
            ui.add_space(10.0);
        }
        if total > STORE_RESULTS_LIMIT {
            ui.label(
                RichText::new(format!(
                    "Showing {} of {total} packages. Refine the search to see the rest.",
                    STORE_RESULTS_LIMIT
                ))
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_faint),
            );
        }
    }
}

fn store_matches(entry: &StoreEntry, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let terms: Vec<&str> = query.split_whitespace().collect();
    let mut haystack = format!(
        "{} {} {} {}",
        entry.id,
        entry.name,
        entry.description.as_deref().unwrap_or_default(),
        entry.author.as_deref().unwrap_or_default()
    );
    for category in &entry.categories {
        haystack.push(' ');
        haystack.push_str(category);
    }
    for capability in &entry.capabilities {
        haystack.push(' ');
        haystack.push_str(capability);
        haystack.push(' ');
        haystack.push_str(&rchamber_ext::capability_label(capability));
    }
    for contribution in &entry.contributes {
        haystack.push(' ');
        haystack.push_str(contribution);
    }
    let haystack = haystack.to_lowercase();
    terms.iter().all(|term| haystack.contains(term))
}

fn store_card(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    entry: &StoreEntry,
    installed: Option<&InstalledExtension>,
    busy: bool,
) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(CornerRadius::same(theme::radius::LG))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::icon(
                    ui,
                    crate::icons::extension_icon(entry.icon.as_deref()),
                    18.0,
                    p.fg_muted,
                );
                ui.label(
                    RichText::new(&entry.name)
                        .font(theme::font_semibold(15.0))
                        .color(p.fg),
                );
                ui.label(
                    RichText::new(format!("v{}", entry.version))
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_faint),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if busy {
                        widgets::spinner(ui, 12.0, p.fg_muted);
                        ui.label(
                            RichText::new("Working…")
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        );
                        return;
                    }
                    if let Some(extension) = installed {
                        if extension.source.is_managed()
                            && entry.is_newer_than(&extension.manifest.version)
                        {
                            if widgets::primary_button(ui, "Update", Some(Icon::Download), p)
                                .clicked()
                            {
                                app.backend.send(Action::UpdateStoreExtension {
                                    id: entry.id.clone(),
                                });
                            }
                        } else if extension.needs_approval() {
                            ui.label(
                                RichText::new("Needs approval")
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.coral),
                            );
                        } else if extension.enabled {
                            ui.label(
                                RichText::new("Installed")
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.green),
                            );
                        } else {
                            ui.label(
                                RichText::new("Installed (off)")
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.fg_muted),
                            );
                        }
                    } else if widgets::primary_button(ui, "Install", Some(Icon::Download), p)
                        .clicked()
                    {
                        app.backend.send(Action::InstallStoreExtension {
                            id: entry.id.clone(),
                        });
                    }
                });
            });
            if let Some(description) = &entry.description {
                ui.label(
                    RichText::new(description)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg_muted),
                );
            }
            let mut meta = Vec::new();
            if let Some(author) = entry
                .author
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                meta.push(format!("by {author}"));
            }
            if !entry.categories.is_empty() {
                meta.push(entry.categories.join(" · "));
            }
            if !entry.contributes.is_empty() {
                meta.push(entry.contributes.join(" · "));
            }
            if !meta.is_empty() {
                ui.label(
                    RichText::new(meta.join(" · "))
                        .font(theme::font_mono(11.0))
                        .color(p.fg_faint),
                );
            }
            let capabilities: Vec<String> = entry
                .capabilities
                .iter()
                .map(|capability| rchamber_ext::capability_label(capability))
                .collect();
            let label = if capabilities.is_empty() {
                "Permissions: none".to_string()
            } else {
                format!("Permissions: {}", capabilities.join("; "))
            };
            ui.label(
                RichText::new(label)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
            );
        });
}

fn add_row(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let allow_local = app.policy.local_extensions_allowed();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let field = egui::TextEdit::singleline(&mut app.ui.extension_path)
            .hint_text(if allow_local {
                "Folder or .zip path"
            } else {
                "Local extension installs are disabled by managed policy"
            })
            .font(theme::font(theme::TEXT_UI_LABEL))
            .text_color(p.fg)
            .desired_width((ui.available_width() - 300.0).max(180.0))
            .margin(Margin::symmetric(9, 7));
        let response = ui.add_enabled(allow_local, field);
        let enter = allow_local
            && response.lost_focus()
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if widgets::button_ex(
            ui,
            "Add",
            Some(Icon::Plus),
            widgets::ButtonVariant::Primary,
            widgets::ButtonSize::App,
            allow_local,
            p,
        )
        .clicked()
        {
            install(app);
        }
        if enter {
            install(app);
        }
        if widgets::button_ex(
            ui,
            "Folder",
            Some(Icon::Folder),
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::App,
            allow_local,
            p,
        )
        .clicked()
            && let Some(folder) = rfd::FileDialog::new().pick_folder()
        {
            app.ui.extension_path = folder.to_string_lossy().to_string();
            install(app);
        }
        if widgets::button_ex(
            ui,
            "Archive",
            Some(Icon::Upload),
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::App,
            allow_local,
            p,
        )
        .clicked()
            && let Some(file) = rfd::FileDialog::new()
                .add_filter("Extension archive", &["zip"])
                .pick_file()
        {
            app.ui.extension_path = file.to_string_lossy().to_string();
            install(app);
        }
    });
}

fn install(app: &mut RustChamber) {
    let path = app.ui.extension_path.trim().to_string();
    if path.is_empty() {
        return;
    }
    if path.to_ascii_lowercase().starts_with("https://") {
        app.backend.send(Action::InstallExtensionUrl { url: path });
    } else {
        app.backend.send(Action::InstallExtension { path });
    }
    app.ui.extension_path.clear();
}

fn empty(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(CornerRadius::same(theme::radius::LG))
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("No extensions yet")
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Type /new-extension in a chat and describe what you want. The agent writes the folder and offers an Install button.",
                )
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg_muted),
            );
            ui.add_space(10.0);
            if widgets::ghost_button(ui, "New extension", Some(Icon::Puzzle), p).clicked() {
                app.begin_new_extension();
            }
        });
}

fn card(ui: &mut Ui, app: &mut RustChamber, p: &Palette, extension: &InstalledExtension) {
    let id = extension.manifest.id.clone();
    let update = app
        .model
        .extensions
        .store
        .find(&id)
        .filter(|_| extension.source.is_managed())
        .filter(|entry| entry.is_newer_than(&extension.manifest.version))
        .cloned();
    let store_busy = app.model.extensions.store.busy.contains(&id);
    let status = if extension.needs_approval() {
        ("Needs approval", p.coral)
    } else if extension.enabled {
        ("On", p.green)
    } else {
        ("Off", p.fg_muted)
    };
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(CornerRadius::same(theme::radius::LG))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::icon(
                    ui,
                    crate::icons::extension_icon(extension.manifest.icon.as_deref()),
                    18.0,
                    p.fg_muted,
                );
                ui.label(
                    RichText::new(&extension.manifest.name)
                        .font(theme::font_semibold(15.0))
                        .color(p.fg),
                );
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("v{}", extension.manifest.version))
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_faint),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(status.0)
                            .font(theme::font(theme::TEXT_META))
                            .color(status.1),
                    );
                });
            });
            if let Some(description) = &extension.manifest.description {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(description)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg_muted),
                );
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!(
                    "{} · {}",
                    extension.source.label(),
                    extension.root.to_string_lossy()
                ))
                .font(theme::font_mono(11.0))
                .color(p.fg_faint),
            );
            let caps = extension.manifest.capability_summary();
            if !caps.is_empty() {
                ui.add_space(10.0);
                for line in caps {
                    ui.label(
                        RichText::new(format!("• {line}"))
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                }
            }
            let grants = &extension.policy;
            if !grants.global_grants.is_empty() || !grants.project_grants.is_empty() {
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Approved grants")
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                for capability in &grants.global_grants {
                    grant_row(ui, app, p, &id, capability, None);
                }
                for (project, capabilities) in &grants.project_grants {
                    for capability in capabilities {
                        grant_row(ui, app, p, &id, capability, Some(project));
                    }
                }
            }
            ui.add_space(14.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if let Some(entry) = &update {
                    if store_busy {
                        widgets::spinner(ui, 12.0, p.fg_muted);
                        ui.label(
                            RichText::new("Updating…")
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        );
                    } else if widgets::primary_button(
                        ui,
                        &format!("Update to v{}", entry.version),
                        Some(Icon::Download),
                        p,
                    )
                    .clicked()
                    {
                        app.backend
                            .send(Action::UpdateStoreExtension { id: id.clone() });
                    }
                }
                if extension.needs_approval() {
                    if widgets::primary_button(ui, "Review permissions", Some(Icon::Shield), p)
                        .clicked()
                    {
                        app.ui.extension_approval = Some(id.clone());
                    }
                } else if !extension.enabled
                    && widgets::ghost_button(ui, "Review", Some(Icon::Shield), p).clicked()
                {
                    app.ui.extension_approval = Some(id.clone());
                } else if extension.enabled {
                    if widgets::ghost_button(ui, "Disable", None, p).clicked() {
                        app.backend.send(Action::SetExtensionEnabled {
                            id: id.clone(),
                            enabled: false,
                        });
                    }
                } else if widgets::primary_button(ui, "Enable", Some(Icon::Check), p).clicked() {
                    app.backend.send(Action::SetExtensionEnabled {
                        id: id.clone(),
                        enabled: true,
                    });
                    if extension.manifest.contributes.panel.is_some() {
                        open_panel(app, &id);
                    }
                }
                if extension.enabled
                    && !extension.needs_approval()
                    && widgets::ghost_button(ui, "Review", Some(Icon::Shield), p).clicked()
                {
                    app.ui.extension_approval = Some(id.clone());
                }
                if extension.manifest.contributes.panel.is_some()
                    && extension.is_active()
                    && widgets::ghost_button(ui, "Open panel", Some(Icon::PanelRight), p).clicked()
                {
                    app.ui.surface = crate::surfaces::Surface::Extension;
                    app.ui.extension_panel = Some(id.clone());
                    app.ui.context_open = true;
                    app.ui.show_settings = false;
                    app.backend.send(Action::ExtensionCall {
                        id: id.clone(),
                        call_id: "panel".into(),
                        method: "panel".into(),
                        args: Vec::new(),
                    });
                }
                if widgets::ghost_button(ui, "Reload", Some(Icon::Refresh), p).clicked() {
                    app.backend.send(Action::ReloadExtension(id.clone()));
                }
                if widgets::ghost_button(ui, "Remove", Some(Icon::Trash), p).clicked() {
                    app.ui.extension_remove = Some(id.clone());
                }
            });
            health(ui, app, p, &id);
            if let Some(error) = app
                .model
                .extensions
                .errors
                .get(&id)
                .map(|error| &error.message)
            {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(error)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.red),
                );
            }
        });
}

/// Human-readable project scope for a grant row. Grants are keyed by the full
/// project id; show the canonical directory when that project is known locally.
fn project_scope_label(scope: &str, canonical: Option<&str>) -> String {
    canonical.unwrap_or(scope).to_string()
}

fn grant_row(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    extension_id: &str,
    capability: &str,
    project: Option<&str>,
) {
    let label = rchamber_ext::capability_label(capability);
    let scope = match project {
        Some(project) => project_scope_label(
            project,
            app.model
                .project_by_id(project)
                .map(|entry| entry.canonical.as_str()),
        ),
        None => "Every project".to_string(),
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        ui.label(
            RichText::new(format!("• {label} · {scope}"))
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
        );
        let revoke = widgets::subtle_icon_button(ui, Icon::Close, 11.0, p).on_hover_text(format!(
            "Revoke \"{label}\" for {}",
            match project {
                Some(_) => "this project",
                None => "every project",
            }
        ));
        if revoke.clicked() {
            app.backend.send(Action::RevokeExtensionGrant {
                extension_id: extension_id.to_string(),
                capability: capability.to_string(),
                project: project.map(str::to_string),
            });
        }
    });
}

fn health(ui: &mut Ui, app: &mut RustChamber, p: &Palette, id: &str) {
    let failures = app.model.extensions.failure_count(id);
    let lines = app
        .model
        .extensions
        .logs
        .get(id)
        .map_or(0, |lines| lines.len());
    if failures == 0 && lines == 0 {
        return;
    }
    let open = app.ui.extension_logs.contains(id);
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if failures > 0 {
            ui.label(
                RichText::new(if failures == 1 {
                    "1 failed call".to_string()
                } else {
                    format!("{failures} failed calls")
                })
                .font(theme::font(theme::TEXT_META))
                .color(p.coral),
            );
        }
        let label = if lines > 0 {
            format!("Logs ({lines})")
        } else {
            "Logs".to_string()
        };
        if widgets::ghost_button(ui, &label, Some(Icon::Terminal), p).clicked() {
            if open {
                app.ui.extension_logs.remove(id);
            } else {
                app.ui.extension_logs.insert(id.to_string());
            }
        }
    });
    if !app.ui.extension_logs.contains(id) {
        return;
    }
    ui.add_space(8.0);
    egui::Frame::new()
        .fill(p.bg_soft)
        .stroke(Stroke::new(theme::HAIRLINE, p.border_soft))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if lines == 0 {
                ui.label(
                    RichText::new("No log lines yet. Use host.log in the extension.")
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_faint),
                );
            } else {
                ScrollArea::vertical()
                    .max_height(180.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for line in app.model.extensions.lines(id) {
                            let color = match line.level.as_str() {
                                "error" => p.red,
                                "warn" => p.coral,
                                "debug" => p.fg_faint,
                                _ => p.fg_muted,
                            };
                            ui.label(
                                RichText::new(format!("{} · {}", line.level, line.message))
                                    .font(theme::font_mono(11.0))
                                    .color(color),
                            );
                        }
                    });
            }
            ui.add_space(6.0);
            if widgets::ghost_button(ui, "Clear", Some(Icon::Trash), p).clicked() {
                app.model.extensions.clear_logs(id);
            }
        });
}

fn approval_dialog(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let Some(id) = app.ui.extension_approval.clone() else {
        return;
    };
    let Some(extension) = app
        .model
        .extensions
        .installed
        .iter()
        .find(|extension| extension.manifest.id == id)
        .cloned()
    else {
        app.ui.extension_approval = None;
        return;
    };
    let mut close = false;
    let mut allow = false;
    let frame = egui::Frame::new()
        .fill(p.bg)
        .corner_radius(theme::radius::XL)
        .inner_margin(Margin::same(20));
    let modal = egui::Modal::new(Id::unique("extension-approval"))
        .frame(frame)
        .show(ui.ctx(), |ui| {
            ui.set_width(480.0);
            ui.label(
                RichText::new(format!("Allow {}?", extension.manifest.name))
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "The extension asks for the following. Approving allows the whole list for every project; per-project prompts appear if a capability is later revoked globally or limited to one project.",
                )
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg_muted),
            );
            ui.add_space(10.0);
            ScrollArea::vertical()
                .max_height(280.0)
                .show(ui, |ui| {
                    for line in extension.manifest.review_lines() {
                        ui.label(
                            RichText::new(format!("• {line}"))
                                .font(theme::font(theme::TEXT_UI_LABEL))
                                .color(p.fg),
                        );
                        ui.add_space(4.0);
                    }
                });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if widgets::primary_button(ui, "Allow and enable", Some(Icon::ShieldCheck), p)
                    .clicked()
                {
                    allow = true;
                }
                if widgets::ghost_button(ui, "Not now", None, p).clicked() {
                    close = true;
                }
            });
        });
    if modal.should_close() {
        close = true;
    }
    if allow {
        app.backend.send(Action::ApproveExtension {
            id: id.clone(),
            grants: extension.manifest.requested_capabilities(),
        });
        app.ui.extension_approval = None;
        if extension.manifest.contributes.panel.is_some() {
            open_panel(app, &id);
        }
    } else if close {
        app.ui.extension_approval = None;
    }
}

fn remove_dialog(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let Some(id) = app.ui.extension_remove.clone() else {
        return;
    };
    let name = app
        .model
        .extensions
        .installed
        .iter()
        .find(|extension| extension.manifest.id == id)
        .map(|extension| extension.manifest.name.clone())
        .unwrap_or_else(|| id.clone());
    let mut close = false;
    let mut remove = false;
    let frame = egui::Frame::new()
        .fill(p.bg)
        .corner_radius(theme::radius::XL)
        .inner_margin(Margin::same(20));
    let modal = egui::Modal::new(Id::unique("extension-remove"))
        .frame(frame)
        .show(ui.ctx(), |ui| {
            ui.set_width(400.0);
            ui.label(
                RichText::new(format!("Remove {name}?"))
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Its saved data and approved permissions are deleted. A folder install is not touched on disk.",
                )
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg_muted),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if widgets::destructive_button(ui, "Remove", Some(Icon::Trash), p).clicked() {
                    remove = true;
                }
                if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                    close = true;
                }
            });
        });
    if modal.should_close() {
        close = true;
    }
    if remove {
        app.backend.send(Action::RemoveExtension(id));
        app.ui.extension_remove = None;
    } else if close {
        app.ui.extension_remove = None;
    }
}

fn open_panel(app: &mut RustChamber, id: &str) {
    app.ui.surface = crate::surfaces::Surface::Extension;
    app.ui.extension_panel = Some(id.to_string());
    app.ui.context_open = true;
    app.ui.show_settings = false;
    app.backend.send(Action::ExtensionCall {
        id: id.to_string(),
        call_id: "panel".into(),
        method: "panel".into(),
        args: Vec::new(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> StoreEntry {
        StoreEntry {
            id: "deploys".into(),
            name: "Deploys".into(),
            version: "1.0.0".into(),
            description: Some("Track production rollouts".into()),
            author: Some("lipecode".into()),
            icon: Some("rocket".into()),
            categories: vec!["devops".into()],
            capabilities: vec!["storage".into(), "network:https://api.example.com".into()],
            contributes: vec!["Panel".into(), "Command".into()],
            download: "packages/deploys-1.0.0.zip".into(),
            sha256: "0".repeat(64),
            size: 1,
            published_at: 0,
            signature: "sig".into(),
        }
    }

    #[test]
    fn store_search_matches_names_descriptions_categories_and_capabilities() {
        let entry = entry();
        assert!(store_matches(&entry, ""));
        assert!(store_matches(&entry, "  DEPLOYS "));
        assert!(store_matches(&entry, "rollouts"));
        assert!(store_matches(&entry, "devops"));
        assert!(store_matches(&entry, "store its own data"));
        assert!(store_matches(&entry, "command panel"));
        assert!(!store_matches(&entry, "deploys missing"));
        assert!(!store_matches(&entry, "spreadsheet"));
    }

    #[test]
    fn grant_scope_label_prefers_the_known_project_directory() {
        assert_eq!(
            project_scope_label("dir:local:/work/demo", Some("/work/demo")),
            "/work/demo"
        );
        assert_eq!(
            project_scope_label("dir:remote:/srv/app", None),
            "dir:remote:/srv/app"
        );
    }
}
