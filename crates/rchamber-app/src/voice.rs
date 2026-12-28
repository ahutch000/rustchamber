//! Opt-in voice helpers shared by the native UI and tests:
//! OpenAI-compatible speech-to-text and speech-synthesis requests, API key
//! storage accounts, WAV encoding for microphone recordings, transcript
//! merging and spoken-text sanitizing.
//!
//! API keys live only in the OS keychain through [`rchamber_trust`]. Nothing
//! here logs audio, transcripts or keys, and audio only leaves the machine
//! when the user has configured an HTTP endpoint.

use std::path::Path;

use rchamber_trust::{SecretStore, store_verified};

/// Default OpenAI-compatible base URL for speech-to-text.
pub const DEFAULT_STT_BASE_URL: &str = "https://api.openai.com/v1";
/// Default speech-to-text model.
pub const DEFAULT_STT_MODEL: &str = "whisper-1";
/// Default OpenAI-compatible base URL for speech synthesis.
pub const DEFAULT_TTS_BASE_URL: &str = "https://api.openai.com/v1";
/// Default speech-synthesis model.
pub const DEFAULT_TTS_MODEL: &str = "gpt-4o-mini-tts";
/// Default HTTP voice.
pub const DEFAULT_TTS_VOICE: &str = "alloy";
/// Voice names offered by the HTTP read-aloud picker. Custom servers may use
/// other names; the picker keeps an unknown saved voice as an extra option.
pub const HTTP_VOICES: &[&str] = &[
    "alloy", "ash", "ballad", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer", "verse",
];
/// Request bodies larger than this are rejected before hitting the network.
pub const MAX_AUDIO_BYTES: usize = 25 * 1024 * 1024;
/// Spoken text is capped so a huge answer cannot queue minutes of speech.
pub const MAX_SPEECH_CHARS: usize = 4000;
/// Keychain account for the speech-to-text API key.
pub const STT_KEY_ACCOUNT: &str = "voice.stt.api-key";
/// Keychain account for the speech-synthesis API key.
pub const TTS_KEY_ACCOUNT: &str = "voice.tts.api-key";

/// Environment variable that tells the Windows speech script where the UTF-8
/// text file to read is. Passing text through a file and an environment
/// variable keeps arbitrary answer text out of the command line.
pub const WIN_SPEECH_TEXT_ENV: &str = "RCHAMBER_TTS_TEXT";
/// Environment variable for the WAV file played by the Windows HTTP player.
pub const WIN_SPEECH_WAV_ENV: &str = "RCHAMBER_TTS_WAV";
/// PowerShell script that reads [`WIN_SPEECH_TEXT_ENV`] and speaks it with the
/// built-in Windows system voice.
pub const WIN_SYSTEM_SPEECH_SCRIPT: &str = "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.SetOutputToDefaultAudioDevice(); $text = [System.IO.File]::ReadAllText($env:RCHAMBER_TTS_TEXT, [System.Text.Encoding]::UTF8); $s.Speak($text); $s.Dispose()";
/// PowerShell script that plays the WAV file named by [`WIN_SPEECH_WAV_ENV`]
/// synchronously so stopping the process stops playback.
pub const WIN_PLAY_WAV_SCRIPT: &str = "$player = New-Object System.Media.SoundPlayer -ArgumentList $env:RCHAMBER_TTS_WAV; $player.PlaySync()";

// ---------------------------------------------------------------------------
// Keys (OS keychain only)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceKey {
    Stt,
    Tts,
}

impl VoiceKey {
    pub fn account(self) -> &'static str {
        match self {
            Self::Stt => STT_KEY_ACCOUNT,
            Self::Tts => TTS_KEY_ACCOUNT,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stt => "speech-to-text",
            Self::Tts => "read-aloud",
        }
    }
}

pub fn validate_api_key(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter an API key.".to_string());
    }
    if trimmed.len() > 512
        || trimmed.chars().any(char::is_control)
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err("That API key does not look valid.".to_string());
    }
    Ok(trimmed.to_string())
}

/// Store a voice API key in the OS keychain after verifying read-back.
pub fn store_api_key(store: &dyn SecretStore, key: VoiceKey, value: &str) -> Result<(), String> {
    let value = validate_api_key(value)?;
    store_verified(store, key.account(), &value).map_err(|error| {
        format!(
            "Could not save the {} API key in the OS keychain: {}",
            key.label(),
            error.to_string().replace(&value, "***")
        )
    })
}

/// Read the stored voice API key. `Ok(None)` means no key is saved.
pub fn load_api_key(store: &dyn SecretStore, key: VoiceKey) -> Result<Option<String>, String> {
    let value = store.get(key.account()).map_err(|error| {
        format!(
            "Could not read the {} API key from the OS keychain: {error}",
            key.label()
        )
    })?;
    Ok(value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty()))
}

pub fn delete_api_key(store: &dyn SecretStore, key: VoiceKey) -> Result<bool, String> {
    store.delete(key.account()).map_err(|error| {
        format!(
            "Could not remove the {} API key from the OS keychain: {error}",
            key.label()
        )
    })
}

