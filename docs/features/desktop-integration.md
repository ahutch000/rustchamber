# Feature: Desktop integration

Shipped design for deep OS integration. Read with [`../STANDARDS.md`](../STANDARDS.md).

## Outcome

RustChamber behaves like a native desktop app on Windows, macOS, and Linux.

- A tray icon on Windows and macOS shows server connection, active session work, and pending permission requests from any session. Its menu opens RustChamber, starts a new session, and quits.
- Closing the window can hide it to the tray instead of exiting.
- A global summon shortcut (Windows and macOS) or `rchamber --summon` (Linux) shows and focuses the running window.
- An opt-in second global shortcut (or `rchamber --quake` on Linux) drops the window from the top of the current display and hides it again, restoring its previous geometry.
- A compact Quick Chat viewport (tray entry, palette, shortcut, or `rchamber --quick-chat`) shares the active session with the main window. Details and platform limits are in [`voice-and-quick-chat.md`](voice-and-quick-chat.md).
- Desktop notifications report finished background turns, permission requests from any session, and lost server connections. Permission alerts offer Allow once, Deny, and Open, and keep working while the window is minimized or hidden in the tray.
- `rchamber` accepts session and extension links, opens sessions by id, forwards work to the running instance, and can start extra windows as separate processes.
- Settings → Desktop Integration owns every toggle, shortcut, test button, and CLI hint.

## Crate and file placement

| Location | Work |
| --- | --- |
| `crates/rchamber/src/args.rs` | Pure CLI and link parser with tests. |
| `crates/rchamber/src/instance.rs` | Loopback single-instance listener, token, framed JSON, client, tests. |
| `crates/rchamber/src/main.rs` | Wires parsing, forwarding, primary listener, launch links, and workspace before `run_native`. |
| `crates/rchamber-app/src/state.rs` | Model-wide `pending_permissions` map and active-chat permission sync. |
| `crates/rchamber-ui/src/os_integration.rs` | Status presentation, notification policy and worker, tray and hotkey (Windows/macOS only), wake and summon queues, settings state. |
| `crates/rchamber-ui/src/app.rs` | `App::logic` hook: polls backend events, then runs one OS integration tick, visible or hidden. |
| `crates/rchamber-ui/src/settings_desktop.rs` | Desktop Integration settings page. |
| `packaging/windows/rchamber.nsi` | Registers and removes `rchamber://` under `HKCU\Software\Classes\rchamber`. |
| `packaging/macos/Info.plist` | Declares `rchamber` in `CFBundleURLTypes`. |
| `packaging/linux/dev.rustchamber.RustChamber.desktop` | `Exec=rchamber %U` and `MimeType=x-scheme-handler/rchamber;`. |

`notify-rust` is used on all platforms. `tray-icon` and `global-hotkey` are compiled only on Windows and macOS.

## Command line

```
rchamber [OPTIONS] [rchamber://...]
rchamber ext check <folder>
rchamber --version
rchamber --help
```

Options:

- `--open-session <id>`: open an OpenCode session id. Must start with `ses` and use letters, digits, `_`, or `-` so it round-trips as `rchamber://session/<id>`.
- `--workspace <folder>`: start with this project folder. Read by `RustChamber::new` when `RCHAMBER_WORKSPACE` is unset.
- `--summon`: show and focus the running window.
- `--new-instance`: start another window without contacting or joining the single-instance bridge.
- Positional `rchamber://...`: validated with `rchamber_ext::parse_session_link`, `parse_install_link`, or `parse_connect_link` (see [`platform-appetite.md`](platform-appetite.md) for the `rchamber://connect` format).
- `-V`, `--version`, `-h`, `--help`, `ext check <folder>` keep their previous behavior.

Invalid options, session ids, or links print a readable error and exit with code 2. The extension worker flag is still checked before parsing.

`RCHAMBER_CONFIG_DIR` overrides the directory for `instance.json` and the settings page's config-folder button. `RCHAMBER_NO_SINGLE_INSTANCE=1` and `RCHAMBER_SCREENSHOT` skip forwarding and listener registration.

## Single-instance bridge

The first GUI process binds `127.0.0.1:0` on a background thread and writes `instance.json` into the config directory with `{pid, port, token}` atomically and `0600` on Unix.

Later invocations read the file and send newline-terminated JSON frames: `{ "token": "...", "kind": "link" | "summon" | "focus" | "quick-chat" | "quake", "value": "..." }`.

Frame rules:

