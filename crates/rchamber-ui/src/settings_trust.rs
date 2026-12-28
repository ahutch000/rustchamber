use std::path::Path;

use eframe::egui::{
    self, Align, Color32, CornerRadius, Id, Layout, Margin, RichText, ScrollArea, Stroke, Ui, Vec2,
};
use rchamber_app::{
    Action, ConnectionSecrets, ConnectionsStore, ProjectTrustEntry, SecretStorageStatus,
    secret_storage_status,
};
use rchamber_trust::{
    AuditLog, AuditRecord, AuditVerify, Availability, KeychainStore, SecretStore, TrustDecision,
    audit::default_audit_dir, short_hash, verify_chain,
};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::settings::{page_column, page_header};
use crate::theme::{self, Palette};
use crate::widgets;

const RECENT_LIMIT: usize = 50;
const THREE_COLUMN_MIN: f32 = 660.0;
const CARD_GAP: f32 = 12.0;
const SECTION_GAP: f32 = 24.0;
const CARD_PAD: i8 = 14;
const CARD_MIN_HEIGHT: f32 = 148.0;
const ENTRY_LIST_MAX_HEIGHT: f32 = 360.0;

#[derive(Clone, Debug, PartialEq, Eq)]
struct KeychainInfo {
    backend: &'static str,
    available: bool,
    detail: String,
}

