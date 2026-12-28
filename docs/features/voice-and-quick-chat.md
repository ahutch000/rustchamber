# Feature: Quick Chat, drop-down shortcut, dictation and read-aloud

Shipped design for the Phase 4 appetite features. Read with [`../STANDARDS.md`](../STANDARDS.md).

## Outcome

- **Quick Chat** is a compact, resizable viewport (default 420×620) that shares the main
  window's `AppModel`, drafts, theme, and backend. It shows the tail of the active session,
  sends from its own composer to that session, switches sessions, toggles an always-on-top
  pin, opens the session in the main window, and closing it returns to the main window.
- **Drop-down shortcut (Quake style)** is an opt-in second global shortcut (Windows and
  macOS) that drops the main window from the top of the current display and hides it again
  on the next press, restoring the previous outer position and size. Linux binds
  `rchamber --quake` in the compositor instead.
- **Dictation** is opt-in. A microphone chip in the composer (plus a bindable shortcut and
  palette command) records from the system input device on Windows and macOS, sends the
  audio to an OpenAI-compatible `/audio/transcriptions` endpoint, and inserts the editable
  transcript into the composer draft. It never sends automatically. On Linux builds, or when
  no microphone is available, the same flow accepts an audio file (WAV, MP3, M4A, WebM, OGG,
  FLAC, up to 25 MB).
- **Read aloud** is opt-in and only starts from a message footer button, the palette's
  **Read last answer aloud** action, or the Settings test button. It uses the offline system voice (`System.Speech` on Windows,
  `say` on macOS, `espeak-ng`/`espeak`/`spd-say` on Linux when installed) or an
  OpenAI-compatible `/audio/speech` endpoint with a selectable voice. A floating bar with a
  Stop button and a bindable Stop reading aloud command cancel playback.
- API keys are stored only in the OS keychain through `rchamber-trust`; they never appear in
  settings, logs, audit records, or exports.

## Crate and file placement

| Location | Work |
| --- | --- |
| `crates/rchamber-app/src/voice.rs` | Pure config/URL/model/voice validation, keychain key helpers, request parsing, multipart/JSON request building, WAV encoding and downmix, transcript merge, spoken-text sanitizer, Linux command pickers, mock-HTTP tests. |
| `crates/rchamber-ui/src/voice_capture.rs` | Isolated microphone capture thread (cpal, compiled only on Windows and macOS so Linux builds need no audio system libraries), 16 kHz mono WAV on stop, timeouts, honest unavailable reason on other platforms. |
| `crates/rchamber-ui/src/voice.rs` | `VoiceRuntime` state machine, worker threads for HTTP, system speech/player child processes, temp-file cleanup, transcript delivery, speaking bar overlay, shutdown. |
| `crates/rchamber-ui/src/settings_voice.rs` | Settings → Voice & Speech page. |
| `crates/rchamber-ui/src/quick_chat.rs` | Immediate viewport, compact feed, composer, session switcher, pin toggle, pure feed/switcher helpers and tests. |
| `crates/rchamber-ui/src/composer.rs` | Dictation chip, status row, transcript insertion into the editable draft. |
| `crates/rchamber-ui/src/chat.rs` | Read aloud / Stop button on assistant message footers. |
| `crates/rchamber-ui/src/os_integration.rs` | Drop-down hotkey registration, geometry memory, `--quake` / `--quick-chat` request queues, tray Quick Chat and Switch Session entries. |
| `crates/rchamber-ui/src/settings_desktop.rs` | Drop-down shortcut card and Quick Chat window card. |
| `crates/rchamber-ui/src/persist.rs` | `quake_enabled`, `quake_hotkey`, `quick_chat_pinned`, `voice: VoiceSettings` (`TtsProvider::{System, Http}`). |
| `crates/rchamber/src/{args.rs, instance.rs, main.rs}` | `--quake` and `--quick-chat` flags, forwarded as `quake` / `quick-chat` instance requests. |

## Settings

`Settings.voice` defaults:

| Field | Default |
| --- | --- |
| `dictation_enabled` | `false` |
| `stt_base_url` | `https://api.openai.com/v1` |
| `stt_model` | `whisper-1` |
| `read_aloud_enabled` | `false` |
| `tts_provider` | `system` |
| `tts_base_url` | `https://api.openai.com/v1` |
| `tts_model` | `gpt-4o-mini-tts` |
| `tts_voice` | `alloy` |

`quake_enabled` defaults to `false`, `quake_hotkey` to `None`, `quick_chat_pinned` to `true`.
Keychain accounts are `voice.stt.api-key` and `voice.tts.api-key` in the shared RustChamber
service. Saving a key verifies read-back and clears the input field; the key is never shown
again.

Base URLs accept `http://` or `https://`, must have a host, and must not contain credentials,
query strings, or fragments. Trailing slashes are removed. Model and voice names are trimmed,
non-empty, and free of whitespace/control characters.

## Dictation flow

1. Clicking the composer **Dictate** chip (or the shortcut / palette command) checks that
   dictation is enabled, the STT config validates, and a key exists before recording.
2. On Windows/macOS the capture thread opens the default input device. Status moves
   `Idle → Recording`; the chip becomes **Stop** and a status row shows elapsed seconds. The
   recording stops automatically at 120 seconds. On Linux builds (and whenever cpal is not
   compiled) clicking Dictate explains that microphone capture is unavailable and opens the
   audio-file picker instead.
3. **Stop** joins the capture thread, encodes mono 16 kHz 16-bit PCM WAV, and starts a worker
   thread that reads the key from the keychain and posts multipart form data
   (`model`, `file`) to `{base}/audio/transcriptions` with `Authorization: Bearer`.
4. On success the trimmed transcript is appended to the composer draft for the composer where
   dictation started, separated by a space unless the draft ends in whitespace. The composer
   consumes it on the next pass and focuses the editor. If the user switched to another
   session meanwhile, the transcript is appended to that session's saved draft and a toast
   says so. Nothing is auto-sent.
5. Failures (missing key, invalid URL, no microphone, HTTP 401/400 with the service message,
   empty transcript, oversize file) land in `VoiceRuntime` as an error shown in the composer
   status row and Settings → Voice, plus an error toast. Errors are dismissible.

Audio is held only in memory between recording and upload; no recordings are written to disk
and nothing is logged.

## Read-aloud flow

1. Assistant message footers show a speaker button only when read aloud is enabled. Clicking
   it queues a speak request; while that message is playing the icon becomes Stop.
2. The answer's text parts are sanitized before speaking: fenced and inline code, link
   targets, bare URLs, HTML tags, images, tables, rules and Markdown markers are skipped or
   flattened; the result is capped at 4000 characters. Empty results produce an info toast.
3. **System voice** writes the sanitized text to a private temp file and starts the OS
   command without putting answer text on a command line: PowerShell `System.Speech` reading
   the file path from `RCHAMBER_TTS_TEXT` (Windows), `say -f` (macOS), or
   `espeak-ng`/`espeak -f` / `spd-say` (Linux, when found on `PATH`).
4. **HTTP endpoint** posts `{model, input, voice, response_format: "wav"}` to
   `{base}/audio/speech` with the keychain key on a worker thread, writes the returned WAV to a
   temp file, and plays it with PowerShell `SoundPlayer` (Windows), `afplay` (macOS), or
   `paplay`/`pw-play`/`aplay` (Linux, when found).
5. Stop (footer button, floating bar, Settings, palette, or shortcut) kills and waits on the
   child process and deletes every temp file. `VoiceRuntime::logic` reaps finished children
   and removes files; `shutdown` runs the same cleanup at exit.

## Quick Chat

- State lives in `RustChamber.quick_chat` (`open`, `session_menu`, `focus_composer`,
  `last_pin`) and is not persisted, so startup is unchanged when Quick Chat is closed.
