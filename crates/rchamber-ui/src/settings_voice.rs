//! Settings → Voice: opt-in dictation (OpenAI-compatible speech-to-text) and
//! read-aloud (system voice or OpenAI-compatible speech). API keys live only
//! in the OS keychain and are never shown again after saving.

use eframe::egui::{self, Align, Id, Layout, Margin, RichText, Stroke, Ui, Vec2};
use rchamber_app::voice as core;
use rchamber_app::voice::VoiceKey;

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::persist::TtsProvider;
use crate::settings::{page_column, page_header};
use crate::theme::{self, Palette};
use crate::voice_capture;
use crate::widgets;

#[derive(Clone, Default)]
struct VoiceUi {
    loaded: bool,
    stt_base_url: String,
    stt_model: String,
    stt_error: Option<String>,
    stt_message: Option<String>,
    stt_key_input: String,
    stt_key_present: bool,
    stt_key_error: Option<String>,
    tts_base_url: String,
    tts_model: String,
    tts_voice: String,
    tts_error: Option<String>,
    tts_message: Option<String>,
    tts_key_input: String,
    tts_key_present: bool,
    tts_key_error: Option<String>,
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let state_id = Id::unique("rchamber.settings.voice.ui");
    let mut state = ui
        .data(|data| data.get_temp::<VoiceUi>(state_id))
        .unwrap_or_default();
    if !state.loaded {
        state.loaded = true;
        state.stt_base_url = app.settings.voice.stt_base_url.clone();
        state.stt_model = app.settings.voice.stt_model.clone();
        state.tts_base_url = app.settings.voice.tts_base_url.clone();
        state.tts_model = app.settings.voice.tts_model.clone();
        state.tts_voice = app.settings.voice.tts_voice.clone();
        let store = rchamber_app::vault::keychain_store();
        match core::load_api_key(store, VoiceKey::Stt) {
            Ok(Some(_)) => state.stt_key_present = true,
            Ok(None) => {}
            Err(error) => state.stt_key_error = Some(error),
        }
        match core::load_api_key(store, VoiceKey::Tts) {
            Ok(Some(_)) => state.tts_key_present = true,
            Ok(None) => {}
            Err(error) => state.tts_key_error = Some(error),
        }
    }

    let ctx = ui.ctx().clone();
    let dictation_on = app.settings.voice.dictation_enabled;
    let read_aloud_on = app.settings.voice.read_aloud_enabled;
    let provider = app.settings.voice.tts_provider;

    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        page_header(
            ui,
            p,
            "Voice & Speech",
            "Opt-in dictation and read-aloud. Audio or text leaves this machine only when you configure an HTTP endpoint below. API keys stay in the OS keychain and are never written to settings, logs, exports or audit records.",
        );