impl KeychainInfo {
    fn unchecked() -> Self {
        Self {
            backend: "OS keychain",
            available: false,
            detail: "availability has not been checked yet".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Notice {
    text: String,
    error: bool,
}

#[derive(Clone, Debug, Default)]
struct PageState {
    loaded: bool,
    keychain: Option<KeychainInfo>,
    secrets: Option<SecretStorageStatus>,
    entries: Vec<AuditRecord>,
    entries_error: Option<String>,
    verify: Option<AuditVerify>,
    confirm_clear: bool,
    notice: Option<Notice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Toggles {
    vault_enabled: bool,
    audit_enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Outcome {
    refresh: bool,
    revoke_project: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Ok,
    Warn,
    Muted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct VaultSummary {
    label: &'static str,
    detail: String,
    tone: Tone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecisionTone {
    Allowed,
    Denied,
    Pending,
    Neutral,
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        page_header(
            ui,
            p,
            "Trust & Privacy",
            "Local-first trust controls: OS keychain secrets, sealed local state, per-project capability prompts and the agent action audit log.",
        );

        let id = Id::unique("settings.trust.state");
        let mut state = ui
            .ctx()
            .data(|data| data.get_temp::<PageState>(id))
            .unwrap_or_default();
        let dir = default_audit_dir();
        if !state.loaded {
            refresh(&mut state, dir.as_deref());
        }

        let mut toggles = Toggles {
            vault_enabled: app.settings.vault_enabled,
            audit_enabled: app.settings.audit_enabled,
        };
        let before = toggles;
        let trust_entries = app.model.project_trust.entries.clone();
        let outcome = draw_page(
            ui,
            p,
            &mut state,
            &mut toggles,
            dir.as_deref(),
            &trust_entries,
        );

        if toggles.vault_enabled != before.vault_enabled {
            app.settings.vault_enabled = toggles.vault_enabled;
            // Saves settings and immediately rewrites workspace + drafts so the
            // new mode takes effect without waiting for the next edit.
            app.apply_vault_setting();
        }
        if toggles.audit_enabled != before.audit_enabled {
            app.settings.audit_enabled = toggles.audit_enabled;
            app.settings.save();
            app.backend
                .send(Action::SetAuditEnabled(toggles.audit_enabled));
        }
        if outcome.refresh {
            refresh(&mut state, dir.as_deref());
            ui.ctx().request_repaint();
        }
        if let Some(directory) = outcome.revoke_project.clone() {
            app.backend.send(Action::RevokeProjectConfigTrust {
                directory,
                request_id: rchamber_app::now_ms() as u64,
            });
        }
        ui.ctx().data_mut(|data| data.insert_temp(id, state));
    });
}

fn refresh(state: &mut PageState, dir: Option<&Path>) {
    let store = rchamber_app::vault::keychain_store();
    state.keychain = Some(probe_keychain(store));
    state.secrets = Some(load_secret_status(store));
    reload_entries(state, dir);
    state.loaded = true;
}

fn probe_keychain(store: &KeychainStore) -> KeychainInfo {
    let backend = store.backend_label();
    match store.availability() {
        Availability::Available => KeychainInfo {
            backend,
            available: true,
            detail: String::new(),
        },
        Availability::Unavailable(detail) => KeychainInfo {
            backend,
            available: false,
            detail,
        },
    }
}

fn load_secret_status(store: &KeychainStore) -> SecretStorageStatus {
    let connections = ConnectionsStore::load();
    let secrets = ConnectionSecrets::load();
    secret_storage_status(&connections, &secrets, store)
}

fn reload_entries(state: &mut PageState, dir: Option<&Path>) {
    let Some(dir) = dir else {
        state.entries.clear();
        state.entries_error =
            Some("No per-user config directory was found, so audit logs are unavailable.".into());
        return;
    };
    match AuditLog::new(dir).recent(RECENT_LIMIT) {
        Ok(entries) => {
            state.entries = entries;
            state.entries_error = None;
        }
        Err(error) => {
            // Keep the last good list; only surface the read failure.
            state.entries_error = Some(format!("Could not read the audit log: {error}"));
        }
    }
}

fn draw_page(
    ui: &mut Ui,
    p: &Palette,
    state: &mut PageState,
    toggles: &mut Toggles,
    dir: Option<&Path>,
    trust_entries: &[ProjectTrustEntry],
) -> Outcome {
    let mut outcome = Outcome::default();
    let keychain = state
        .keychain
        .clone()
        .unwrap_or_else(KeychainInfo::unchecked);

    let secrets = state.secrets.as_ref();
    if ui.available_width() >= THREE_COLUMN_MIN {
        ui.columns(3, |columns| {
            keychain_card(&mut columns[0], p, &keychain, secrets);
            vault_card(&mut columns[1], p, toggles, &keychain);
            audit_card(&mut columns[2], p, toggles);
        });
    } else {
        keychain_card(ui, p, &keychain, secrets);
        ui.add_space(CARD_GAP);
        vault_card(ui, p, toggles, &keychain);
        ui.add_space(CARD_GAP);
        audit_card(ui, p, toggles);
    }
    ui.add_space(SECTION_GAP);
    capabilities_section(ui, p);
    ui.add_space(SECTION_GAP);
    project_config_trust_section(ui, p, trust_entries, &mut outcome);
    ui.add_space(SECTION_GAP);
    audit_section(ui, p, state, *toggles, dir, &mut outcome);
    outcome
}

fn project_config_trust_section(
    ui: &mut Ui,
    p: &Palette,
    entries: &[ProjectTrustEntry],
    outcome: &mut Outcome,
) {
    section_heading(ui, p, Icon::ShieldUser, "Project config trust");
    ui.add_space(6.0);
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 8.0);
        muted_note(
            ui,
            p,
            "Repositories can add MCP servers and plugins through .opencode/opencode.json(c). RustChamber asks before trusting each new config snapshot and blocks project-config writes until the exact file hash is trusted. Remote and SSH files are never read.",
        );
        if entries.is_empty() {
            muted_note(ui, p, "No project configs reviewed yet.");
            return;
        }
        for entry in entries {
            let decision = &entry.decision;
            let (label, tone) = match decision.decision {
                TrustDecision::Trusted => ("Trusted", Tone::Ok),
                TrustDecision::Blocked => ("Blocked", Tone::Warn),
            };
            egui::Frame::new()
                .fill(p.bg_soft)
                .corner_radius(CornerRadius::same(theme::radius::MD))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        tone_pill(ui, label, tone, p);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&entry.directory)
                                    .font(theme::font_mono(theme::TEXT_TAG))
                                    .color(p.fg),
                            )
                            .truncate(),
                        );
                    });
                    let vectors = format!(
                        "Fingerprint {} · MCP: {} · Plugins: {}",
                        short_hash(&decision.config_hash),
                        if decision.mcp_servers.is_empty() {
                            "none".to_string()
                        } else {
                            decision.mcp_servers.join(", ")
                        },
                        if decision.plugins.is_empty() {
                            "none".to_string()
                        } else {
                            decision.plugins.join(", ")
                        },
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(vectors)
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        )
                        .wrap(),
                    );
                    ui.horizontal(|ui| {
                        if widgets::ghost_button(ui, "Revoke", Some(Icon::Trash), p).clicked() {
                            outcome.revoke_project = Some(entry.directory.clone());
                        }
                        ui.label(
                            RichText::new(
                                "Saved decision for this exact hash. Changing the file asks again.",
                            )
                            .font(theme::font(theme::TEXT_TAG))
                            .color(p.fg_faint),
                        );
                    });
                });
        }
    });
}

fn card_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(CornerRadius::same(theme::radius::LG))
        .inner_margin(Margin::same(CARD_PAD))
}

