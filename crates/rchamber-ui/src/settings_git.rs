//! Settings → Git & GitHub: helper model, gitmoji picker toggle, identity
//! profiles (with repo-local signing), and the GitHub token in the OS keychain.

use eframe::egui::{self, Align, Id, Layout, Margin, RichText, Stroke, Ui, Vec2};
use rchamber_api::models::ModelRef;
use rchamber_app::Action;
use rchamber_git::IdentityProfile;

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::settings::{page_column, page_header};
use crate::theme::{self, Palette};
use crate::widgets;

#[derive(Clone, Default)]
struct IdentityDraft {
    id: Option<String>,
    name: String,
    email: String,
    color: String,
    icon: String,
    default: bool,
    sign_commits: bool,
    signing_key: String,
}

impl IdentityDraft {
    fn from_profile(profile: &IdentityProfile) -> Self {
        Self {
            id: Some(profile.id.clone()),
            name: profile.name.clone(),
            email: profile.email.clone(),
            color: profile.color.clone(),
            icon: profile.icon.clone(),
            default: profile.default,
            sign_commits: profile.sign_commits,
            signing_key: profile.signing_key.clone().unwrap_or_default(),
        }
    }

    fn to_profile(&self) -> Result<IdentityProfile, String> {
        let id = self
            .id
            .clone()
            .unwrap_or_else(|| format!("identity-{}", rchamber_app::now_ms() as u64));
        let profile = IdentityProfile {
            id,
            name: self.name.trim().to_string(),
            email: self.email.trim().to_string(),
            color: self.color.trim().to_string(),
            icon: self.icon.trim().to_string(),
            default: self.default,
            sign_commits: self.sign_commits,
            signing_key: Some(self.signing_key.trim().to_string())
                .filter(|value| !value.is_empty()),
        };
        profile.validate()?;
        Ok(profile)
    }
}

#[derive(Clone, Default)]
struct GitSettingsUi {
    loaded: bool,
    token_present: bool,
    token_input: String,
    token_message: Option<String>,
    token_error: Option<String>,
    test_request: u64,
    testing: bool,
    draft: Option<IdentityDraft>,
    identity_error: Option<String>,
    status: Option<String>,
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

fn divider(ui: &mut Ui, p: &Palette) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(theme::HAIRLINE, p.border_soft),
    );
}

fn toggle_row(ui: &mut Ui, p: &Palette, label: &str, description: &str, on: &mut bool) -> bool {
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
                        .color(p.fg),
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
            if widgets::switch(ui, on, p).clicked() {
                toggled = true;
            }
        });
    });
    toggled
}

