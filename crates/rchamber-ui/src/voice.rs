//! Voice runtime for the native UI: push-to-talk dictation, audio-file
//! transcription fallback, read-aloud through the system voice or an
//! OpenAI-compatible speech endpoint, and process/temp-file cleanup.
//!
//! Settings and API keys are opt-in; keys are read from the OS keychain only
//! when a request is made and are never kept in [`VoiceRuntime`].

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, CornerRadius, Id, Margin, Rect, RichText, Stroke, Vec2};
use rchamber_app::ToastKind;
use rchamber_app::voice::{self as core, SttConfig, TtsConfig, VoiceKey};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::theme::{self, Palette};
use crate::voice_capture::{self, RecorderHandle};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Composer key used when no session is open (the Home composer).
pub const HOME_COMPOSER_KEY: &str = "home";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationPhase {
    Idle,
    Recording,
    Transcribing,
}

/// What the composer footer should show for its own key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictationView {
    Idle,
    Recording { elapsed: Duration },
    Transcribing,
    Error(String),
}

struct RecordingSession {
    key: String,
    handle: RecorderHandle,
    started: Instant,
}

struct TranscribeJob {
    key: String,
    rx: Receiver<Result<String, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpeakPhase {
    Preparing,
    Speaking,
}

struct SynthJob {
    message_id: Option<String>,
    rx: Receiver<Result<Vec<u8>, String>>,
}

struct Speaking {
    message_id: Option<String>,
    phase: SpeakPhase,
    child: Option<Child>,
    files: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
struct DictationError {
    key: Option<String>,
    message: String,
}

#[derive(Clone, Debug, Default)]
struct SpeakRequest {
    message_id: Option<String>,
    text: String,
    stop: bool,
}

fn speak_request_id() -> Id {
    Id::unique("rchamber/voice/speak-request")
}

/// Runtime state for dictation and read-aloud, owned by [`RustChamber`].
#[derive(Default)]
pub struct VoiceRuntime {
    recording: Option<RecordingSession>,
    transcribing: Option<TranscribeJob>,
    pending_transcript: Option<(String, String)>,
    dictation_error: Option<DictationError>,
    speaking: Option<Speaking>,
    synth: Option<SynthJob>,
    speech_error: Option<String>,
}

impl VoiceRuntime {
    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    pub fn is_transcribing(&self) -> bool {
        self.transcribing.is_some()
    }

    /// Status for the composer bound to `key`. Errors without a key apply to
    /// every composer so missing settings are visible where the user clicked.
    pub fn dictation_view(&self, key: &str) -> DictationView {
        if let Some(recording) = self.recording.as_ref()
            && recording.key == key
        {
            return DictationView::Recording {
                elapsed: recording.started.elapsed(),
            };
        }
        if let Some(job) = self.transcribing.as_ref()
            && job.key == key
        {
            return DictationView::Transcribing;
        }
        if let Some(error) = self.dictation_error.as_ref()
            && error.key.as_deref().is_none_or(|target| target == key)
        {
            return DictationView::Error(error.message.clone());
        }
        DictationView::Idle
    }

    /// Remove and return a finished transcript for `key`. Called by the
    /// composer so the transcript lands in the editable draft, never sent.
    pub fn take_transcript(&mut self, key: &str) -> Option<String> {
        let matches = self
            .pending_transcript
            .as_ref()
            .is_some_and(|(target, _)| target == key);
        if matches {
            self.pending_transcript.take().map(|(_, text)| text)
        } else {
            None
        }
    }

    /// Whether any composer has an active recording or transcription.
    pub fn dictation_active(&self) -> bool {
        self.recording.is_some() || self.transcribing.is_some()
    }

    pub fn last_dictation_error(&self) -> Option<&str> {
        self.dictation_error
            .as_ref()
            .map(|error| error.message.as_str())
    }

    pub fn dismiss_dictation_error(&mut self) {
        self.dictation_error = None;
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking.is_some()
    }