fn card_title(ui: &mut Ui, p: &Palette, icon: Icon, title: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        icons::icon(ui, icon, 16.0, p.fg_muted);
        ui.label(
            RichText::new(title)
                .font(theme::font_semibold(15.0))
                .color(p.fg),
        );
    });
}

fn tone_colors(tone: Tone, p: &Palette) -> (Color32, Color32) {
    match tone {
        Tone::Ok => (p.status_text(p.green), p.status_bg(p.green)),
        Tone::Warn => (p.status_text(p.coral), p.status_bg(p.coral)),
        Tone::Muted => (p.fg_muted, p.wash(p.fg, 14)),
    }
}

fn tone_pill(ui: &mut Ui, label: &str, tone: Tone, p: &Palette) -> egui::Response {
    let (fg, bg) = tone_colors(tone, p);
    widgets::pill(ui, label, fg, bg, None)
}

fn muted_note(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn keychain_card(
    ui: &mut Ui,
    p: &Palette,
    info: &KeychainInfo,
    secrets: Option<&SecretStorageStatus>,
) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(CARD_MIN_HEIGHT);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        card_title(ui, p, Icon::ShieldCheck, "OS keychain");
        ui.label(
            RichText::new(info.backend)
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg),
        );
        if info.available {
            tone_pill(ui, "Available", Tone::Ok, p);
            muted_note(
                ui,
                p,
                "Saved server passwords and the vault master key live in the OS keychain. Values are verified by read-back after every write.",
            );
        } else {
            tone_pill(ui, "Unavailable", Tone::Warn, p);
            let detail = if info.detail.trim().is_empty() {
                "The OS keychain could not be reached."
            } else {
                info.detail.trim()
            };
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Reason: {detail}"))
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
            muted_note(
                ui,
                p,
                "Saved passwords stay in plaintext inline fields, and sealed files stay plaintext. Nothing is claimed encrypted without a keychain.",
            );
        }
        if let Some(status) = secrets {
            muted_note(ui, p, &status.keychain_summary());
            if let Some(inline) = status.inline_summary() {
                ui.add(
                    egui::Label::new(
                        RichText::new(inline)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.status_text(p.coral)),
                    )
                    .wrap(),
                );
            }
            if let Some(problem) = status.secrets_problem.as_deref() {
                ui.add(
                    egui::Label::new(
                        RichText::new(problem)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.status_text(p.coral)),
                    )
                    .wrap(),
                );
            }
        }
    });
}

fn vault_card(ui: &mut Ui, p: &Palette, toggles: &mut Toggles, keychain: &KeychainInfo) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(CARD_MIN_HEIGHT);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            icons::icon(ui, Icon::Shield, 16.0, p.fg_muted);
            ui.label(
                RichText::new("Encrypted local state")
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::switch(ui, &mut toggles.vault_enabled, p);
            });
        });
        let summary = vault_summary(toggles.vault_enabled, Some(keychain));
        tone_pill(ui, summary.label, summary.tone, p);
        muted_note(ui, p, &summary.detail);
    });
}

fn audit_card(ui: &mut Ui, p: &Palette, toggles: &mut Toggles) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(CARD_MIN_HEIGHT);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            icons::icon(ui, Icon::Clock, 16.0, p.fg_muted);
            ui.label(
                RichText::new("Agent action audit log")
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::switch(ui, &mut toggles.audit_enabled, p);
            });
        });
        if toggles.audit_enabled {
            tone_pill(ui, "Recording enabled", Tone::Ok, p);
            muted_note(
                ui,
                p,
                "Permission decisions, capability prompts, extension and connection changes, and sensitive host calls (exec, network, file writes, prompts) append to a hash-chained JSONL log.",
            );
        } else {
            tone_pill(ui, "Recording paused", Tone::Muted, p);
            muted_note(
                ui,
                p,
                "New actions are not appended while this is off. Existing entries stay on disk until you clear them.",
            );
        }
        muted_note(
            ui,
            p,
            "Records never include raw passwords, prompts, file contents or command arguments.",
        );
    });
}