fn password_field(ui: &mut Ui, value: &mut String, hint: &str, p: &Palette, id: Id) {
    ui.add(
        egui::TextEdit::singleline(value)
            .id(id)
            .password(true)
            .hint_text(
                RichText::new(hint)
                    .font(theme::font(13.0))
                    .color(p.fg_muted),
            )
            .text_color(p.fg)
            .font(theme::font(13.0))
            .desired_width(320.0)
            .margin(Margin::symmetric(8, 6)),
    );
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let state_id = Id::unique("rchamber.settings.git.ui");
    let mut state = ui
        .data(|data| data.get_temp::<GitSettingsUi>(state_id))
        .unwrap_or_default();
    if !state.loaded {
        state.loaded = true;
        match rchamber_app::github::load_pat(rchamber_app::vault::keychain_store()) {
            Ok(Some(_)) => state.token_present = true,
            Ok(None) => state.token_present = false,
            Err(error) => {
                state.token_present = false;
                state.token_error = Some(error);
            }
        }
        // Seed one default profile when none exist yet.
        if app.settings.git_identities.is_empty() {
            state.draft = Some(IdentityDraft::default());
        }
    }
    if state.testing
        && app.model.github.test_request_id == state.test_request
        && app.model.github.test_result.is_some()
    {
        state.testing = false;
    }

    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        page_header(
            ui,
            p,
            "Git & GitHub",
            "Identity profiles are applied per repository with repo-local Git config only. The GitHub token is stored in the OS keychain and never written to settings files, logs or audit records.",
        );

        card(ui, p, "Commit helper", |ui| {
            muted(
                ui,
                p,
                "Used for explicit helpers such as drafting a commit message from the staged diff. Resolution order: selected model, housekeeping model, active session model, then first enabled model. Nothing runs until you click a helper button.",
            );
            ui.add_space(theme::SPACE_3);
            let current = app
                .settings
                .housekeeping_model
                .as_ref()
                .map(ModelRef::key)
                .unwrap_or_else(|| "Active session model or first enabled model".to_string());
            ui.label(
                RichText::new(format!("Housekeeping model: {current}"))
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add_space(theme::SPACE_2);
            muted(
                ui,
                p,
                "Change the housekeeping model in Settings → Providers. It is shared by commit drafting, walkthroughs and the default judge for run fusion.",
            );
            ui.add_space(theme::SPACE_3);
            divider(ui, p);
            ui.add_space(theme::SPACE_3);
            let mut gitmoji = app.settings.gitmoji_enabled;
            if toggle_row(
                ui,
                p,
                "Gitmoji picker",
                "Show a searchable gitmoji button in the commit form that inserts the chosen emoji at the cursor. Off by default.",
                &mut gitmoji,
            ) {
                app.settings.gitmoji_enabled = gitmoji;
                app.settings.save();
            }
        });

        card(ui, p, "Identity profiles", |ui| {
            muted(
                ui,
                p,
                "Applying an identity writes only user.name, user.email and optional commit signing settings to this repository's local config (git config --local). Your global ~/.gitconfig is never modified.",
            );
            ui.add_space(theme::SPACE_3);
            let profiles = app.settings.git_identities.clone();
            if profiles.is_empty() {
                muted(ui, p, "No identity profiles yet.");
            }
            for profile in &profiles {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} <{}>", profile.name, profile.email))
                            .font(theme::font_medium(theme::TEXT_UI_LABEL))
                            .color(p.fg),
                    );
                    if profile.default {
                        widgets::pill(ui, "Default", p.fg_muted, p.bg_soft, None);
                    }
                    if profile.sign_commits {
                        widgets::pill(ui, "Signed", p.info_text, p.info_soft, None);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::button(
                            ui,
                            "Edit",
                            Some(Icon::Pencil),
                            widgets::ButtonVariant::Ghost,
                            widgets::ButtonSize::Sm,
                            p,
                        )
                        .clicked()
                        {
                            state.draft = Some(IdentityDraft::from_profile(profile));
                            state.identity_error = None;
                        }
                        if widgets::button(
                            ui,
                            "Delete",
                            Some(Icon::Trash),
                            widgets::ButtonVariant::Ghost,
                            widgets::ButtonSize::Sm,
                            p,
                        )
                        .clicked()
                        {
                            let id = profile.id.clone();
                            app.settings.git_identities.retain(|item| item.id != id);
                            app.settings.save();
                            app.model
                                .workspace_store
                                .git_identities
                                .retain(|_, assigned| assigned != &id);
                            app.model.workspace_store.save();
                            state.status = Some(format!("Removed {}.", profile.name));
                            if state.draft.as_ref().and_then(|draft| draft.id.as_deref())
                                == Some(id.as_str())
                            {
                                state.draft = None;
                            }
                        }
                        if !profile.default
                            && widgets::ghost_button(ui, "Make default", None, p).clicked()
                        {
                            for item in &mut app.settings.git_identities {
                                item.default = item.id == profile.id;
                            }
                            app.settings.save();
                        }
                    });
                });
                ui.add_space(theme::SPACE_2);
            }
            ui.add_space(theme::SPACE_2);
            if state.draft.is_none()
                && widgets::button(
                    ui,
                    "Add identity profile",
                    Some(Icon::Plus),
                    widgets::ButtonVariant::Outline,
                    widgets::ButtonSize::Sm,
                    p,
                )
                .clicked()
            {
                state.draft = Some(IdentityDraft::default());
                state.identity_error = None;
            }
            if let Some(mut draft) = state.draft.take() {
                let mut keep_draft = true;
                ui.add_space(theme::SPACE_3);
                divider(ui, p);
                ui.add_space(theme::SPACE_3);
                ui.label(
                    RichText::new(if draft.id.is_some() {
                        "Edit profile"
                    } else {
                        "New profile"
                    })
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.fg),
                );
                ui.add_space(theme::SPACE_2);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Name").color(p.fg_muted));
                    widgets::text_field(
                        ui,
                        &mut draft.name,
                        "Ada Lovelace",
                        p,
                        Id::unique("git-identity-name"),
                    );
                });
                ui.add_space(theme::SPACE_2);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Email").color(p.fg_muted));
                    widgets::text_field(
                        ui,
                        &mut draft.email,
                        "ada@example.com",
                        p,
                        Id::unique("git-identity-email"),
                    );
                });
                ui.add_space(theme::SPACE_2);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Color").color(p.fg_muted));
                    widgets::text_field(
                        ui,
                        &mut draft.color,
                        "blue",
                        p,
                        Id::unique("git-identity-color"),
                    );
                    ui.add_space(8.0);
                    ui.label(RichText::new("Icon").color(p.fg_muted));
                    widgets::text_field(
                        ui,
                        &mut draft.icon,
                        "user",
                        p,
                        Id::unique("git-identity-icon"),
                    );
                });
                ui.add_space(theme::SPACE_2);
                ui.horizontal(|ui| {
                    widgets::checkbox(ui, &mut draft.default, p);
                    ui.label(RichText::new("Default profile").color(p.fg));
                });
                ui.add_space(theme::SPACE_2);
                ui.horizontal(|ui| {
                    widgets::checkbox(ui, &mut draft.sign_commits, p);
                    ui.label(RichText::new("Sign commits in this repository").color(p.fg));
                });
                if draft.sign_commits {
                    ui.add_space(theme::SPACE_2);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Signing key").color(p.fg_muted));
                        widgets::text_field(
                            ui,
                            &mut draft.signing_key,
                            "Key ID or path to key file",
                            p,
                            Id::unique("git-identity-signing-key"),
                        );
                    });
                    muted(
                        ui,
                        p,
                        "Writes commit.gpgsign=true and user.signingkey locally. A path must point to an existing key file.",
                    );
                }
                if let Some(error) = state.identity_error.as_deref() {
                    ui.add_space(theme::SPACE_2);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.error_text),
                    );
                }
                ui.add_space(theme::SPACE_3);
                ui.horizontal(|ui| {
                    if widgets::button(
                        ui,
                        "Save profile",
                        Some(Icon::Check),
                        widgets::ButtonVariant::Primary,
                        widgets::ButtonSize::Sm,
                        p,
                    )
                    .clicked()
                    {
                        match draft.to_profile() {
                            Ok(profile) => {
                                if profile.default {
                                    for item in &mut app.settings.git_identities {
                                        if item.id != profile.id {
                                            item.default = false;
                                        }
                                    }
                                }
                                if let Some(existing) = app
                                    .settings
                                    .git_identities
                                    .iter_mut()
                                    .find(|item| item.id == profile.id)
                                {
                                    *existing = profile.clone();
                                } else {
                                    app.settings.git_identities.push(profile.clone());
                                }
                                app.settings.save();
                                state.status = Some(format!("Saved {}.", profile.name));
                                keep_draft = false;
                                state.identity_error = None;
                            }
                            Err(error) => state.identity_error = Some(error),
                        }
                    }
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        keep_draft = false;
                        state.identity_error = None;
                    }
                });
                if keep_draft {
                    state.draft = Some(draft);
                }
            }
            if let Some(status) = state.status.as_deref() {
                ui.add_space(theme::SPACE_2);
                muted(ui, p, status);
            }
        });

        card(ui, p, "GitHub token", |ui| {
            muted(
                ui,
                p,
                "Stored in the OS keychain through RustChamber's secret store. Used for the pull request card and the repo-local credential helper (rchamber credential-helper). The token is never logged or written to settings files.",
            );
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                if state.token_present {
                    widgets::pill(
                        ui,
                        "Token stored",
                        p.success_text,
                        p.success_soft,
                        Some(Icon::Check),
                    );
                } else {
                    widgets::pill(ui, "No token stored", p.fg_muted, p.bg_soft, None);
                }
            });
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                password_field(
                    ui,
                    &mut state.token_input,
                    "github_pat_… or ghp_…",
                    p,
                    Id::unique("git-github-token"),
                );
                ui.add_space(6.0);
                if widgets::button(
                    ui,
                    "Save token",
                    Some(Icon::Check),
                    widgets::ButtonVariant::Primary,
                    widgets::ButtonSize::Sm,
                    p,
                )
                .clicked()
                {
                    state.token_message = None;
                    state.token_error = None;
                    match rchamber_app::github::store_pat(
                        rchamber_app::vault::keychain_store(),
                        &state.token_input,
                    ) {
                        Ok(()) => {
                            state.token_input.clear();
                            state.token_present = true;
                            state.token_message =
                                Some("Saved the GitHub token to the OS keychain.".into());
                        }
                        Err(error) => state.token_error = Some(error),
                    }
                }
                if state.token_present
                    && widgets::ghost_button(ui, "Remove", Some(Icon::Trash), p).clicked()
                {
                    match rchamber_app::github::delete_pat(rchamber_app::vault::keychain_store()) {
                        Ok(_) => {
                            state.token_present = false;
                            state.token_message = Some("Removed the stored GitHub token.".into());
                            state.token_error = None;
                        }
                        Err(error) => state.token_error = Some(error),
                    }
                }
            });
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                let test_enabled = state.token_present && !state.testing;
                if widgets::button_ex(
                    ui,
                    if state.testing {
                        "Testing…"
                    } else {
                        "Test connection"
                    },
                    Some(Icon::ShieldCheck),
                    widgets::ButtonVariant::Outline,
                    widgets::ButtonSize::Sm,
                    test_enabled,
                    p,
                )
                .clicked()
                    && test_enabled
                {
                    state.test_request = state
                        .test_request
                        .max(app.model.github.test_request_id)
                        .saturating_add(1);
                    state.testing = true;
                    app.backend.send(Action::GitHubTestConnection {
                        request_id: state.test_request,
                    });
                }
                if !state.token_present {
                    muted(ui, p, "Save a token first, then test the connection.");
                }
            });
            if !state.testing
                && app.model.github.test_request_id == state.test_request
                && let Some(result) = app.model.github.test_result.as_ref()
            {
                ui.add_space(theme::SPACE_2);
                match result {
                    Ok(login) => {
                        ui.label(
                            RichText::new(format!("Connected as {login}."))
                                .font(theme::font(theme::TEXT_META))
                                .color(p.success_text),
                        );
                    }
                    Err(error) => {
                        ui.label(
                            RichText::new(error)
                                .font(theme::font(theme::TEXT_META))
                                .color(p.error_text),
                        );
                    }
                }
            }
            if let Some(message) = state.token_message.as_deref() {
                ui.add_space(theme::SPACE_2);
                muted(ui, p, message);
            }
            if let Some(error) = state.token_error.as_deref() {
                ui.add_space(theme::SPACE_2);
                ui.label(
                    RichText::new(error)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.error_text),
                );
            }
            ui.add_space(theme::SPACE_3);
            divider(ui, p);
            ui.add_space(theme::SPACE_3);
            muted(
                ui,
                p,
                "The credential helper is opt-in per repository from the Git panel. It writes only the repository's local credential.helper and never changes global Git configuration.",
            );
        });
    });

    ui.data_mut(|data| data.insert_temp(state_id, state));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_draft_validates_required_fields() {
        let mut draft = IdentityDraft {
            name: "Ada".into(),
            email: "ada@example.com".into(),
            ..IdentityDraft::default()
        };
        assert!(draft.to_profile().is_ok());
        draft.email.clear();
        assert!(draft.to_profile().is_err());
        let mut draft = IdentityDraft::default();
        assert!(draft.to_profile().is_err());
        draft.name = "Ada".into();
        draft.email = "bad".into();
        assert!(draft.to_profile().is_err());
    }

    #[test]
    fn signed_draft_requires_a_valid_key() {
        let mut draft = IdentityDraft {
            name: "Ada".into(),
            email: "ada@example.com".into(),
            sign_commits: true,
            ..IdentityDraft::default()
        };
        assert!(draft.to_profile().is_err());
        draft.signing_key = "--global".into();
        assert!(draft.to_profile().is_err());
        draft.signing_key = "ABC123".into();
        assert!(draft.to_profile().is_ok());
    }
}