// ---------------------------------------------------------------------------
// Configuration validation (pure)
// ---------------------------------------------------------------------------

/// Validate an OpenAI-compatible API base URL. Accepts `http://` and
/// `https://` URLs, rejects credentials, query strings and fragments, and
/// normalizes away trailing slashes so endpoint paths join predictably.
pub fn validate_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter an API base URL such as https://api.openai.com/v1.".to_string());
    }
    if trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return Err("That base URL looks invalid.".to_string());
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|_| "Enter a full URL such as https://api.openai.com/v1.".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Base URL must start with http:// or https://.".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("Base URL needs a host name.".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Do not put credentials in the base URL; save the API key instead.".to_string(),
        );
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Base URL must not include a query string or fragment.".to_string());
    }
    let normalized = parsed.as_str().trim_end_matches('/').to_string();
    Ok(normalized)
}

/// Join an API base URL with a path below it, validating the base first.
pub fn endpoint_url(base_url: &str, path: &str) -> Result<String, String> {
    let base = validate_base_url(base_url)?;
    let path = path.trim_start_matches('/');
    if path.is_empty() {
        return Err("API endpoint path is missing.".to_string());
    }
    Ok(format!("{base}/{path}"))
}

pub fn validate_model(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a model name such as whisper-1 or gpt-4o-mini-tts.".to_string());
    }
    if trimmed.len() > 128 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("That model name looks invalid.".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn validate_voice(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Pick a voice such as alloy or nova.".to_string());
    }
    if trimmed.len() > 64 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("That voice name looks invalid.".to_string());
    }
    Ok(trimmed.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SttConfig {
    pub base_url: String,
    pub model: String,
}

impl SttConfig {
    pub fn validate(&self) -> Result<Self, String> {
        let base_url = validate_base_url(&self.base_url)?;
        let model = validate_model(&self.model)?;
        Ok(Self { base_url, model })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TtsConfig {
    pub base_url: String,
    pub model: String,
    pub voice: String,
}

impl TtsConfig {
    pub fn validate(&self) -> Result<Self, String> {
        let base_url = validate_base_url(&self.base_url)?;
        let model = validate_model(&self.model)?;
        let voice = validate_voice(&self.voice)?;
        Ok(Self {
            base_url,
            model,
            voice,
        })
    }
}

/// Voice picker options for the HTTP provider, keeping a custom saved voice.
pub fn voice_options(current: &str) -> Vec<String> {
    let mut options: Vec<String> = HTTP_VOICES.iter().map(|voice| voice.to_string()).collect();
    let current = current.trim();
    if !current.is_empty() && !options.iter().any(|voice| voice == current) {
        options.push(current.to_string());
    }
    options
}

/// MIME type and upload file name for a supported audio file extension.
/// Returns `(mime, upload_file_name)`.
pub fn audio_upload_format(file_name: &str) -> Result<(&'static str, &'static str), String> {
    let extension = Path::new(file_name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (mime, upload) = match extension.as_str() {
        "wav" => ("audio/wav", "audio.wav"),
        "mp3" | "mpga" | "mpeg" => ("audio/mpeg", "audio.mp3"),
        "m4a" => ("audio/mp4", "audio.m4a"),
        "webm" => ("audio/webm", "audio.webm"),
        "ogg" | "oga" => ("audio/ogg", "audio.ogg"),
        "flac" => ("audio/flac", "audio.flac"),
        _ => {
            return Err(
                "Unsupported audio file. Choose a WAV, MP3, M4A, WebM, OGG or FLAC file."
                    .to_string(),
            );
        }
    };
    Ok((mime, upload))
}

// ---------------------------------------------------------------------------
// Spoken-text sanitizer (pure)
// ---------------------------------------------------------------------------

fn starts_with_ignore_case(chars: &[char], needle: &str) -> bool {
    let mut iter = chars.iter();
    for expected in needle.chars() {
        match iter.next() {
            Some(actual) if actual.eq_ignore_ascii_case(&expected) => {}
            _ => return false,
        }
    }
    true
}

/// Parses `[label](url)` / `![alt](url)` / `[label][ref]` starting at `start`
/// (which must point at `[`). Returns the label and the index after the link.
fn parse_bracket(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut depth = 0usize;
    let mut end = None;
    let mut index = start;
    while index < chars.len() {
        match chars[index] {
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end = Some(index);
                    break;
                }
            }
            _ => {}
        }
        index += 1;
    }
    let end = end?;
    let label: String = chars[start + 1..end].iter().collect();
    let next = end + 1;
    if next < chars.len() && chars[next] == '(' {
        let mut paren = 0usize;
        let mut cursor = next;
        while cursor < chars.len() {
            match chars[cursor] {
                '(' => paren += 1,
                ')' => {
                    paren = paren.saturating_sub(1);
                    if paren == 0 {
                        return Some((label, cursor + 1));
                    }
                }
                _ => {}
            }
            cursor += 1;
        }
        return Some((label, chars.len()));
    }
    if next < chars.len() && chars[next] == '[' {
        let mut cursor = next + 1;
        while cursor < chars.len() && chars[cursor] != ']' {
            cursor += 1;
        }
        if cursor < chars.len() {
            return Some((label, cursor + 1));
        }
    }
    None
}

fn strip_links_and_code(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let count = chars.len();
    let mut out = String::new();
    let mut index = 0;
    while index < count {
        let current = chars[index];
        if current == '`' {
            // Inline code is skipped entirely.
            index += 1;
            while index < count && chars[index] != '`' {
                index += 1;
            }
            if index < count {
                index += 1;
            }
            continue;
        }
        if current == '!'
            && index + 1 < count
            && chars[index + 1] == '['
            && let Some((_, next)) = parse_bracket(&chars, index + 1)
        {
            index = next;
            continue;
        }
        if current == '['
            && let Some((label, next)) = parse_bracket(&chars, index)
        {
            out.push_str(&strip_links_and_code(&label));
            index = next;
            continue;
        }
        if current == '<' {
            if let Some(offset) = chars[index + 1..].iter().position(|&c| c == '>') {
                index = index + 1 + offset + 1;
            } else {
                index += 1;
            }
            continue;
        }
        if (starts_with_ignore_case(&chars[index..], "http://")
            || starts_with_ignore_case(&chars[index..], "https://")
            || starts_with_ignore_case(&chars[index..], "www."))
            && (index == 0 || !chars[index - 1].is_alphanumeric())
        {
            while index < count && !chars[index].is_whitespace() {
                index += 1;
            }
            continue;
        }
        out.push(current);
        index += 1;
    }
    out
}

fn strip_markup(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        let current = chars[index];
        match current {
            '*' | '~' => {}
            '\\' if index + 1 < chars.len() && chars[index + 1].is_ascii_punctuation() => {
                out.push(chars[index + 1]);
                index += 1;
            }
            '_' => {
                // Keep underscores inside identifiers such as snake_case.
                let prev_word = index > 0 && chars[index - 1].is_alphanumeric();
                let next_word = index + 1 < chars.len() && chars[index + 1].is_alphanumeric();
                if prev_word && next_word {
                    out.push('_');
                }
            }
            '|' => out.push(' '),
            _ => out.push(current),
        }
        index += 1;
    }
    out
}

fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for character in text.chars() {
        if character == ' ' || character == '\t' {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(character);
    }
    out
}

fn is_rule_line(trimmed: &str) -> bool {
    let mut symbol = None;
    let mut count = 0usize;
    for character in trimmed.chars() {
        if character.is_whitespace() {
            continue;
        }
        match symbol {
            None if matches!(character, '-' | '*' | '_' | '=') => {
                symbol = Some(character);
                count += 1;
            }
            Some(existing) if existing == character => count += 1,
            _ => return false,
        }
    }
    symbol.is_some() && count >= 3
}

fn table_cells(trimmed: &str) -> Option<Vec<&str>> {
    let trimmed = trimmed.trim_matches('|');
    let cells: Vec<&str> = trimmed.split('|').map(str::trim).collect();
    if cells.len() < 2 {
        return None;
    }
    Some(cells)
}

fn is_table_separator(cells: &[&str]) -> bool {
    cells.iter().all(|cell| {
        !cell.is_empty()
            && cell
                .chars()
                .all(|character| matches!(character, '-' | ':' | ' '))
            && cell.contains('-')
    })
}

fn clean_spoken_inline(text: &str) -> String {
    let stripped = strip_markup(&strip_links_and_code(text));
    collapse_spaces(&stripped).trim().to_string()
}

fn strip_leading_markers(raw: &str) -> &str {
    let mut text = raw.trim();
    // Blockquotes and headings.
    loop {
        let before = text;
        text = text.trim_start_matches('>').trim_start();
        text = text.trim_start_matches('#').trim_start();
        if text == before {
            break;
        }
    }
    // Task list and bullet list markers.
    let lowered = text.to_ascii_lowercase();
    for prefix in ["- [ ] ", "- [x] ", "* [ ] ", "* [x] ", "[ ] ", "[x] "] {
        if lowered.starts_with(prefix) {
            text = &text[prefix.len()..];
            break;
        }
    }
    for prefix in ["- ", "* ", "+ ", "• ", "– ", "— "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest;
            break;
        }
    }
    text.trim()
}