/// Honest vault status for the settings page: it reports sealed files only
/// when the vault is enabled and the OS keychain is available. When the
/// keychain is unavailable the text says files stay plaintext.
fn vault_summary(vault_enabled: bool, keychain: Option<&KeychainInfo>) -> VaultSummary {
    let available = keychain.is_some_and(|info| info.available);
    let backend = keychain.map_or("the OS keychain", |info| info.backend);
    if !vault_enabled {
        let detail = if available {
            "Encrypted local state is off. Workspace state and drafts are stored as plaintext JSON on this device."
        } else {
            "Encrypted local state is off. New saves use plaintext JSON; an existing sealed file waits for the OS keychain before it can be rewritten safely."
        };
        return VaultSummary {
            label: "Plaintext",
            tone: Tone::Muted,
            detail: detail.into(),
        };
    }
    if available {
        return VaultSummary {
            label: "Encrypted via OS keychain",
            tone: Tone::Ok,
            detail: format!(
                "Workspace and unsent drafts are written as AES-256-GCM sealed files with a fresh nonce per write and a 256-bit master key in {backend}. Existing plaintext files switch to sealed on the next save, or immediately when you turn this on."
            ),
        };
    }
    let reason = keychain
        .map(|info| info.detail.trim())
        .filter(|detail| !detail.is_empty())
        .unwrap_or("the keychain did not report a reason");
    VaultSummary {
        label: "Plaintext fallback",
        tone: Tone::Warn,
        detail: format!(
            "The vault is on, but {backend} is unavailable ({reason}). Workspace state and drafts stay plaintext and nothing is claimed encrypted. Passphrase sealing exists in rchamber-trust but has no prompt in this build."
        ),
    }
}

fn capabilities_section(ui: &mut Ui, p: &Palette) {
    section_heading(ui, p, Icon::ShieldUser, "Per-project capability prompts");
    ui.add_space(6.0);
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            tone_pill(ui, "Global grant → every project", Tone::Ok, p);
            tone_pill(ui, "Project grant → this project only", Tone::Muted, p);
            tone_pill(ui, "No grant → prompt", Tone::Warn, p);
        });
        muted_note(
            ui,
            p,
            "Extensions approve their permission list at install time. When an enabled extension uses a capability that is not granted globally or for the active project, RustChamber blocks that call and asks whether to allow it for this project, everywhere, or not now.",
        );
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Grants and revocations persist in the extension registry; existing installs migrate to global grants. Review or revoke project and global grants in Extensions settings. exec still runs a real shell.",
                )
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_faint),
            )
            .wrap(),
        );
    });
}

fn section_heading(ui: &mut Ui, p: &Palette, icon: Icon, title: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        icons::icon(ui, icon, 16.0, p.fg_muted);
        ui.label(
            RichText::new(title)
                .font(theme::font_semibold(theme::TEXT_UI_SECTION))
                .color(p.fg),
        );
    });
}

fn audit_section(
    ui: &mut Ui,
    p: &Palette,
    state: &mut PageState,
    toggles: Toggles,
    dir: Option<&Path>,
    outcome: &mut Outcome,
) {
    section_heading(ui, p, Icon::Clock, "Audit log");
    ui.add_space(4.0);
    let path_text = match dir {
        Some(dir) => dir.display().to_string(),
        None => "Audit directory unavailable: no per-user config directory was found.".into(),
    };
    ui.add(
        egui::Label::new(
            RichText::new(path_text)
                .font(theme::font_mono(theme::TEXT_TAG))
                .color(p.fg_faint),
        )
        .wrap(),
    );
    ui.add_space(10.0);
    ui.add_enabled_ui(dir.is_some(), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            if widgets::ghost_button(ui, "Refresh", Some(Icon::Refresh), p).clicked() {
                outcome.refresh = true;
            }
            if widgets::secondary_button(ui, "Verify chain", Some(Icon::ShieldCheck), p).clicked()
                && let Some(dir) = dir
            {
                state.verify = Some(verify_chain(dir));
                state.notice = None;
            }
            if widgets::ghost_button(ui, "Open audit folder", Some(Icon::FolderOpen), p).clicked() {
                open_audit_folder(state, dir);
            }
            if widgets::ghost_button(ui, "Clear audit log", Some(Icon::Trash), p).clicked() {
                state.confirm_clear = true;
                state.notice = None;
            }
        });
    });
    ui.add_space(10.0);

    if state.confirm_clear {
        clear_confirmation(ui, p, state, dir);
        ui.add_space(10.0);
    }
    if let Some(notice) = &state.notice {
        notice_banner(ui, p, notice);
        ui.add_space(10.0);
    }
    if let Some(verify) = &state.verify {
        verify_banner(ui, p, verify);
        ui.add_space(10.0);
    }
    if let Some(error) = &state.entries_error {
        ui.add(
            egui::Label::new(
                RichText::new(error)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.error_text),
            )
            .wrap(),
        );
        ui.add_space(8.0);
    }
    if state.entries.is_empty() {
        if state.entries_error.is_none() {
            empty_log(ui, p, toggles.audit_enabled);
        }
    } else {
        recent_entries(ui, p, &state.entries);
    }
}