    /// Id of the assistant message currently being voiced, when started from
    /// its footer action.
    pub fn speaking_message(&self) -> Option<&str> {
        self.speaking
            .as_ref()
            .and_then(|speaking| speaking.message_id.as_deref())
    }

    pub fn speaking_label(&self) -> &'static str {
        match self.speaking.as_ref().map(|speaking| speaking.phase) {
            Some(SpeakPhase::Preparing) => "Preparing voice…",
            Some(SpeakPhase::Speaking) => "Reading aloud…",
            None => "",
        }
    }

    pub fn speech_error(&self) -> Option<&str> {
        self.speech_error.as_deref()
    }

    pub fn dismiss_speech_error(&mut self) {
        self.speech_error = None;
    }
}

fn current_composer_key(app: &RustChamber) -> String {
    app.model
        .active_id()
        .map(str::to_string)
        .unwrap_or_else(|| HOME_COMPOSER_KEY.to_string())
}

fn set_dictation_error(
    app: &mut RustChamber,
    ctx: &egui::Context,
    key: Option<&str>,
    message: String,
) {
    app.voice.dictation_error = Some(DictationError {
        key: key.map(str::to_string),
        message: message.clone(),
    });
    app.model.toast(ToastKind::Error, message);
    ctx.request_repaint();
}

fn clear_dictation_error_for(app: &mut RustChamber, key: &str) {
    if app
        .voice
        .dictation_error
        .as_ref()
        .is_some_and(|error| error.key.as_deref().is_none_or(|target| target == key))
    {
        app.voice.dictation_error = None;
    }
}

fn stt_config(app: &RustChamber) -> Result<SttConfig, String> {
    SttConfig {
        base_url: app.settings.voice.stt_base_url.clone(),
        model: app.settings.voice.stt_model.clone(),
    }
    .validate()
}

fn tts_config(app: &RustChamber) -> Result<TtsConfig, String> {
    TtsConfig {
        base_url: app.settings.voice.tts_base_url.clone(),
        model: app.settings.voice.tts_model.clone(),
        voice: app.settings.voice.tts_voice.clone(),
    }
    .validate()
}

fn require_stt_credentials(app: &RustChamber) -> Result<SttConfig, String> {
    let config = stt_config(app)?;
    match core::load_api_key(rchamber_app::vault::keychain_store(), VoiceKey::Stt) {
        Ok(Some(_)) => Ok(config),
        Ok(None) => Err(
            "No speech-to-text API key is saved. Add one in Settings → Voice, or turn dictation off."
                .to_string(),
        ),
        Err(error) => Err(error),
    }
}

/// Start or stop recording for the composer bound to `key`. On builds without
/// microphone capture this explains the limitation and opens the audio-file
/// picker instead.
pub fn toggle_dictation(app: &mut RustChamber, ctx: &egui::Context, key: &str) {
    if !app.settings.voice.dictation_enabled {
        set_dictation_error(
            app,
            ctx,
            Some(key),
            "Dictation is off. Turn it on in Settings → Voice first.".to_string(),
        );
        return;
    }
    if app
        .voice
        .recording
        .as_ref()
        .is_some_and(|recording| recording.key == key)
    {
        stop_recording(app, ctx);
        return;
    }
    if app.voice.dictation_active() {
        app.model.toast(
            ToastKind::Info,
            "Finish the current recording or transcription before starting another.",
        );
        return;
    }
    clear_dictation_error_for(app, key);
    if !voice_capture::capture_supported() {
        let reason = voice_capture::capture_unavailable_reason()
            .unwrap_or("Microphone capture is unavailable in this build.")
            .to_string();
        app.voice.dictation_error = Some(DictationError {
            key: Some(key.to_string()),
            message: reason.clone(),
        });
        app.model.toast(ToastKind::Info, reason);
        transcribe_file_dialog(app, ctx, Some(key));
        return;
    }
    if let Err(error) = require_stt_credentials(app) {
        set_dictation_error(app, ctx, Some(key), error);
        return;
    }
    match RecorderHandle::start() {
        Ok(handle) => {
            app.voice.recording = Some(RecordingSession {
                key: key.to_string(),
                handle,
                started: Instant::now(),
            });
            ctx.request_repaint();
        }
        Err(error) => {
            let message =
                format!("{error} You can transcribe an audio file instead from Settings → Voice.");
            set_dictation_error(app, ctx, Some(key), message);
        }
    }
}

fn stop_recording(app: &mut RustChamber, ctx: &egui::Context) {
    let Some(recording) = app.voice.recording.take() else {
        return;
    };
    match recording.handle.stop() {
        Ok(wav) => spawn_transcription(app, ctx, recording.key, wav, "audio.wav", "audio/wav"),
        Err(error) => {
            set_dictation_error(app, ctx, Some(&recording.key), error);
        }
    }
}

/// Pick an audio file and transcribe it. Used as the fallback when microphone
/// capture is unavailable, from Settings → Voice, and from the palette.
pub fn transcribe_file_dialog(app: &mut RustChamber, ctx: &egui::Context, key: Option<&str>) {
    let key = key
        .map(str::to_string)
        .unwrap_or_else(|| current_composer_key(app));
    if !app.settings.voice.dictation_enabled {
        set_dictation_error(
            app,
            ctx,
            Some(&key),
            "Dictation is off. Turn it on in Settings → Voice first.".to_string(),
        );
        return;
    }
    if app.voice.dictation_active() {
        app.model.toast(
            ToastKind::Info,
            "Finish the current recording or transcription before choosing a file.",
        );
        return;
    }
    if let Err(error) = require_stt_credentials(app) {
        set_dictation_error(app, ctx, Some(&key), error);
        return;
    }
    clear_dictation_error_for(app, &key);
    let Some(path) = rfd::FileDialog::new()
        .add_filter(
            "Audio",
            &[
                "wav", "mp3", "m4a", "webm", "ogg", "oga", "flac", "mpga", "mpeg",
            ],
        )
        .pick_file()
    else {
        return;
    };
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let (mime, upload) = match core::audio_upload_format(name) {
        Ok(format) => format,
        Err(error) => {
            set_dictation_error(app, ctx, Some(&key), error);
            return;
        }
    };
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.len() as usize > core::MAX_AUDIO_BYTES => {
            set_dictation_error(
                app,
                ctx,
                Some(&key),
                "The audio file is larger than 25 MB. Choose a smaller file or record a shorter clip."
                    .to_string(),
            );
            return;
        }
        Err(error) => {
            set_dictation_error(
                app,
                ctx,
                Some(&key),
                format!("Could not read the audio file: {error}"),
            );
            return;
        }
        _ => {}
    }
    match std::fs::read(&path) {
        Ok(bytes) => spawn_transcription(app, ctx, key, bytes, upload, mime),
        Err(error) => set_dictation_error(
            app,
            ctx,
            Some(&key),
            format!("Could not read the audio file: {error}"),
        ),
    }
}