- Cap request frames at 8 KiB, responses at 1 KiB, link values at 2 KiB, and tokens at 128 characters.
- Tokens are 32 random bytes hex-encoded (OS RNG, with a hashed process-entropy fallback).
- Every request must carry a valid hex token; the server compares it in constant time and answers `{"ok":false,"error":"unauthorized"}` on mismatch.
- Unknown JSON fields, wrong `kind`, value on `summon`/`focus`, missing value on `link`, and links that fail `parse_install_link`/`parse_session_link`/`parse_connect_link` are rejected before anything is queued. Connect links can carry a token, so validation errors never echo the raw link.
- Reads have an 800 ms socket timeout and a 2 s overall deadline so a local client cannot pin the listener thread.

`link` enqueues through `os_integration::enqueue_link` and requests a wake. `summon` requests a summon with attention. `focus` requests a wake. A plain launch forwards `focus`; `--open-session` and links forward as `link`; `--summon` forwards `summon`; combinations send links first and then `summon`.

Stale, corrupt, unauthorized, or unreachable files are ignored and replaced by a fresh listener. Cleanup removes `instance.json` only when both pid and token still match the listener that wrote it.

`--workspace` with a reachable instance is refused with exit code 2 and a message to add `--new-instance`; silently dropping the folder would hide user intent.

## Window wake, summon, and tray actions

`os_integration::request_wake` and `request_summon` push viewport commands through the stored `egui::Context` (`Visible(true)`, `Minimized(false)`, `Focus`) and request a repaint. eframe 0.37 still applies externally queued viewport commands during a hidden-window logic pass, so a close-to-tray window comes back without a UI pass first. The queued wake flag is consumed by the next logic tick.

When the window is still unfocused after a summon, the next frame sends `RequestUserAttention(Informational)`.

Tray-icon and global-hotkey events are installed with `set_event_handler`, which forwards menu, tray double-click, and hotkey press events into the same wake path without needing a woken event loop proxy. `poll_receiver_events` drains the channel receivers as a fallback in the same places.

## Tray and menu bar (Windows and macOS)

The tray icon is built from the bundled app icon, resized to 32 px on Windows and 44 px on macOS, through `tray_icon::Icon::from_rgba`.

Menu:

- Open RustChamber
- New Session
- Connection status (disabled line)
- Active session status (disabled line): working, needs permission, idle, or no active session
- Quit RustChamber

Status lines, tooltip, and the macOS menu-bar title update only when the presentation changes. The title is `!` whenever any session has a pending permission, `•` while the active session is busy, and hidden otherwise. Titles and tooltips are sanitized to one line and capped.

Pending permissions are model-wide. With requests on the active session the status line reads `Needs permission — <active title>`, plus ` (+N other session)` when other sessions also wait. When only other sessions wait it reads `Needs permission — <waiting title> (another session)`, or `Needs permission (N sessions) — <title>` when several sessions wait. The tooltip always carries the connection line and the activity line together.

Creation runs on the main thread in `init` when `desktop_tray` is enabled, with one retry on the first frame in case the event loop was not ready. A failure is stored in `State` and shown on the settings page; the app keeps running.

Quit sets the close bypass, sends `ViewportCommand::Close`, and exits even when close-to-tray is enabled or the window is hidden.

## Close to tray

When `close_to_tray` is enabled, the tray icon exists, and Quit was not chosen, `close_requested` is answered with `CancelClose` and `Visible(false)`. Without an active tray icon the close button exits normally.

## Global summon shortcut (Windows and macOS)

`settings.summon_hotkey` holds a canonical chord such as `ctrl+alt+K`. `validate_summon_chord`:

- Accepts Ctrl/Control, Alt/Option, Shift, and Cmd/Super/Meta/Win in any order before one key.
- Accepts letters, digits, F1–F24, arrows, Space, Enter, Tab, Escape, Backspace, Delete, Insert, Home, End, Page Up/Down, Pause, Print Screen, Scroll/Num/Caps Lock, and Backquote.
- Requires at least one of Ctrl, Alt, or Cmd so the shortcut cannot block normal typing; Shift-only and bare keys are rejected.
- Rejects duplicate modifiers, misplaced modifiers, missing keys, and unknown keys.
- Rejects OS-reserved chords: on Windows all Win-key chords, Alt+Tab, Alt+F4, Alt+Esc, Ctrl+Esc, Ctrl+Alt+Delete; on macOS Cmd+Tab, Cmd+Space, Cmd+Q/H/M/W, Cmd+Option+Esc, Cmd+Shift+3/4/5.