fn clear_confirmation(ui: &mut Ui, p: &Palette, state: &mut PageState, dir: Option<&Path>) {
    egui::Frame::new()
        .fill(p.error_soft)
        .stroke(Stroke::new(theme::HAIRLINE, p.error_border))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.label(
                RichText::new("Clear the audit log?")
                    .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "This permanently deletes every audit-YYYY-MM.jsonl file and the chain checkpoint. It cannot be undone.",
                    )
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
                )
                .wrap(),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if widgets::destructive_button(ui, "Delete audit log", Some(Icon::Trash), p)
                    .clicked()
                {
                    clear_audit(state, dir);
                }
                if widgets::secondary_button(ui, "Cancel", None, p).clicked() {
                    state.confirm_clear = false;
                }
            });
        });
}

fn clear_audit(state: &mut PageState, dir: Option<&Path>) {
    let Some(dir) = dir else {
        state.confirm_clear = false;
        return;
    };
    match AuditLog::new(dir).clear() {
        Ok(removed) => {
            state.confirm_clear = false;
            state.verify = None;
            let text = match removed {
                0 => "There were no audit log files to delete.".to_string(),
                1 => "Deleted 1 audit log file.".to_string(),
                count => format!("Deleted {count} audit log files."),
            };
            state.notice = Some(Notice { text, error: false });
            reload_entries(state, Some(dir));
        }
        Err(error) => {
            state.confirm_clear = false;
            state.notice = Some(Notice {
                text: format!("Could not clear the audit log: {error}"),
                error: true,
            });
        }
    }
}

fn open_audit_folder(state: &mut PageState, dir: Option<&Path>) {
    let Some(dir) = dir else {
        return;
    };
    let result = AuditLog::new(dir)
        .ensure_dir()
        .map_err(|error| error.to_string())
        .and_then(|()| {
            open::that_detached(dir)
                .map_err(|error| format!("could not open {}: {error}", dir.display()))
        });
    state.notice = Some(match result {
        Ok(()) => Notice {
            text: format!("Opened the audit folder at {}.", dir.display()),
            error: false,
        },
        Err(error) => Notice {
            text: format!("Could not open the audit folder: {error}"),
            error: true,
        },
    });
}

fn notice_banner(ui: &mut Ui, p: &Palette, notice: &Notice) {
    let (fill, border, text_color, icon) = if notice.error {
        (p.error_soft, p.error_border, p.error_text, Icon::Warning)
    } else {
        (p.info_soft, p.info_border, p.info_text, Icon::Info)
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(theme::HAIRLINE, border))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::icon(ui, icon, 14.0, text_color);
                ui.add(
                    egui::Label::new(
                        RichText::new(&notice.text)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg),
                    )
                    .wrap(),
                );
            });
        });
}

fn verify_banner(ui: &mut Ui, p: &Palette, verify: &AuditVerify) {
    let (fill, border, accent, icon, title) = if verify.ok {
        (
            p.success_soft,
            p.success_border,
            p.green,
            Icon::CircleCheck,
            "Audit chain verified",
        )
    } else {
        (
            p.error_soft,
            p.error_border,
            p.red,
            Icon::Warning,
            "Audit chain broken",
        )
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(theme::HAIRLINE, border))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::icon(ui, icon, 16.0, p.status_text(accent));
                ui.label(
                    RichText::new(title)
                        .font(theme::font_medium(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
            });
            ui.add(
                egui::Label::new(
                    RichText::new(verify.summary())
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        });
}

fn empty_log(ui: &mut Ui, p: &Palette, audit_enabled: bool) {
    egui::Frame::new()
        .fill(p.bg_soft)
        .stroke(Stroke::new(theme::HAIRLINE, p.border_soft))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            ui.label(
                RichText::new("No audit entries yet")
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            let text = if audit_enabled {
                "Permission requests, capability prompts, extension and connection changes, and sensitive host calls appear here. Use Refresh to load the latest entries."
            } else {
                "Audit logging is paused. Turn it on above to record permission decisions, capability prompts, extension changes and sensitive host calls."
            };
            muted_note(ui, p, text);
        });
}

fn recent_entries(ui: &mut Ui, p: &Palette, entries: &[AuditRecord]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new(format!("Recent entries ({})", entries.len()))
                .font(theme::font_medium(theme::TEXT_META))
                .color(p.fg_muted),
        );
        if entries.len() >= RECENT_LIMIT {
            ui.label(
                RichText::new(format!("latest {RECENT_LIMIT}"))
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_faint),
            );
        }
    });
    ui.add_space(6.0);
    egui::Frame::new()
        .fill(p.bg_soft)
        .stroke(Stroke::new(theme::HAIRLINE, p.border_soft))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::same(4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical()
                .id_salt("settings.trust.audit.entries")
                .max_height(ENTRY_LIST_MAX_HEIGHT)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for (index, entry) in entries.iter().enumerate() {
                        if index > 0 {
                            widgets::hline(ui, p, 8.0);
                        }
                        audit_entry_row(ui, p, entry);
                    }
                });
        });
}