fn sanitize_line(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return vec![String::new()];
    }
    if is_rule_line(trimmed) {
        return Vec::new();
    }
    if (trimmed.starts_with('|') || trimmed.matches('|').count() >= 2)
        && let Some(cells) = table_cells(trimmed)
    {
        if is_table_separator(&cells) {
            return Vec::new();
        }
        let spoken: Vec<String> = cells
            .iter()
            .map(|cell| clean_spoken_inline(cell))
            .filter(|cell| !cell.is_empty())
            .collect();
        if spoken.is_empty() {
            return Vec::new();
        }
        return vec![spoken.join(", ")];
    }
    let without_markers = strip_leading_markers(trimmed);
    let cleaned = clean_spoken_inline(without_markers);
    if cleaned.is_empty() {
        Vec::new()
    } else {
        vec![cleaned]
    }
}

/// Turn an assistant Markdown answer into plain text that is pleasant to hear:
/// fenced and inline code, link targets, bare URLs, HTML, tables and Markdown
/// syntax are skipped; list, quote and heading markers are removed. The result
/// is capped at [`MAX_SPEECH_CHARS`].
pub fn sanitize_for_speech(markdown: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut fence: Option<String> = None;
    for raw in markdown.lines() {
        let trimmed = raw.trim();
        let fence_marker = if trimmed.starts_with("```") {
            Some("```".to_string())
        } else if trimmed.starts_with("~~~") {
            Some("~~~".to_string())
        } else {
            None
        };
        if let Some(open) = fence.as_ref() {
            if fence_marker.as_deref() == Some(open.as_str()) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = fence_marker {
            fence = Some(open);
            continue;
        }
        lines.extend(sanitize_line(raw));
    }
    // Collapse runs of blank lines and trim the ends.
    let mut text = String::new();
    let mut blank_run = 0usize;
    for line in lines {
        if line.is_empty() {
            blank_run += 1;
            continue;
        }
        if !text.is_empty() {
            if blank_run > 0 {
                text.push_str("\n\n");
            } else {
                text.push('\n');
            }
        }
        blank_run = 0;
        text.push_str(&line);
    }
    truncate_chars(text.trim(), MAX_SPEECH_CHARS)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max).collect();
    if let Some(position) = cut.rfind(char::is_whitespace)
        && position > max / 2
    {
        cut.truncate(position);
    }
    cut.trim_end().to_string()
}