        // ------------------------------------------------------- dictation
        card(ui, p, "Dictation (speech to text)", |ui| {
            let mut enabled = dictation_on;
            if toggle_row(
                ui,
                p,
                "Enable dictation",
                "Adds a microphone button to the message composer and lets a Dictation shortcut start and stop recording. Off by default. The transcript is inserted into the draft for editing and is never sent automatically.",
                &mut enabled,
            ) {
                app.settings.voice.dictation_enabled = enabled;
                app.settings.save();
                ctx.request_repaint();
            }
            ui.add_space(theme::SPACE_3);
            if !dictation_on {
                muted(
                    ui,
                    p,
                    "Dictation is off. You can prepare the endpoint and key now and turn it on when ready.",
                );
                ui.add_space(theme::SPACE_3);
            }

            ui.label(
                RichText::new("Speech-to-text endpoint (OpenAI-compatible)")
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add_space(theme::SPACE_2);
            field_row(
                ui,
                p,
                "Base URL",
                &mut state.stt_base_url,
                "https://api.openai.com/v1",
                state.stt_error.is_some(),
                Id::unique("voice-stt-base-url"),
            );
            ui.add_space(theme::SPACE_2);
            field_row(
                ui,
                p,
                "Model",
                &mut state.stt_model,
                "whisper-1",
                state.stt_error.is_some(),
                Id::unique("voice-stt-model"),
            );
            ui.add_space(theme::SPACE_2);
            muted(
                ui,
                p,
                "Audio is sent to {base}/audio/transcriptions with the saved key. The default is OpenAI; any server that accepts the same upload format works, including a local one.",
            );
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                if widgets::primary_button(ui, "Save dictation settings", None, p).clicked() {
                    state.stt_message = None;
                    state.stt_error = None;
                    let config = core::SttConfig {
                        base_url: state.stt_base_url.clone(),
                        model: state.stt_model.clone(),
                    };
                    match config.validate() {
                        Ok(config) => {
                            state.stt_base_url = config.base_url.clone();
                            state.stt_model = config.model.clone();
                            app.settings.voice.stt_base_url = config.base_url;
                            app.settings.voice.stt_model = config.model;
                            app.settings.save();
                            state.stt_message = Some("Saved dictation settings.".to_string());
                        }
                        Err(error) => state.stt_error = Some(error),
                    }
                }
                if widgets::ghost_button(ui, "Reset to defaults", None, p).clicked() {
                    state.stt_base_url = core::DEFAULT_STT_BASE_URL.to_string();
                    state.stt_model = core::DEFAULT_STT_MODEL.to_string();
                    state.stt_error = None;
                    state.stt_message =
                        Some("Defaults restored in the fields. Save to apply.".to_string());
                }
            });
            if let Some(error) = state.stt_error.as_deref() {
                ui.add_space(theme::SPACE_2);
                status_line(ui, p, error, p.error_text);
            }
            if let Some(message) = state.stt_message.as_deref() {
                ui.add_space(theme::SPACE_2);
                status_line(ui, p, message, p.success_text);
            }

            ui.add_space(theme::SPACE_3);
            divider(ui, p);
            ui.add_space(theme::SPACE_3);
            key_block(
                ui,
                p,
                "Speech-to-text API key",
                "Stored in the OS keychain. After saving, the key is never shown again.",
                "sk-…",
                "voice-stt-key",
                VoiceKey::Stt,
                &mut state.stt_key_input,
                &mut state.stt_key_present,
                &mut state.stt_key_error,
            );

            ui.add_space(theme::SPACE_3);
            divider(ui, p);
            ui.add_space(theme::SPACE_3);
            ui.label(
                RichText::new("Microphone capture")
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add_space(theme::SPACE_1);
            if voice_capture::capture_supported() {
                muted(
                    ui,
                    p,
                    "Recording uses the system input device. Click the microphone in the composer (or press the Dictation shortcut) to start and stop; recordings stop automatically after two minutes. Nothing is kept after transcription.",
                );
            } else {
                status_line(
                    ui,
                    p,
                    voice_capture::capture_unavailable_reason().unwrap_or(
                        "Microphone capture is unavailable in this build. Choose an audio file to transcribe instead.",
                    ),
                    p.warning_text,
                );
            }
            ui.add_space(theme::SPACE_3);
            let can_pick = dictation_on && !app.voice.dictation_active();
            if widgets::button_ex(
                ui,
                "Transcribe an audio file…",
                Some(Icon::File),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Sm,
                can_pick,
                p,
            )
            .clicked()
                && can_pick
            {
                crate::voice::transcribe_file_dialog(app, &ctx, None);
            }
            if !dictation_on {
                ui.add_space(theme::SPACE_2);
                muted(ui, p, "Turn on Enable dictation to transcribe a file.");
            }
            ui.add_space(theme::SPACE_3);
            if app.voice.is_recording() {
                status_line(
                    ui,
                    p,
                    "Recording… click the microphone in the composer or press the shortcut again to stop and transcribe.",
                    p.warning_text,
                );
            } else if app.voice.is_transcribing() {
                status_line(ui, p, "Transcribing audio…", p.info_text);
            } else if let Some(error) = app.voice.last_dictation_error().map(str::to_string) {
                ui.horizontal(|ui| {
                    status_line(ui, p, &error, p.error_text);
                    if widgets::ghost_button(ui, "Dismiss", None, p).clicked() {
                        app.voice.dismiss_dictation_error();
                    }
                });
            } else {
                muted(ui, p, "Dictation is idle.");
            }
        });