fn audit_entry_row(ui: &mut Ui, p: &Palette, entry: &AuditRecord) {
    ui.push_id(entry.seq, |ui| {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            ui.label(
                RichText::new(format_time(&entry.ts))
                    .font(theme::font_mono(theme::TEXT_TAG))
                    .color(p.fg_faint),
            );
            let kind = if entry.kind.trim().is_empty() {
                "audit"
            } else {
                entry.kind.trim()
            };
            widgets::pill(ui, kind, p.fg_muted, p.wash(p.fg, 14), None);
            let decision = if entry.decision.trim().is_empty() {
                "noted"
            } else {
                entry.decision.trim()
            };
            let tone = decision_tone(decision);
            let (fg, bg) = match tone {
                DecisionTone::Allowed => (p.status_text(p.green), p.status_bg(p.green)),
                DecisionTone::Denied => (p.status_text(p.red), p.status_bg(p.red)),
                DecisionTone::Pending => (p.status_text(p.coral), p.status_bg(p.coral)),
                DecisionTone::Neutral => (p.fg_muted, p.wash(p.fg, 14)),
            };
            widgets::pill(ui, decision, fg, bg, None);
        });
        ui.add_space(4.0);
        let summary = entry.summary.trim();
        if summary.is_empty() {
            muted_note(ui, p, "(no summary)");
        } else {
            ui.add(
                egui::Label::new(
                    RichText::new(summary)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                )
                .wrap(),
            );
        }
        let meta = entry_meta(entry);
        if !meta.is_empty() {
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(meta)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        }
        ui.add_space(8.0);
    });
}

fn format_time(ts: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|parsed| {
            parsed
                .with_timezone(&chrono::Utc)
                .format("%Y-%m-%d %H:%M:%S UTC")
                .to_string()
        })
        .unwrap_or_else(|_| ts.to_string())
}

fn entry_meta(entry: &AuditRecord) -> String {
    let mut parts = vec![format!("#{}", entry.seq)];
    if !entry.actor.trim().is_empty() {
        parts.push(format!("actor: {}", entry.actor.trim()));
    }
    if !entry.project.trim().is_empty() {
        parts.push(format!("project: {}", entry.project.trim()));
    }
    if !entry.session.trim().is_empty() {
        parts.push(format!("session: {}", entry.session.trim()));
    }
    parts.join(" · ")
}