/// Append a transcript to an existing composer draft without auto-sending.
/// Separates with a single space unless the draft already ends in whitespace.
pub fn append_transcript(draft: &str, transcript: &str) -> String {
    let transcript = transcript.trim();
    if transcript.is_empty() {
        return draft.to_string();
    }
    if draft.is_empty() {
        return transcript.to_string();
    }
    if draft.chars().last().is_some_and(char::is_whitespace) {
        format!("{draft}{transcript}")
    } else {
        format!("{draft} {transcript}")
    }
}

// ---------------------------------------------------------------------------
// Audio encoding (pure)
// ---------------------------------------------------------------------------

/// Downmix interleaved samples to mono and linearly resample to 16 kHz, the
/// rate every OpenAI-compatible transcription endpoint accepts.
pub fn mono_16k(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<f32> {
    if channels == 0 || samples.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let channels = channels as usize;
    let frames = samples.len() / channels;
    if frames == 0 {
        return Vec::new();
    }
    let mono: Vec<f32> = (0..frames)
        .map(|frame| {
            let start = frame * channels;
            samples[start..start + channels].iter().sum::<f32>() / channels as f32
        })
        .collect();
    const TARGET_RATE: u32 = 16_000;
    if sample_rate == TARGET_RATE {
        return mono;
    }
    let out_len = ((frames as u64 * TARGET_RATE as u64) / sample_rate as u64).max(1) as usize;
    let ratio = sample_rate as f64 / TARGET_RATE as f64;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let position = index as f64 * ratio;
        let left = position.floor() as usize;
        let fraction = (position - left as f64) as f32;
        let a = mono.get(left).copied().unwrap_or(0.0);
        let b = mono.get(left + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * fraction);
    }
    out
}

/// Encode mono 16-bit PCM into a WAV file from interleaved float samples.
pub fn encode_wav(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<u8> {
    let mono = mono_16k(samples, sample_rate, channels);
    let data_len = (mono.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&32_000u32.to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in mono {
        let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// HTTP requests (OpenAI-compatible)
// ---------------------------------------------------------------------------

fn friendly_transport_error(error: &reqwest::Error, what: &str) -> String {
    if error.is_timeout() {
        format!("{what} timed out. Check the endpoint and your network, then try again.")
    } else if error.is_connect() {
        format!("Could not connect to the {what} endpoint. Check the base URL and your connection.")
    } else {
        format!("{what} request failed: {error}")
    }
}

fn api_error_message(status: u16, body: &str) -> String {
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
    let detail = parsed
        .as_ref()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| {
                    error
                        .get("message")
                        .and_then(|message| message.as_str())
                        .or_else(|| error.as_str())
                })
                .or_else(|| value.get("message").and_then(|message| message.as_str()))
        })
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let snippet: String = body.trim().chars().take(160).collect();
            if snippet.is_empty() {
                "no details were returned".to_string()
            } else {
                snippet
            }
        });
    format!("The service answered HTTP {status}: {detail}")
}