fn spawn_transcription(
    app: &mut RustChamber,
    ctx: &egui::Context,
    key: String,
    bytes: Vec<u8>,
    upload_name: &'static str,
    mime: &'static str,
) {
    let config = match require_stt_credentials(app) {
        Ok(config) => config,
        Err(error) => {
            set_dictation_error(app, ctx, Some(&key), error);
            return;
        }
    };
    let (tx, rx) = mpsc::channel();
    let repaint = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("rchamber-speech-to-text".into())
        .spawn(move || {
            let outcome = (|| {
                let store = rchamber_app::vault::keychain_store();
                let Some(api_key) = core::load_api_key(store, VoiceKey::Stt)? else {
                    return Err(
                        "No speech-to-text API key is saved. Add one in Settings → Voice."
                            .to_string(),
                    );
                };
                core::transcribe_audio(&config, &api_key, &bytes, upload_name, mime)
            })();
            let _ = tx.send(outcome);
            repaint.request_repaint();
        });
    match spawned {
        Ok(_) => {
            app.voice.transcribing = Some(TranscribeJob { key, rx });
            ctx.request_repaint();
        }
        Err(error) => set_dictation_error(
            app,
            ctx,
            Some(&key),
            format!("Could not start the transcription worker: {error}"),
        ),
    }
}