Registration uses `GlobalHotKeyManager::register` with `HotKey::from_str`. Changing or clearing the setting unregisters the previous chord first. Validation or OS registration errors (for example, another app owns the chord) are stored in `State` and displayed on the Desktop Integration page. Pressing the chord shows, focuses, and requests attention.

Linux does not compile `global-hotkey`. The settings page explains that compositor shortcuts own global keys and shows `rchamber --summon` to bind there (GNOME, KDE, or the Wayland compositor config).

## Notifications

`notify-rust` runs behind a worker thread. Each notification is shown on its own short-lived thread so `wait_for_action` never blocks the worker or the UI.

Policy (pure, tested in `os_integration.rs`):

- The first snapshot is a baseline and never notifies.
- Pending permissions from any session (active or not) notify once per `(session, request id)` even while focused; resolving removes the key so a new request notifies again. Duplicate entries in one snapshot collapse to one alert.
- A background `busy: true -> false` transition for the same active session notifies when the connection is ready and the window is unfocused or minimized.
- The first transition to a failed connection notifies when the window is unfocused or minimized and does not repeat until the connection recovers.
- Finished-turn and connection-failure alerts share a 3 s throttle; permission alerts bypass it and reset it.
- Switching sessions never counts as a finished turn.
- Disabling `desktop_notifications` suppresses sends while still advancing policy state, so re-enabling does not replay requests that were already pending.
- Bodies contain only the sanitized, capped session title and fixed product text. Message content and previews are never used. Session titles come from `AppModel::session_title`, which checks the active chat and then the session list.
- Evaluation is a state diff and idempotent: repeating the same snapshot (for example during an extra egui pass) emits nothing.

Pending permission model:

- `AppModel::pending_permissions` is a `BTreeMap<request_id, PendingPermission>` holding session id, request id, action, resources, save patterns, title/message, timestamp, and the wire request.
- `LiveEvent::PermissionAsked` upserts for any session and replaces duplicates in place without changing `asked_at`.
- `BackendEvent::Permissions` replaces only that session's entries (authoritative snapshot when a session is activated).
- `LiveEvent::PermissionReplied` removes by request id (empty session id resolves by id alone; a mismatched session id is ignored). Our own `Action::ReplyPermission` success emits this event, as does a reply from any other client.
- `BackendEvent::WorkspaceChanged`, `SessionRemoved`, `LiveEvent::SessionDeleted`, and a new or lost connection (`Connecting`, `Failed`, `Disconnected`) clear the map. A transient SSE `Reconnecting` keeps it.
- The active `Chat.pending` and `Chat.awaiting_permission` fields are derived from the map by `sync_active_permissions` after every change and after `SessionActivated`; UI cards and status labels keep reading the chat fields, so nothing is double-counted.

Actions:

- Turn finished / connection lost: `Open` plus default click. Open summons the window; session alerts also enqueue `rchamber://session/<id>`.
- Permission requested: `Allow once`, `Deny`, `Open` plus default click. The worker reports the action through a queue; the next logic tick (visible or hidden) accepts only `once` or `reject`, looks up the request id in `AppModel::pending_permissions`, requires the stored session id to match, and sends `Action::ReplyPermission` for that session. Nothing sends `always` from a notification. Stale, forged, or already resolved requests are dropped. Open enqueues `rchamber://session/<id>` for the waiting session (opening it when the window is shown) and summons the window.

Limitations:

- Pending permissions are tracked from live `permission.asked` / `permission.replied` events for sessions in tracked projects, plus the authoritative snapshot loaded when a session is activated. A permission that was already pending on an inactive session before the SSE stream connected is not backfilled until that session is opened; it then populates the map through `BackendEvent::Permissions`.
- On Windows, toasts use notify-rust's default host app id; showing them under RustChamber's own name requires the installer to register an AppUserModelID for the Start Menu shortcut.
- On macOS, notify-rust uses the deprecated `NSUserNotificationCenter` path; `wait_for_action` relies on the main run loop, so action callbacks may not arrive reliably. Notifications still appear.
- On Linux, a notification daemon must be running and support the freedesktop `org.freedesktop.Notifications` interface; action buttons depend on the daemon.

## Settings → Desktop Integration

`crates/rchamber-ui/src/settings_desktop.rs` shows cards for:

- Tray toggle with active/error status, plus close-to-tray (disabled without a tray or on Linux).
- Summon shortcut field, Save, Clear, validation errors, and live registration status; Linux shows the compositor fallback.
- Notifications toggle, test button, last error, and the any-session scope of permission actions, which keep working while minimized or hidden in the tray.
- URL scheme status by platform, a copyable `rchamber://session/<id>` example (real active session when available), and supported link shapes.
- CLI hints for `--open-session`, `--summon`, `--new-instance`, `--workspace`, and positional links, plus an honest multi-window note.
- Config folder button and path.

All edits call `app.settings.save()`. Tray, hotkey, and notification changes apply automatically from the per-pass tick in `os_integration::logic`; the page reads live state from `app.os` and `last_notification_error`.

## Multi-window behavior

`--new-instance` starts a normal GUI process without forwarding or writing `instance.json`. That window:

- Keeps its own backend connection, catalogs, caches, and notification queue.
- Creates its own tray icon if enabled.
- Cannot register a summon chord already held by the first process; the failure appears in its settings page.
- Receives no links, `--summon`, or `--open-session` while the first instance owns `instance.json`.
- Removes nothing on exit unless its pid and token own `instance.json`.

Memory and background network use scale with the number of processes.

## URL scheme registration

- Windows: NSIS writes `HKCU\Software\Classes\rchamber` (`URL:rchamber Protocol`, `URL Protocol`, `DefaultIcon`, and `shell\open\command` = `"$INSTDIR\rchamber.exe" "%1"`) and deletes the key on uninstall. Portable builds are not registered; links can be passed on the command line.
- macOS: `Info.plist` declares `CFBundleURLTypes` scheme `rchamber`. A URL passed as a launch argument (`open -a RustChamber --args rchamber://session/<id>`) is parsed by `args.rs` on a cold start. macOS delivers clicks on links while the app is already running as Apple Events; winit 0.30 does not surface those events, so a running instance does not receive them. Use `rchamber --open-session <id>` there.
- Linux: the desktop entry uses `Exec=rchamber %U` and `MimeType=x-scheme-handler/rchamber;`. The nFPM post-install and post-remove scripts run `update-desktop-database` when present; `install.sh` refreshes it after install and uninstall. Flatpak installs the same desktop file.

## Background ticking and eframe 0.37

eframe 0.37 calls `App::logic(&mut self, ctx: &egui::Context, frame: &mut Frame)` once before every `App::ui` pass, and runs it on its own while the window is hidden or minimized whenever a repaint is requested (for a viewport it considers not visible, such as minimized or occluded, eframe skips `App::ui` and runs `update_logic_only`). All background-critical work lives in `logic`, so it does not depend on whether a UI pass runs.

`RustChamber::logic` calls `poll_events(ctx)` and then `os_integration::logic(ctx, self)`, so backend events are applied to the model before exactly one OS integration tick per pass. `ui` no longer polls events or calls `os_integration::frame`; `frame` remains as an alias for `logic`. Because `NotificationPolicy` is a state diff and evaluates idempotently, the rare multi-pass egui repaint cannot double-notify or re-apply queued actions.

Hidden/minimized wake path, verified in the eframe 0.37 source:

- `egui::Context::request_repaint` (used by the backend wake closure installed in `RustChamber::new`) routes through eframe's repaint proxy to `UserEvent::RequestRepaint`.
- `WinitAppWrapper::user_event` schedules `EventResult::RepaintAt`; for invisible or minimized windows the time is pushed at least `INVISIBLE_WINDOW_REPAINT_INTERVAL` (100 ms) into the future, so bursts coalesce and idle hidden windows do not spin.
- `WinitAppWrapper::check_redraw_requests` runs invisible windows with `run_ui_and_paint(..., PassMode::Full)`. In `glow_integration`/`wgpu_integration`, when the viewport reports not visible (minimized or occluded), `show_ui` is false and the integration calls `update_logic_only` → `egui_ctx.run_logic(..., app.logic)`; queued viewport commands are still processed. Either way the pass starts with `app.logic`, so the event poll and OS integration tick run once per pass.
- With the window minimized, `ctx.input` inside the logic-only pass still exposes fresh viewport info (`focused = false`, `minimized = true`), so the notification policy sees the window as background and fires finished-turn and connection alerts.

Idle hidden windows request no repaints and stay asleep; no periodic polling timer is used. `close_to_tray` uses the pure `should_cancel_close` helper so a real Quit bypasses interception even while hidden.