fn decision_tone(decision: &str) -> DecisionTone {
    let normalized = decision.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return DecisionTone::Neutral;
    }
    if ["allow", "approv", "grant", "accept", "ok", "success"]
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        DecisionTone::Allowed
    } else if ["deny", "denied", "block", "reject", "fail", "error"]
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        DecisionTone::Denied
    } else if ["prompt", "request", "pending", "ask", "wait"]
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        DecisionTone::Pending
    } else {
        DecisionTone::Neutral
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_trust::AuditEntry;

    fn keychain(available: bool, detail: &str) -> KeychainInfo {
        KeychainInfo {
            backend: "Windows Credential Manager",
            available,
            detail: detail.into(),
        }
    }

    #[test]
    fn vault_summary_is_honest_when_vault_is_off() {
        let summary = vault_summary(false, Some(&keychain(true, "")));
        assert_eq!(summary.label, "Plaintext");
        assert_eq!(summary.tone, Tone::Muted);
        assert!(summary.detail.contains("plaintext"));
        assert!(!summary.detail.contains("AES-256-GCM"));
    }

    #[test]
    fn vault_summary_never_claims_encryption_without_a_keychain() {
        let summary = vault_summary(true, Some(&keychain(false, "keychain locked")));
        assert_eq!(summary.label, "Plaintext fallback");
        assert_eq!(summary.tone, Tone::Warn);
        assert!(summary.detail.contains("stay plaintext"));
        assert!(summary.detail.contains("nothing is claimed encrypted"));
        assert!(summary.detail.contains("Windows Credential Manager"));
        assert!(summary.detail.contains("keychain locked"));
        assert!(!summary.detail.contains("AES-256-GCM"));
        assert!(!summary.label.to_ascii_lowercase().contains("encrypted"));

        let unknown = vault_summary(true, None);
        assert_eq!(unknown.label, "Plaintext fallback");
        assert!(unknown.detail.contains("stay plaintext"));
        assert!(!unknown.label.to_ascii_lowercase().contains("encrypted"));
    }

    #[test]
    fn vault_summary_reports_sealed_files_only_when_keychain_is_available() {
        let summary = vault_summary(true, Some(&keychain(true, "")));
        assert_eq!(summary.label, "Encrypted via OS keychain");
        assert_eq!(summary.tone, Tone::Ok);
        assert!(summary.detail.contains("AES-256-GCM"));
        assert!(summary.detail.contains("Workspace and unsent drafts"));
        assert!(summary.detail.contains("Windows Credential Manager"));
        assert!(summary.detail.contains("switch to sealed"));
        assert!(!summary.detail.contains("wiring pending"));
        assert!(!summary.detail.contains("remain plaintext"));
    }

    #[test]
    fn keychain_card_reports_real_secret_storage_counts() {
        let status = SecretStorageStatus {
            keychain: 2,
            inline: 1,
            keychain_available: true,
            keychain_detail: None,
            secrets_read_only: false,
            secrets_problem: None,
        };
        assert_eq!(
            status.keychain_summary(),
            "2 saved server passwords are stored in the OS keychain."
        );
        assert!(
            status
                .inline_summary()
                .unwrap()
                .contains("1 saved server password is stored as plaintext inline")
        );
        let keychain_only = SecretStorageStatus {
            keychain: 1,
            inline: 0,
            keychain_available: true,
            keychain_detail: None,
            secrets_read_only: false,
            secrets_problem: None,
        };
        assert_eq!(
            keychain_only.keychain_summary(),
            "1 saved server password is stored in the OS keychain."
        );
        assert!(keychain_only.inline_summary().is_none());
        let empty = SecretStorageStatus::default();
        assert!(
            empty
                .keychain_summary()
                .contains("No saved server passwords")
        );
    }

    #[test]
    fn decision_tone_groups_decisions_for_coloring() {
        for decision in ["allowed", "approve", "approved", "granted", "ok", "success"] {
            assert_eq!(decision_tone(decision), DecisionTone::Allowed, "{decision}");
        }
        for decision in ["denied", "blocked", "rejected", "failed", "error"] {
            assert_eq!(decision_tone(decision), DecisionTone::Denied, "{decision}");
        }
        for decision in ["prompted", "request-needed", "pending", "asked"] {
            assert_eq!(decision_tone(decision), DecisionTone::Pending, "{decision}");
        }
        for decision in ["", "noted", "info"] {
            assert_eq!(decision_tone(decision), DecisionTone::Neutral, "{decision}");
        }
    }

    #[test]
    fn timestamps_and_entry_meta_format_for_display() {
        assert_eq!(
            format_time("2026-12-26T10:15:30.123Z"),
            "2026-12-26 10:15:30 UTC"
        );
        assert_eq!(format_time("not-a-date"), "not-a-date");

        let record = AuditRecord {
            seq: 7,
            ts: "2026-12-26T10:15:30.000Z".into(),
            hash: "h".into(),
            prev_hash: "p".into(),
            kind: "agent_action".into(),
            actor: " agent ".into(),
            project: "dir:/work/demo".into(),
            session: String::new(),
            summary: "Ran tool".into(),
            decision: "allowed".into(),
            details: None,
        };
        assert_eq!(
            entry_meta(&record),
            "#7 · actor: agent · project: dir:/work/demo"
        );
        let bare = AuditRecord {
            seq: 1,
            actor: "  ".into(),
            project: String::new(),
            session: String::new(),
            ..record
        };
        assert_eq!(entry_meta(&bare), "#1");
    }

    #[test]
    fn reload_entries_reads_logs_and_keeps_good_entries_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        log.append(AuditEntry::new(
            "tool_run",
            "agent",
            "Ran cargo test",
            "allowed",
        ))
        .unwrap();
        log.append(
            AuditEntry::new("capability", "agent", "exec requested", "prompted")
                .project("dir:/work/demo"),
        )
        .unwrap();

        let mut state = PageState::default();
        reload_entries(&mut state, Some(dir.path()));
        assert_eq!(state.entries.len(), 2);
        assert!(state.entries_error.is_none());
        assert_eq!(state.entries[0].seq, 1);
        assert_eq!(state.entries[1].seq, 2);

        // Break the log: the last good list survives and the error is shown.
        let corrupted = dir.path().join("audit-2030-01.jsonl");
        std::fs::write(&corrupted, "not json\n").unwrap();
        reload_entries(&mut state, Some(dir.path()));
        assert_eq!(state.entries.len(), 2);
        assert!(
            state
                .entries_error
                .as_deref()
                .is_some_and(|error| error.contains("Could not read the audit log"))
        );

        let mut missing = PageState::default();
        reload_entries(&mut missing, None);
        assert!(missing.entries.is_empty());
        assert!(missing.entries_error.is_some());
    }

    #[test]
    fn clear_audit_removes_logs_and_reports_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        log.append(AuditEntry::new(
            "tool_run",
            "agent",
            "Ran cargo test",
            "allowed",
        ))
        .unwrap();

        let mut state = PageState::default();
        reload_entries(&mut state, Some(dir.path()));
        state.verify = Some(verify_chain(dir.path()));
        state.confirm_clear = true;
        clear_audit(&mut state, Some(dir.path()));
        assert!(!state.confirm_clear);
        assert!(state.entries.is_empty());
        assert!(state.verify.is_none());
        assert_eq!(
            state.notice.as_ref().map(|notice| notice.text.as_str()),
            Some("Deleted 1 audit log file.")
        );
        assert!(state.notice.as_ref().is_some_and(|notice| !notice.error));
        assert!(verify_chain(dir.path()).ok);
        assert_eq!(verify_chain(dir.path()).entries, 0);
    }

    #[test]
    fn draw_page_renders_cards_capability_notes_and_entries_at_wide_and_narrow_widths() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path());
        log.append(
            AuditEntry::new("agent_action", "agent", "Approved cargo test", "allowed")
                .project("dir:/work/demo")
                .session("session-1"),
        )
        .unwrap();
        log.append(AuditEntry::new(
            "capability",
            "",
            "Requested exec",
            "prompted",
        ))
        .unwrap();
        log.append(AuditEntry::new("", "", "", "")).unwrap();

        for width in [760.0_f32, 380.0] {
            let mut state = PageState {
                loaded: true,
                keychain: Some(keychain(true, "")),
                secrets: Some(SecretStorageStatus {
                    keychain: 1,
                    inline: 0,
                    keychain_available: true,
                    keychain_detail: None,
                    secrets_read_only: false,
                    secrets_problem: None,
                }),
                entries: log.recent(RECENT_LIMIT).unwrap(),
                entries_error: None,
                verify: Some(verify_chain(dir.path())),
                confirm_clear: true,
                notice: Some(Notice {
                    text: "Opened the audit folder.".into(),
                    error: false,
                }),
            };
            let mut toggles = Toggles {
                vault_enabled: true,
                audit_enabled: true,
            };
            egui::__run_test_ui(|ui| {
                ui.set_width(width);
                let outcome = draw_page(
                    ui,
                    &Palette::dark(),
                    &mut state,
                    &mut toggles,
                    Some(dir.path()),
                    &[],
                );
                assert_eq!(
                    outcome,
                    Outcome {
                        refresh: false,
                        revoke_project: None
                    }
                );
                assert!(ui.min_rect().height() > 200.0);
            });
            assert_eq!(
                toggles,
                Toggles {
                    vault_enabled: true,
                    audit_enabled: true
                }
            );
            assert!(state.confirm_clear);
        }
    }

    #[test]
    fn draw_page_renders_unavailable_keychain_and_plaintext_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = PageState {
            loaded: true,
            keychain: Some(keychain(false, "secret service is not running")),
            secrets: Some(SecretStorageStatus {
                keychain: 0,
                inline: 1,
                keychain_available: false,
                keychain_detail: Some("secret service is not running".into()),
                secrets_read_only: false,
                secrets_problem: None,
            }),
            entries: Vec::new(),
            entries_error: None,
            verify: Some(verify_chain(dir.path())),
            confirm_clear: false,
            notice: None,
        };
        let mut toggles = Toggles {
            vault_enabled: true,
            audit_enabled: false,
        };
        egui::__run_test_ui(|ui| {
            ui.set_width(400.0);
            let outcome = draw_page(ui, &Palette::light(), &mut state, &mut toggles, None, &[]);
            assert!(!outcome.refresh);
        });
        assert!(state.entries.is_empty());
        assert!(!toggles.audit_enabled);
    }

    #[test]
    fn tone_colors_and_keychain_info_cover_all_states() {
        let dark = Palette::dark();
        let light = Palette::light();
        for p in [&dark, &light] {
            let ok = tone_colors(Tone::Ok, p);
            let warn = tone_colors(Tone::Warn, p);
            let muted = tone_colors(Tone::Muted, p);
            assert_ne!(ok, warn);
            assert_ne!(warn, muted);
        }
        assert!(!KeychainInfo::unchecked().available);
        assert!(!KeychainInfo::unchecked().detail.is_empty());
    }
}