// ---------------------------------------------------------------------------
// Read aloud
// ---------------------------------------------------------------------------

/// Queue a read-aloud request from a message footer. Consumed by [`logic`].
pub fn request_speak(ctx: &egui::Context, message_id: &str, text: &str) {
    ctx.data_mut(|data| {
        data.insert_temp(
            speak_request_id(),
            SpeakRequest {
                message_id: Some(message_id.to_string()),
                text: text.to_string(),
                stop: false,
            },
        );
    });
    ctx.request_repaint();
}

/// Queue a stop request from a message footer. Consumed by [`logic`].
pub fn request_stop(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.insert_temp(
            speak_request_id(),
            SpeakRequest {
                message_id: None,
                text: String::new(),
                stop: true,
            },
        );
    });
    ctx.request_repaint();
}

/// Speak `text` (already an assistant answer) without auto-playing anything
/// on its own. Sanitizes the text first; empty results are reported calmly.
pub fn start_speak(
    app: &mut RustChamber,
    ctx: &egui::Context,
    text: &str,
    message_id: Option<&str>,
) {
    if !app.settings.voice.read_aloud_enabled {
        app.model.toast(
            ToastKind::Info,
            "Read aloud is off. Turn it on in Settings → Voice.",
        );
        return;
    }
    let spoken = core::sanitize_for_speech(text);
    if spoken.trim().is_empty() {
        app.model.toast(
            ToastKind::Info,
            "Nothing to read aloud in that message (code and links are skipped).",
        );
        return;
    }
    stop_speaking(app, ctx);
    app.voice.speech_error = None;
    match app.settings.voice.tts_provider {
        crate::persist::TtsProvider::System => match spawn_system_speech(&spoken) {
            Ok((child, files)) => {
                app.voice.speaking = Some(Speaking {
                    message_id: message_id.map(str::to_string),
                    phase: SpeakPhase::Speaking,
                    child: Some(child),
                    files,
                });
                ctx.request_repaint();
            }
            Err(error) => set_speech_error(app, ctx, error),
        },
        crate::persist::TtsProvider::Http => {
            let config = match tts_config(app) {
                Ok(config) => config,
                Err(error) => {
                    set_speech_error(app, ctx, error);
                    return;
                }
            };
            match core::load_api_key(rchamber_app::vault::keychain_store(), VoiceKey::Tts) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    set_speech_error(
                        app,
                        ctx,
                        "No read-aloud API key is saved. Add one in Settings → Voice, or switch the provider to the system voice."
                            .to_string(),
                    );
                    return;
                }
                Err(error) => {
                    set_speech_error(app, ctx, error);
                    return;
                }
            }
            let (tx, rx) = mpsc::channel();
            let repaint = ctx.clone();
            let input = spoken.clone();
            let spawned = std::thread::Builder::new()
                .name("rchamber-text-to-speech".into())
                .spawn(move || {
                    let outcome = (|| {
                        let store = rchamber_app::vault::keychain_store();
                        let Some(api_key) = core::load_api_key(store, VoiceKey::Tts)? else {
                            return Err(
                                "No read-aloud API key is saved. Add one in Settings → Voice."
                                    .to_string(),
                            );
                        };
                        core::synthesize_speech(&config, &api_key, &input)
                    })();
                    let _ = tx.send(outcome);
                    repaint.request_repaint();
                });
            match spawned {
                Ok(_) => {
                    app.voice.speaking = Some(Speaking {
                        message_id: message_id.map(str::to_string),
                        phase: SpeakPhase::Preparing,
                        child: None,
                        files: Vec::new(),
                    });
                    app.voice.synth = Some(SynthJob {
                        message_id: message_id.map(str::to_string),
                        rx,
                    });
                    ctx.request_repaint();
                }
                Err(error) => set_speech_error(
                    app,
                    ctx,
                    format!("Could not start the read-aloud worker: {error}"),
                ),
            }
        }
    }
}