/// Parse a transcription response body from an OpenAI-compatible endpoint.
pub fn transcript_from_response(status: u16, body: &str) -> Result<String, String> {
    if !(200..300).contains(&status) {
        return Err(format!(
            "Speech-to-text failed. {}",
            api_error_message(status, body)
        ));
    }
    let value: serde_json::Value = serde_json::from_str(body).map_err(|_| {
        "The transcription service returned a response that was not valid JSON.".to_string()
    })?;
    let text = value
        .get("text")
        .and_then(|text| text.as_str())
        .map(str::trim)
        .unwrap_or_default();
    if text.is_empty() {
        return Err("The transcription service returned no text.".to_string());
    }
    Ok(text.to_string())
}

fn blocking_client(timeout_secs: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()
        .map_err(|error| format!("Could not prepare the HTTP client: {error}"))
}

/// Send audio to `{base}/audio/transcriptions` and return the transcript.
/// Blocking; call from a worker thread, never the UI thread.
pub fn transcribe_audio(
    config: &SttConfig,
    api_key: &str,
    audio: &[u8],
    upload_name: &str,
    mime: &str,
) -> Result<String, String> {
    let config = config.validate()?;
    let key = validate_api_key(api_key)?;
    if audio.is_empty() {
        return Err("The recording is empty. Record again and speak clearly.".to_string());
    }
    if audio.len() > MAX_AUDIO_BYTES {
        return Err(
            "The audio is larger than 25 MB. Record a shorter clip or choose a smaller file."
                .to_string(),
        );
    }
    let url = endpoint_url(&config.base_url, "audio/transcriptions")?;
    let client = blocking_client(120)?;
    let part = reqwest::blocking::multipart::Part::bytes(audio.to_vec())
        .file_name(upload_name.to_string())
        .mime_str(mime)
        .map_err(|error| format!("Could not prepare the audio upload: {error}"))?;
    let form = reqwest::blocking::multipart::Form::new()
        .text("model", config.model.clone())
        .part("file", part);
    let response = client
        .post(&url)
        .bearer_auth(key)
        .multipart(form)
        .send()
        .map_err(|error| friendly_transport_error(&error, "speech-to-text"))?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .map_err(|error| format!("Could not read the transcription response: {error}"))?;
    transcript_from_response(status, &body)
}

/// Request WAV speech audio from `{base}/audio/speech`. Blocking; call from a
/// worker thread.
pub fn synthesize_speech(config: &TtsConfig, api_key: &str, text: &str) -> Result<Vec<u8>, String> {
    let config = config.validate()?;
    let key = validate_api_key(api_key)?;
    let input = text.trim();
    if input.is_empty() {
        return Err("There is nothing to read aloud.".to_string());
    }
    let url = endpoint_url(&config.base_url, "audio/speech")?;
    let client = blocking_client(90)?;
    let body = serde_json::json!({
        "model": config.model,
        "input": input,
        "voice": config.voice,
        "response_format": "wav",
    });
    let response = client
        .post(&url)
        .bearer_auth(key)
        .json(&body)
        .send()
        .map_err(|error| friendly_transport_error(&error, "read-aloud"))?;
    let status = response.status().as_u16();
    let bytes = response
        .bytes()
        .map_err(|error| format!("Could not read the speech audio: {error}"))?;
    if !(200..300).contains(&status) {
        return Err(format!(
            "Read aloud failed. {}",
            api_error_message(status, &String::from_utf8_lossy(&bytes))
        ));
    }
    if bytes.is_empty() {
        return Err("The read-aloud service returned no audio.".to_string());
    }
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err("The read-aloud service returned more audio than expected.".to_string());
    }
    Ok(bytes.to_vec())
}

// ---------------------------------------------------------------------------
// System voice helpers (pure selection; spawning lives in the UI crate)
// ---------------------------------------------------------------------------

/// Pick the available Linux system speech command in preference order.
pub fn pick_linux_speech(available: &[String]) -> Option<&'static str> {
    ["espeak-ng", "espeak", "spd-say"]
        .into_iter()
        .find(|candidate| available.iter().any(|name| name == candidate))
}

/// Arguments for a Linux system speech command. `espeak` family reads a text
/// file with `-f`; `spd-say` takes the text as an argument and waits with `-w`.
pub fn linux_speech_args(program: &str, text_file: &Path, text: &str) -> Vec<String> {
    let file = text_file.to_string_lossy().to_string();
    match program {
        "espeak-ng" | "espeak" => vec!["-f".to_string(), file],
        "spd-say" => vec!["-w".to_string(), text.to_string()],
        _ => vec![file],
    }
}