        // ----------------------------------------------------- read aloud
        card(ui, p, "Read aloud (text to speech)", |ui| {
            let mut enabled = read_aloud_on;
            if toggle_row(
                ui,
                p,
                "Enable read aloud",
                "Adds a speaker button to assistant answers. Nothing plays automatically: speech starts only when you click Read aloud or use the shortcut. Code blocks, link targets and Markdown syntax are skipped before speaking.",
                &mut enabled,
            ) {
                app.settings.voice.read_aloud_enabled = enabled;
                app.settings.save();
                ctx.request_repaint();
            }
            ui.add_space(theme::SPACE_3);
            if !read_aloud_on {
                muted(
                    ui,
                    p,
                    "Read aloud is off. You can choose the voice and endpoint now and turn it on when ready.",
                );
                ui.add_space(theme::SPACE_3);
            }

            ui.label(
                RichText::new("Voice source")
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add_space(theme::SPACE_2);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                for option in [TtsProvider::System, TtsProvider::Http] {
                    if widgets::chip(
                        ui,
                        option.label(),
                        Some(if option == TtsProvider::System {
                            Icon::Volume
                        } else {
                            Icon::Server
                        }),
                        provider == option,
                        p,
                    )
                    .on_hover_text(match option {
                        TtsProvider::System => "Offline voice through the operating system",
                        TtsProvider::Http => "OpenAI-compatible /audio/speech endpoint",
                    })
                    .clicked()
                        && provider != option
                    {
                        app.settings.voice.tts_provider = option;
                        app.settings.save();
                        ctx.request_repaint();
                    }
                }
            });
            ui.add_space(theme::SPACE_3);

            match provider {
                TtsProvider::System => {
                    system_voice_summary(ui, p);
                }
                TtsProvider::Http => {
                    ui.label(
                        RichText::new("Speech endpoint (OpenAI-compatible)")
                            .font(theme::font_medium(theme::TEXT_UI_LABEL))
                            .color(p.fg),
                    );
                    ui.add_space(theme::SPACE_2);
                    field_row(
                        ui,
                        p,
                        "Base URL",
                        &mut state.tts_base_url,
                        "https://api.openai.com/v1",
                        state.tts_error.is_some(),
                        Id::unique("voice-tts-base-url"),
                    );
                    ui.add_space(theme::SPACE_2);
                    field_row(
                        ui,
                        p,
                        "Model",
                        &mut state.tts_model,
                        "gpt-4o-mini-tts",
                        state.tts_error.is_some(),
                        Id::unique("voice-tts-model"),
                    );
                    ui.add_space(theme::SPACE_2);
                    muted(ui, p, "Voice");
                    ui.add_space(theme::SPACE_1);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(theme::SPACE_1, theme::SPACE_1);
                        for voice in core::voice_options(&state.tts_voice) {
                            let selected = voice == state.tts_voice;
                            if widgets::chip(ui, &voice, None, selected, p).clicked() && !selected {
                                state.tts_voice = voice;
                            }
                        }
                    });
                    ui.add_space(theme::SPACE_3);
                    ui.horizontal(|ui| {
                        if widgets::primary_button(ui, "Save read-aloud settings", None, p)
                            .clicked()
                        {
                            state.tts_message = None;
                            state.tts_error = None;
                            let config = core::TtsConfig {
                                base_url: state.tts_base_url.clone(),
                                model: state.tts_model.clone(),
                                voice: state.tts_voice.clone(),
                            };
                            match config.validate() {
                                Ok(config) => {
                                    state.tts_base_url = config.base_url.clone();
                                    state.tts_model = config.model.clone();
                                    state.tts_voice = config.voice.clone();
                                    app.settings.voice.tts_base_url = config.base_url;
                                    app.settings.voice.tts_model = config.model;
                                    app.settings.voice.tts_voice = config.voice;
                                    app.settings.save();
                                    state.tts_message =
                                        Some("Saved read-aloud settings.".to_string());
                                }
                                Err(error) => state.tts_error = Some(error),
                            }
                        }
                        if widgets::ghost_button(ui, "Reset to defaults", None, p).clicked() {
                            state.tts_base_url = core::DEFAULT_TTS_BASE_URL.to_string();
                            state.tts_model = core::DEFAULT_TTS_MODEL.to_string();
                            state.tts_voice = core::DEFAULT_TTS_VOICE.to_string();
                            state.tts_error = None;
                            state.tts_message =
                                Some("Defaults restored in the fields. Save to apply.".to_string());
                        }
                    });
                    if let Some(error) = state.tts_error.as_deref() {
                        ui.add_space(theme::SPACE_2);
                        status_line(ui, p, error, p.error_text);
                    }
                    if let Some(message) = state.tts_message.as_deref() {
                        ui.add_space(theme::SPACE_2);
                        status_line(ui, p, message, p.success_text);
                    }
                    ui.add_space(theme::SPACE_3);
                    divider(ui, p);
                    ui.add_space(theme::SPACE_3);
                    key_block(
                        ui,
                        p,
                        "Read-aloud API key",
                        "Stored in the OS keychain. Speech text is sent only to the endpoint above with this key.",
                        "sk-…",
                        "voice-tts-key",
                        VoiceKey::Tts,
                        &mut state.tts_key_input,
                        &mut state.tts_key_present,
                        &mut state.tts_key_error,
                    );
                }
            }

            ui.add_space(theme::SPACE_3);
            divider(ui, p);
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                let test = widgets::secondary_button(ui, "Test voice", Some(Icon::Volume), p);
                if test
                    .on_hover_text("Speak a short sample with the current settings")
                    .clicked()
                {
                    crate::voice::start_speak(
                        app,
                        &ctx,
                        "RustChamber is ready to read answers aloud.",
                        None,
                    );
                }
                if app.voice.is_speaking()
                    && widgets::ghost_button(ui, "Stop", Some(Icon::Stop), p).clicked()
                {
                    crate::voice::stop_speaking(app, &ctx);
                }
            });
            ui.add_space(theme::SPACE_2);
            if app.voice.is_speaking() {
                status_line(ui, p, app.voice.speaking_label(), p.info_text);
            } else if let Some(error) = app.voice.speech_error().map(str::to_string) {
                ui.horizontal(|ui| {
                    status_line(ui, p, &error, p.error_text);
                    if widgets::ghost_button(ui, "Dismiss", None, p).clicked() {
                        app.voice.dismiss_speech_error();
                    }
                });
            } else {
                muted(ui, p, "Not speaking.");
            }
        });
    });

    ui.data_mut(|data| data.insert_temp(state_id, state));
}