- `quick_chat::show` runs inside `eframe::App::ui` and uses
  `Context::show_viewport_immediate` with `ViewportId::from_hash_of("rchamber-quick-chat")`,
  title `RustChamber Quick Chat`, app id `dev.rustchamber.RustChamber.QuickChat`, default
  420×620, minimum 340×420, resizable, and `WindowLevel::AlwaysOnTop` while pinned. Pin
  changes send `ViewportCommand::WindowLevel` to the live window.
- The header holds the session switcher (recent non-archived sessions, busy marker, selected
  state), a Working pill when the turn is running, the pin toggle, Open in main window, and
  Close. Close (header or window manager) hides the viewport by no longer calling
  `show_viewport_immediate` and sends `Visible(true)`, `Minimized(false)`, `Focus` to the
  root viewport.
- The feed renders the last 40 user/assistant text entries: user text in a bubble, assistant
  text through the native Markdown renderer, plus waiting-for-permission, error and Working
  rows. Tool calls, reasoning and notices stay in the main transcript.
- The composer edits the shared draft, sends with Enter (Shift+Enter inserts a newline) via
  `Action::Send` (`queue` while busy, `steer` otherwise), offers Stop via `Action::Interrupt`
  while busy, and shows Queue instead of Send while a turn is running.
- Entry points: tray menu **Quick Chat**, palette **Open Quick Chat**, keybinding
  **Open Quick Chat** (default Ctrl+Alt+Q), Settings → Desktop Integration **Open Quick
  Chat**, and `rchamber --quick-chat`. Tray **Switch Session** cycles the shared active
  session, which the compact window reflects immediately.

### Platform limits (honest)

- The viewport is an immediate eframe viewport tied to the main process and its event loop.
  It is not a separate process or window that survives the main app; while the main window is
  minimized or hidden in the tray, the compact window only updates when a parent pass runs.
- On Wayland the compositor may ignore always-on-top and remembers no window position; on
  Linux desktops generally, window managers differ in how they honour window levels.
- On Windows and macOS the viewport follows the OS window manager's always-on-top support.

## Drop-down (Quake-style) shortcut

- Opt-in: `quake_enabled` plus `quake_hotkey` (canonical chord validated with the summon
  rules). Validation rejects the chord used by the summon shortcut. Registration uses the
  same `global-hotkey` manager, with its own id so summon and drop-down events cannot be
  confused. Registration failures (another app owns the chord) appear in the card.
- Every pass while not dropped, the tick records the outer rectangle, inner size and monitor
  size from eframe's viewport info. Toggling down sends `OuterPosition` (top-centre of the
  estimated current monitor), `InnerSize` (previous size clamped to the monitor with a 16 px
  margin), `Visible(true)`, `Minimized(false)` and `Focus`. Toggling again while dropped
  sends `Visible(false)` and restores the saved outer position and inner size. If no monitor
  metrics are reported, the fallback is show + focus without repositioning.
- Monitor origin is estimated from the window's current outer rectangle by snapping its
  centre to monitor-sized cells: exact on single-monitor setups and equal-sized multi-monitor
  layouts; mixed-size layouts on secondary monitors may be approximate.
- Linux: `global-hotkey` is not compiled. Bind `rchamber --quake` in the compositor instead;
  the running instance consumes it through the single-instance bridge. `--quake` and
  `--quick-chat` also work at cold start on every platform.
- The palette action **Toggle drop-down window** toggles the same behaviour without a chord.

## Verification

- `rchamber-app` tests cover config/URL/model/voice validation, keychain round-trips with
  memory stores, audio formats, transcript response/error parsing, multipart and JSON
  requests against local mock HTTP servers (asserting bearer key, fields, and that the service
  error does not leak the key), WAV header/downmix/resample, transcript merging, sanitizer
  skipping code/links/Markdown, and Linux command pickers.
- `rchamber-ui` tests cover Quick Chat feed tail/filtering and session switcher ordering,
  drop-down chord validation/conflict, drop-down geometry including clamping and left/right
  monitors, and capture availability.
- `rchamber` tests cover `--quake` / `--quick-chat` parsing and the `quake` / `quick-chat`
  instance request frames and forwarding plan.