fn set_speech_error(app: &mut RustChamber, ctx: &egui::Context, message: String) {
    app.voice.speech_error = Some(message.clone());
    app.model.toast(ToastKind::Error, message);
    ctx.request_repaint();
}

/// Stop synthesizing or playing speech and clean up the child process and
/// temporary files.
pub fn stop_speaking(app: &mut RustChamber, ctx: &egui::Context) {
    app.voice.synth = None;
    if let Some(mut speaking) = app.voice.speaking.take() {
        if let Some(mut child) = speaking.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for file in speaking.files {
            let _ = std::fs::remove_file(file);
        }
    }
    ctx.request_repaint();
}

fn temp_file(extension: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "rchamber-voice-{}-{nanos}-{seq}.{extension}",
        std::process::id()
    ))
}

fn hidden_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn find_in_path(candidates: &[&'static str]) -> Option<&'static str> {
    let path = std::env::var_os("PATH")?;
    for candidate in candidates {
        for directory in std::env::split_paths(&path) {
            if directory.join(candidate).is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn spawn_system_speech(text: &str) -> Result<(Child, Vec<PathBuf>), String> {
    let text_file = temp_file("txt");
    if let Err(error) = std::fs::write(&text_file, text.as_bytes()) {
        return Err(format!("Could not prepare the system voice: {error}"));
    }
    let cleanup = |file: &Path| {
        let _ = std::fs::remove_file(file);
    };
    #[cfg(target_os = "windows")]
    let child = hidden_command("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            core::WIN_SYSTEM_SPEECH_SCRIPT,
        ])
        .env(core::WIN_SPEECH_TEXT_ENV, &text_file)
        .spawn();
    #[cfg(target_os = "macos")]
    let child = hidden_command("say").arg("-f").arg(&text_file).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let child = {
        let available: Vec<String> = ["espeak-ng", "espeak", "spd-say"]
            .into_iter()
            .filter(|name| find_in_path(&[name]).is_some())
            .map(str::to_string)
            .collect();
        match core::pick_linux_speech(&available) {
            Some(program) => {
                let args = core::linux_speech_args(program, &text_file, text);
                hidden_command(program).args(args).spawn()
            }
            None => {
                cleanup(&text_file);
                return Err(
                    "No system speech command was found. Install espeak-ng or spd-say, or switch Read aloud to the HTTP provider in Settings → Voice."
                        .to_string(),
                );
            }
        }
    };
    match child {
        Ok(child) => Ok((child, vec![text_file])),
        Err(error) => {
            cleanup(&text_file);
            Err(format!(
                "Could not start the system voice: {error}. Switch Read aloud to the HTTP provider in Settings → Voice if the problem continues."
            ))
        }
    }
}

fn spawn_wav_player(wav: &Path) -> Result<Child, String> {
    #[cfg(target_os = "windows")]
    let child = hidden_command("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            core::WIN_PLAY_WAV_SCRIPT,
        ])
        .env(core::WIN_SPEECH_WAV_ENV, wav)
        .spawn();
    #[cfg(target_os = "macos")]
    let child = hidden_command("afplay").arg(wav).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let child = {
        let available: Vec<String> = ["paplay", "pw-play", "aplay"]
            .into_iter()
            .filter(|name| find_in_path(&[name]).is_some())
            .map(str::to_string)
            .collect();
        match core::pick_linux_player(&available) {
            Some(program) => hidden_command(program).arg(wav).spawn(),
            None => {
                return Err(
                    "No audio player (paplay, pw-play or aplay) was found to play the downloaded speech."
                        .to_string(),
                );
            }
        }
    };
    child.map_err(|error| format!("Could not start audio playback: {error}"))
}

// ---------------------------------------------------------------------------
// Per-pass logic
// ---------------------------------------------------------------------------

/// Called from `eframe::App::logic` every pass. Polls worker threads, applies
/// timeouts, and moves finished transcripts into drafts.
pub fn logic(ctx: &egui::Context, app: &mut RustChamber) {
    // Automatic stop for very long recordings.
    if app
        .voice
        .recording
        .as_ref()
        .is_some_and(|recording| recording.started.elapsed() >= voice_capture::MAX_RECORDING)
    {
        stop_recording(app, ctx);
    }
    if app.voice.is_recording() {
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    // Poll the transcription worker.
    let transcribe_result = match app.voice.transcribing.as_ref().map(|job| job.rx.try_recv()) {
        Some(Ok(outcome)) => {
            let job = app.voice.transcribing.take().expect("job checked above");
            Some((job.key, outcome))
        }
        Some(Err(TryRecvError::Disconnected)) => {
            let job = app.voice.transcribing.take().expect("job checked above");
            Some((
                job.key,
                Err("The transcription stopped unexpectedly. Try again.".to_string()),
            ))
        }
        Some(Err(TryRecvError::Empty)) => {
            ctx.request_repaint_after(Duration::from_millis(150));
            None
        }
        None => None,
    };
    if let Some((key, outcome)) = transcribe_result {
        match outcome {
            Ok(text) => {
                if app.voice.pending_transcript.is_some() {
                    // Deliver the earlier transcript before replacing it.
                    deliver_pending_transcript(app, Some(&key));
                }
                app.voice.pending_transcript = Some((key, text));
                clear_dictation_error_for(app, "");
                ctx.request_repaint();
            }
            Err(message) => set_dictation_error(app, ctx, Some(&key), message),
        }
    }
    deliver_pending_transcript(app, None);

    // Handle a read-aloud request queued from a message footer.
    if let Some(request) = ctx.data_mut(|data| data.remove_temp::<SpeakRequest>(speak_request_id()))
    {
        if request.stop {
            stop_speaking(app, ctx);
        } else {
            start_speak(app, ctx, &request.text, request.message_id.as_deref());
        }
    }

    // Poll HTTP speech synthesis.
    let synth_result = match app.voice.synth.as_ref().map(|job| job.rx.try_recv()) {
        Some(Ok(outcome)) => {
            let job = app.voice.synth.take().expect("job checked above");
            Some((job.message_id, outcome))
        }
        Some(Err(TryRecvError::Disconnected)) => {
            let job = app.voice.synth.take().expect("job checked above");
            Some((
                job.message_id,
                Err("The read-aloud request stopped unexpectedly. Try again.".to_string()),
            ))
        }
        Some(Err(TryRecvError::Empty)) => {
            ctx.request_repaint_after(Duration::from_millis(150));
            None
        }
        None => None,
    };
    if let Some((message_id, outcome)) = synth_result {
        match outcome {
            Ok(wav) => {
                let wav_file = temp_file("wav");
                if let Err(error) = std::fs::write(&wav_file, &wav) {
                    if let Some(speaking) = app.voice.speaking.take() {
                        for file in speaking.files {
                            let _ = std::fs::remove_file(file);
                        }
                    }
                    set_speech_error(
                        app,
                        ctx,
                        format!("Could not save the speech audio for playback: {error}"),
                    );
                } else {
                    match spawn_wav_player(&wav_file) {
                        Ok(child) => {
                            let mut files = vec![wav_file];
                            if let Some(speaking) = app.voice.speaking.take() {
                                files.extend(speaking.files);
                                app.voice.speaking = Some(Speaking {
                                    message_id: message_id.or(speaking.message_id),
                                    phase: SpeakPhase::Speaking,
                                    child: Some(child),
                                    files,
                                });
                            } else {
                                app.voice.speaking = Some(Speaking {
                                    message_id,
                                    phase: SpeakPhase::Speaking,
                                    child: Some(child),
                                    files,
                                });
                            }
                            ctx.request_repaint();
                        }
                        Err(error) => {
                            let _ = std::fs::remove_file(&wav_file);
                            if let Some(speaking) = app.voice.speaking.take() {
                                for file in speaking.files {
                                    let _ = std::fs::remove_file(file);
                                }
                            }
                            set_speech_error(app, ctx, error);
                        }
                    }
                }
            }
            Err(message) => {
                if let Some(speaking) = app.voice.speaking.take() {
                    for file in speaking.files {
                        let _ = std::fs::remove_file(file);
                    }
                }
                set_speech_error(app, ctx, message);
            }
        }
    }

    // Poll the speaking child process.
    let finished = match app.voice.speaking.as_mut() {
        Some(speaking) => match speaking.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(_)) => Some(Ok(())),
                Ok(None) => {
                    ctx.request_repaint_after(Duration::from_millis(200));
                    None
                }
                Err(error) => Some(Err(format!("Playback failed: {error}"))),
            },
            None => {
                ctx.request_repaint_after(Duration::from_millis(150));
                None
            }
        },
        None => None,
    };
    if let Some(outcome) = finished {
        if let Some(speaking) = app.voice.speaking.take() {
            if let Some(mut child) = speaking.child {
                let _ = child.wait();
            }
            for file in speaking.files {
                let _ = std::fs::remove_file(file);
            }
        }
        if let Err(message) = outcome {
            set_speech_error(app, ctx, message);
        }
        ctx.request_repaint();
    }
}

/// Deliver a pending transcript to the composer that is currently visible, or
/// store it on the target draft when the user has switched away.
fn deliver_pending_transcript(app: &mut RustChamber, extra_key: Option<&str>) {
    let Some((key, _)) = app.voice.pending_transcript.as_ref() else {
        return;
    };
    let key = key.clone();
    let current = current_composer_key(app);
    let extra_matches = extra_key.is_some_and(|extra| extra == key);
    if key == current && !extra_matches {
        // The composer inserts it at the cursor on this frame.
        return;
    }
    let Some((key, text)) = app.voice.pending_transcript.take() else {
        return;
    };
    if key == HOME_COMPOSER_KEY {
        app.ui.home_draft = core::append_transcript(&app.ui.home_draft, &text);
    } else if let Some(chat) = app.model.active.as_mut()
        && chat.session.id == key
    {
        chat.draft = core::append_transcript(&chat.draft, &text);
        app.model.drafts.insert(key, chat.draft.clone());
        app.model.drafts_changed_at = rchamber_app::now_ms();
    } else {
        let draft = app.model.drafts.entry(key).or_default();
        *draft = core::append_transcript(draft, &text);
        app.model.drafts_changed_at = rchamber_app::now_ms();
    }
    app.model
        .toast(ToastKind::Info, "Transcript added to the saved draft.");
    app.voice.pending_transcript = None;
}

/// Stop playback, recording, and workers when the app exits.
pub fn shutdown(app: &mut RustChamber) {
    app.voice.synth = None;
    if let Some(speaking) = app.voice.speaking.take() {
        if let Some(mut child) = speaking.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        for file in speaking.files {
            let _ = std::fs::remove_file(file);
        }
    }
    // Dropping the recorder stops and joins the capture thread.
    app.voice.recording = None;
    app.voice.transcribing = None;
}

// ---------------------------------------------------------------------------
// Floating speaking bar
// ---------------------------------------------------------------------------

/// Small keyboard-accessible bar with a Stop action while speech is playing.
pub fn overlay(ctx: &egui::Context, app: &mut RustChamber, p: &Palette) {
    if !app.voice.is_speaking() {
        return;
    }
    let label = app.voice.speaking_label();
    egui::Area::new(Id::unique("rchamber/voice/speaking-bar"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_TOP, [0.0, 52.0])
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(p.card)
                .stroke(Stroke::new(theme::BORDER, p.border))
                .corner_radius(CornerRadius::same(theme::radius::LG))
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                        icons::paint(
                            ui,
                            Icon::Volume,
                            Rect::from_center_size(icon_rect.center(), Vec2::splat(14.0)),
                            p.fg_muted,
                        );
                        ui.label(
                            RichText::new(label)
                                .font(theme::font_medium(theme::TEXT_META))
                                .color(p.fg),
                        );
                        if crate::widgets::ghost_button(ui, "Stop", Some(Icon::Stop), p).clicked() {
                            stop_speaking(app, ctx);
                        }
                    });
                });
        });
}