fn system_voice_summary(ui: &mut Ui, p: &Palette) {
    #[cfg(target_os = "windows")]
    muted(
        ui,
        p,
        "Uses the built-in Windows speech synthesizer (System.Speech). It works offline and sends no text over the network.",
    );
    #[cfg(target_os = "macos")]
    muted(
        ui,
        p,
        "Uses the built-in macOS `say` command with your default system voice. It works offline and sends no text over the network.",
    );
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let path = std::env::var_os("PATH");
        let available: Vec<String> = ["espeak-ng", "espeak", "spd-say"]
            .into_iter()
            .filter(|candidate| {
                path.as_ref().is_some_and(|path| {
                    std::env::split_paths(path).any(|dir| dir.join(candidate).is_file())
                })
            })
            .map(str::to_string)
            .collect();
        match core::pick_linux_speech(&available) {
            Some(program) => {
                muted(
                    ui,
                    p,
                    &format!(
                        "Uses the system command `{program}`. It works offline and sends no text over the network."
                    ),
                );
            }
            None => {
                muted(
                    ui,
                    p,
                    "No system speech command was found (espeak-ng, espeak or spd-say). Install one of them, or switch the voice source to the HTTP endpoint. The system voice works offline and sends no text over the network.",
                );
            }
        }
    }
}

fn key_block(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    description: &str,
    hint: &str,
    id_salt: &str,
    key: VoiceKey,
    input: &mut String,
    present: &mut bool,
    error: &mut Option<String>,
) {
    ui.label(
        RichText::new(title)
            .font(theme::font_medium(theme::TEXT_UI_LABEL))
            .color(p.fg),
    );
    ui.add_space(theme::SPACE_1);
    muted(ui, p, description);
    ui.add_space(theme::SPACE_2);
    ui.horizontal(|ui| {
        if *present {
            widgets::pill(
                ui,
                "Key stored",
                p.success_text,
                p.success_soft,
                Some(Icon::Check),
            );
        } else {
            widgets::pill(ui, "No key stored", p.fg_muted, p.bg_soft, None);
        }
    });
    ui.add_space(theme::SPACE_2);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_2;
        ui.add(
            egui::TextEdit::singleline(input)
                .id(Id::unique(id_salt))
                .password(true)
                .hint_text(
                    RichText::new(hint)
                        .font(theme::font(13.0))
                        .color(p.fg_muted),
                )
                .text_color(p.fg)
                .font(theme::font(13.0))
                .desired_width(300.0)
                .margin(Margin::symmetric(8, 6)),
        );
        if widgets::button(
            ui,
            "Save key",
            Some(Icon::Check),
            widgets::ButtonVariant::Primary,
            widgets::ButtonSize::Sm,
            p,
        )
        .clicked()
        {
            *error = None;
            match core::store_api_key(rchamber_app::vault::keychain_store(), key, input) {
                Ok(()) => {
                    input.clear();
                    *present = true;
                }
                Err(message) => *error = Some(message),
            }
        }
        if *present && widgets::ghost_button(ui, "Remove", Some(Icon::Trash), p).clicked() {
            match core::delete_api_key(rchamber_app::vault::keychain_store(), key) {
                Ok(_) => {
                    *present = false;
                    *error = None;
                }
                Err(message) => *error = Some(message),
            }
        }
    });
    if let Some(message) = error.as_deref() {
        ui.add_space(theme::SPACE_2);
        status_line(ui, p, message, p.error_text);
    }
}

fn field_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    value: &mut String,
    hint: &str,
    invalid: bool,
    id: Id,
) {
    let row_width = ui.available_width();
    let field_width = (row_width - 130.0).clamp(160.0, 360.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_2;
        ui.allocate_ui_with_layout(
            Vec2::new(field_width, 0.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(field_width);
                ui.label(
                    RichText::new(label)
                        .font(theme::font_medium(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
            },
        );
        widgets::text_field_ex(ui, value, hint, invalid, true, p, id);
    });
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
            let response = widgets::switch_ex(ui, on, widgets::SwitchSize::Default, true, p);
            if response.clicked() {
                toggled = true;
            }
        });
    });
    toggled
}