/// Pick the available Linux WAV player in preference order.
pub fn pick_linux_player(available: &[String]) -> Option<&'static str> {
    ["paplay", "pw-play", "aplay"]
        .into_iter()
        .find(|candidate| available.iter().any(|name| name == candidate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn base_url_validation_normalizes_and_rejects_bad_input() {
        assert_eq!(
            validate_base_url("  https://api.openai.com/v1/  ").unwrap(),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            validate_base_url("http://127.0.0.1:8080/v1").unwrap(),
            "http://127.0.0.1:8080/v1"
        );
        assert!(validate_base_url("").is_err());
        assert!(validate_base_url("ftp://example.com/v1").is_err());
        assert!(validate_base_url("api.openai.com/v1").is_err());
        assert!(validate_base_url("https://user:pass@example.com/v1").is_err());
        assert!(validate_base_url("https://example.com/v1?x=1").is_err());
        assert!(validate_base_url("https://example.com/v1#frag").is_err());
        assert_eq!(
            endpoint_url("https://api.openai.com/v1/", "audio/speech").unwrap(),
            "https://api.openai.com/v1/audio/speech"
        );
        assert!(endpoint_url("https://api.openai.com/v1", "").is_err());
    }

    #[test]
    fn config_validation_trims_fields_and_reports_field_errors() {
        let stt = SttConfig {
            base_url: " https://api.openai.com/v1 ".into(),
            model: " whisper-1 ".into(),
        }
        .validate()
        .unwrap();
        assert_eq!(stt.base_url, "https://api.openai.com/v1");
        assert_eq!(stt.model, "whisper-1");
        assert!(
            SttConfig {
                base_url: "https://api.openai.com/v1".into(),
                model: " ".into(),
            }
            .validate()
            .is_err()
        );
        assert!(validate_model("whisper 1").is_err());
        assert!(validate_voice("").is_err());
        assert!(validate_voice("alloy").is_ok());
        assert_eq!(
            TtsConfig {
                base_url: "http://localhost:9000/v1".into(),
                model: "tts-1".into(),
                voice: "nova".into(),
            }
            .validate()
            .unwrap()
            .voice,
            "nova"
        );
    }

    #[test]
    fn audio_format_accepts_supported_extensions_only() {
        assert_eq!(
            audio_upload_format("C:\\recordings\\note.WAV").unwrap(),
            ("audio/wav", "audio.wav")
        );
        assert_eq!(
            audio_upload_format("clip.m4a").unwrap(),
            ("audio/mp4", "audio.m4a")
        );
        assert_eq!(
            audio_upload_format("clip.webm").unwrap(),
            ("audio/webm", "audio.webm")
        );
        assert_eq!(
            audio_upload_format("clip.MP3").unwrap(),
            ("audio/mpeg", "audio.mp3")
        );
        assert!(audio_upload_format("clip.txt").is_err());
        assert!(audio_upload_format("clip").is_err());
    }

    #[test]
    fn voice_options_keep_custom_saved_voice() {
        let default = voice_options("alloy");
        assert_eq!(default.len(), HTTP_VOICES.len());
        let custom = voice_options("my-voice");
        assert_eq!(custom.last().map(String::as_str), Some("my-voice"));
        assert!(custom.iter().any(|voice| voice == "alloy"));
        assert!(!voice_options("  ").iter().any(|voice| voice.is_empty()));
    }

    #[test]
    fn sanitizer_skips_code_links_and_markdown_syntax() {
        let source = "\
# Release notes

Here is **bold**, *italic*, `inline_code()` and a [docs link](https://example.com/docs).
Read https://example.com/bare and <https://example.com/auto> quietly.

```rust
fn secret() { println!(\"code is skipped\"); }
```

- first bullet with ~~strike~~
- second bullet with snake_case

> quoted advice

| Name | Value |
| ---- | ----- |
| alpha | 1 |

![diagram](https://example.com/diagram.png)

---
Use <b>html</b> sparingly.
";
        let spoken = sanitize_for_speech(source);
        assert!(spoken.contains("Release notes"));
        assert!(spoken.contains("Here is bold, italic, and a docs link."));
        assert!(!spoken.to_ascii_lowercase().contains("inline_code"));
        assert!(!spoken.contains("example.com"));
        assert!(!spoken.contains("secret()"));
        assert!(!spoken.contains("code is skipped"));
        assert!(spoken.contains("first bullet with strike"));
        assert!(spoken.contains("second bullet with snake_case"));
        assert!(spoken.contains("quoted advice"));
        assert!(spoken.contains("Name, Value"));
        assert!(spoken.contains("alpha, 1"));
        assert!(!spoken.contains("diagram"));
        assert!(!spoken.contains("**"));
        assert!(!spoken.contains('#'));
        assert!(!spoken.contains('|'));
        assert!(!spoken.contains('<'));
        assert!(spoken.contains("Use html sparingly."));
    }

    #[test]
    fn sanitizer_handles_empty_and_caps_long_text() {
        assert_eq!(sanitize_for_speech("   \n\n "), "");
        assert_eq!(sanitize_for_speech("```\nonly code\n```"), "");
        let long = "word ".repeat(2000);
        let spoken = sanitize_for_speech(&long);
        assert!(spoken.chars().count() <= MAX_SPEECH_CHARS);
        assert!(!spoken.is_empty());
        assert!(spoken.starts_with("word "));
    }

    #[test]
    fn append_transcript_keeps_draft_editable_and_separated() {
        assert_eq!(append_transcript("", "  hello  "), "hello");
        assert_eq!(append_transcript("hello", "world"), "hello world");
        assert_eq!(append_transcript("hello ", "world"), "hello world");
        assert_eq!(append_transcript("hello\n", "world"), "hello\nworld");
        assert_eq!(append_transcript("hello", "   "), "hello");
    }

    #[test]
    fn wav_encoding_writes_a_valid_16k_mono_header() {
        let samples: Vec<f32> = (0..48_000)
            .map(|index| (index as f32 / 48_000.0).sin())
            .collect();
        let wav = encode_wav(&samples, 48_000, 1);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u16::from_le_bytes([wav[20..22][0], wav[20..22][1]]), 1);
        assert_eq!(u16::from_le_bytes([wav[22..24][0], wav[22..24][1]]), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes([wav[32..34][0], wav[32..34][1]]), 2);
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(data_len, 16_000 * 2);
        assert_eq!(wav.len(), 44 + data_len);
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize,
            36 + data_len
        );
    }

    #[test]
    fn downmix_averages_channels_and_keeps_16k_input() {
        let stereo = [1.0, -1.0, 0.5, 0.5, 0.25, 0.75];
        let mono = mono_16k(&stereo, 16_000, 2);
        assert_eq!(mono, vec![0.0, 0.5, 0.5]);
        assert!(mono_16k(&[], 16_000, 1).is_empty());
        assert!(mono_16k(&[0.1, 0.2], 16_000, 0).is_empty());
        let resampled = mono_16k(&vec![1.0; 48_000], 48_000, 1);
        assert!((resampled.len() as i32 - 16_000).abs() <= 1);
        assert!(resampled.iter().all(|value| (value - 1.0).abs() < 0.01));
    }

    #[test]
    fn transcript_response_parsing_reports_service_errors() {
        assert_eq!(
            transcript_from_response(200, r#"{"text":"  hello there  "}"#).unwrap(),
            "hello there"
        );
        let empty = transcript_from_response(200, r#"{"text":"   "}"#).unwrap_err();
        assert!(empty.contains("no text"));
        let unauthorized = transcript_from_response(
            401,
            r#"{"error":{"message":"Incorrect API key provided","type":"invalid_request_error"}}"#,
        )
        .unwrap_err();
        assert!(unauthorized.contains("401"));
        assert!(unauthorized.contains("Incorrect API key provided"));
        assert!(transcript_from_response(200, "not json").is_err());
    }

    #[test]
    fn key_validation_and_keychain_round_trip() {
        assert!(validate_api_key("").is_err());
        assert!(validate_api_key("sk with space").is_err());
        assert_eq!(validate_api_key(" sk-test ").unwrap(), "sk-test");
        let store = rchamber_trust::MemoryStore::default();
        assert!(load_api_key(&store, VoiceKey::Stt).unwrap().is_none());
        store_api_key(&store, VoiceKey::Stt, "sk-stt").unwrap();
        store_api_key(&store, VoiceKey::Tts, "sk-tts").unwrap();
        assert_eq!(
            load_api_key(&store, VoiceKey::Stt).unwrap().as_deref(),
            Some("sk-stt")
        );
        assert_eq!(
            load_api_key(&store, VoiceKey::Tts).unwrap().as_deref(),
            Some("sk-tts")
        );
        assert!(delete_api_key(&store, VoiceKey::Stt).unwrap());
        assert!(load_api_key(&store, VoiceKey::Stt).unwrap().is_none());
        assert_eq!(STT_KEY_ACCOUNT, VoiceKey::Stt.account());
        assert_eq!(TTS_KEY_ACCOUNT, VoiceKey::Tts.account());
    }

    #[test]
    fn linux_command_selection_prefers_well_known_tools() {
        let all: Vec<String> = ["aplay", "espeak", "espeak-ng", "spd-say", "paplay"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(pick_linux_speech(&all), Some("espeak-ng"));
        assert_eq!(pick_linux_player(&all), Some("paplay"));
        let minimal: Vec<String> = ["spd-say", "aplay"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(pick_linux_speech(&minimal), Some("spd-say"));
        assert_eq!(pick_linux_player(&minimal), Some("aplay"));
        assert_eq!(pick_linux_speech(&[]), None);
        assert_eq!(pick_linux_player(&[]), None);
        let args = linux_speech_args("espeak-ng", Path::new("/tmp/a.txt"), "hello");
        assert_eq!(args, vec!["-f".to_string(), "/tmp/a.txt".to_string()]);
        let args = linux_speech_args("spd-say", Path::new("/tmp/a.txt"), "hello");
        assert_eq!(args, vec!["-w".to_string(), "hello".to_string()]);
    }

    #[test]
    fn windows_scripts_avoid_command_line_text_interpolation() {
        assert!(WIN_SYSTEM_SPEECH_SCRIPT.contains("System.Speech"));
        assert!(WIN_SYSTEM_SPEECH_SCRIPT.contains(WIN_SPEECH_TEXT_ENV));
        assert!(WIN_PLAY_WAV_SCRIPT.contains("SoundPlayer"));
        assert!(WIN_PLAY_WAV_SCRIPT.contains(WIN_SPEECH_WAV_ENV));
    }

    /// Minimal one-shot HTTP server for request-shape tests. Returns the raw
    /// request (headers + body) and writes the canned response.
    fn mock_server(
        status: &'static str,
        content_type: &'static str,
        body: Vec<u8>,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut raw = Vec::new();
            let mut buffer = [0u8; 4096];
            let mut header_end = None;
            let mut content_length = 0usize;
            loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                raw.extend_from_slice(&buffer[..read]);
                if header_end.is_none()
                    && let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    header_end = Some(position + 4);
                    let headers = String::from_utf8_lossy(&raw[..position]).to_ascii_lowercase();
                    for line in headers.lines() {
                        if let Some(value) = line.strip_prefix("content-length:") {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && raw.len() >= end + content_length
                {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
            String::from_utf8_lossy(&raw).to_string()
        });
        (format!("http://{}", address), handle)
    }

    #[test]
    fn transcription_request_is_multipart_with_bearer_key() {
        let (base, handle) = mock_server(
            "200 OK",
            "application/json",
            br#"{"text":"hello from the mock"}"#.to_vec(),
        );
        let config = SttConfig {
            base_url: format!("{base}/v1"),
            model: "whisper-1".into(),
        };
        let audio = b"RIFF-fake-wav".to_vec();
        let text =
            transcribe_audio(&config, "sk-test-secret", &audio, "audio.wav", "audio/wav").unwrap();
        assert_eq!(text, "hello from the mock");
        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /v1/audio/transcriptions "));
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer sk-test-secret"));
        assert!(lower.contains("multipart/form-data; boundary="));
        assert!(request.contains("name=\"model\""));
        assert!(request.contains("whisper-1"));
        assert!(request.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(lower.contains("content-type: audio/wav"));
        assert!(request.contains("RIFF-fake-wav"));
    }

    #[test]
    fn transcription_failure_surfaces_service_message_without_key() {
        let (base, handle) = mock_server(
            "401 Unauthorized",
            "application/json",
            br#"{"error":{"message":"Incorrect API key provided"}}"#.to_vec(),
        );
        let config = SttConfig {
            base_url: format!("{base}/v1"),
            model: "whisper-1".into(),
        };
        let error = transcribe_audio(
            &config,
            "sk-secret-value",
            b"data",
            "audio.wav",
            "audio/wav",
        )
        .unwrap_err();
        handle.join().unwrap();
        assert!(error.contains("401"));
        assert!(error.contains("Incorrect API key provided"));
        assert!(!error.contains("sk-secret-value"));
        assert!(transcribe_audio(&config, "sk-x", b"", "audio.wav", "audio/wav").is_err());
        assert!(
            transcribe_audio(
                &config,
                "sk-x",
                &vec![0u8; MAX_AUDIO_BYTES + 1],
                "audio.wav",
                "audio/wav"
            )
            .is_err()
        );
    }

    #[test]
    fn speech_request_posts_json_and_returns_audio() {
        let (base, handle) = mock_server("200 OK", "audio/wav", b"RIFF-WAV-BYTES".to_vec());
        let config = TtsConfig {
            base_url: format!("{base}/v1"),
            model: "gpt-4o-mini-tts".into(),
            voice: "nova".into(),
        };
        let audio = synthesize_speech(&config, "sk-tts-secret", "Hello there.").unwrap();
        assert_eq!(audio, b"RIFF-WAV-BYTES");
        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /v1/audio/speech "));
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer sk-tts-secret"));
        assert!(lower.contains("content-type: application/json"));
        let body = request.split("\r\n\r\n").nth(1).unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(json["model"], "gpt-4o-mini-tts");
        assert_eq!(json["voice"], "nova");
        assert_eq!(json["input"], "Hello there.");
        assert_eq!(json["response_format"], "wav");
    }

    #[test]
    fn speech_failure_and_empty_input_are_actionable() {
        assert!(
            synthesize_speech(
                &TtsConfig {
                    base_url: "https://api.openai.com/v1".into(),
                    model: "tts-1".into(),
                    voice: "alloy".into(),
                },
                "sk-x",
                "   "
            )
            .unwrap_err()
            .contains("nothing to read aloud")
        );
        let (base, handle) = mock_server(
            "400 Bad Request",
            "application/json",
            br#"{"error":{"message":"Voice not found"}}"#.to_vec(),
        );
        let error = synthesize_speech(
            &TtsConfig {
                base_url: format!("{base}/v1"),
                model: "tts-1".into(),
                voice: "missing".into(),
            },
            "sk-tts-secret",
            "Hello",
        )
        .unwrap_err();
        handle.join().unwrap();
        assert!(error.contains("Voice not found"));
        assert!(!error.contains("sk-tts-secret"));
    }
}
