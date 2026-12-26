# Changelog

## 0.3.5 - 2026-12-26

- **Signed extension registry:** Settings → Extensions now includes a searchable store of
  capability-scoped Lua packages at `rustchamber.dev/extensions/`. The app pins the registry
  Ed25519 key and verifies the detached index signature, every entry signature and the
  archive SHA-256 before installing. Installed store packages check for updates and update
  in place, returning to Needs approval when a new version asks for more capabilities.
- **Folder extension hot reload:** saving an active folder extension reloads its worker
  after two stable scans, with a toast and a refreshed panel.
- **Linux and Windows polish:** Windows paths from canonicalization no longer leak `\\?\`
  verbatim prefixes into projects, OpenCode directories or the UI; "Show in folder" selects
  the item in Explorer; Run buttons keep embedded quotes in `cmd.exe`; SSH `-F` tilde paths
  expand on Windows; Windows release CLI output attaches to the parent console; `writable`
  rejects lexical `../` traversal; platform-independent path tests and `~/` home display.

## 0.3.4 - 2026-12-23

- Publisher metadata now uses `lipecode` as author, maintainer, copyright holder and
  Windows publisher, while the Windows installer keeps `RustChamber` as its company name.

## 0.3.3 - 2026-12-23

- On Windows, child processes such as the managed OpenCode server, git, SSH, extension
  commands, and shell snippets now start with `CREATE_NO_WINDOW`, so they no longer open
  or flash console windows while the app uses the GUI subsystem.

## 0.3.2 - 2026-12-23

- Windows release builds use the GUI subsystem, so launching RustChamber from the installer
  or a shortcut no longer opens a console window. `--version` and `rchamber ext check`
  still attach to the parent console and print their output.

## 0.3.1 - 2026-12-22

- Chat keeps multi-line user bubbles stacked, clips content below the app header, and
  no longer rewinds the layout cursor when placing table cells.
- The changes panel restores its empty-state surface and compact layout, and diff counters
  reserve their space while stale queue drags clear.
- A single terminal tab uses the standard panel header, and the terminal header accent
  divider is back.
- The right panel divider paints above surface content.
- Panel resizing is immediate without motion lag, and motion state snaps while resizing to
  prevent release flicker.
- The release workflow builds and publishes the Windows x64 installer and portable zip
  alongside the macOS and Linux packages.

## 0.3.0 - 2026-12-21

- Windows x64 builds are published as an installer and a portable zip alongside the macOS
  and Linux packages.
- Saved server connections: Settings → General lists the managed local server, saved HTTP
  endpoints, and SSH hosts on one page. SSH runs `opencode serve` on the remote host and
  tunnels it through one loopback connection, with the password passed over stdin,
  dangerous SSH options rejected, and failures classified with a next step.
- Endpoint passwords live in `connections.json` with private file permissions; SSH entries
  store no secret. The legacy settings endpoint and password migrate once into the first
  saved connection.
- Projects imported from a saved server remember where they live and show the server as a
  badge in project lists. Add project lists every saved server by name.
- OpenCode 2's lazily loaded catalog is polled until models and providers arrive, and
  refreshes when `provider.updated` or `model.updated` events arrive, so the composer no
  longer opens without models.
- Windows discovers `opencode.cmd`/`.bat` shims and `USERPROFILE` installs in npm and
  OpenChamber resource folders, without changing the macOS or Linux search order.
- Idle motion stops requesting repaints once settled. Settings and the command palette keep
  their state across idle gaps and slow frames instead of resetting or staying invisible,
  and the git surface refreshes on explicit reopen.

## 0.2.11 - 2026-11-26

- The workbench is denser and calmer: tighter rails, list rows and panel chrome leave more
  room for the conversation.
- X11 keeps 96 DPI when a monitor reports a bogus physical size, so the window no longer
  renders at the wrong scale on those setups.
- Extensions run in their own process instead of a thread in the app: a runaway call is
  killed without touching the window, and reloading replaces the process.
- Host calls for HTTP, commands and the filesystem now run off the backend loop, so a slow
  extension request no longer stalls sessions, prompts and the rest of the app.
- A host call no longer counts against the extension's 5 second limit, so a 20 second HTTP
  request cannot poison an otherwise successful call.
- Settings → Extensions has a per-extension log viewer fed by `host.log` and stderr, plus a
  failed-call counter with a Clear action.
- `host.log` accepts `{level, message}` to tag a line as debug, info, warn or error.
- Dividers are a full 1px instead of a half-point hairline, and every theme now gets a
  border at 1.4:1 against its background, so panels and table rows no longer vanish.
- The right and bottom panels draw their divider inside their own edge, so the line is
  there when the panel opens instead of only after a resize.
- The Add project footer gives both buttons the same height and an 8-point gap instead of
  gluing a smaller "Open in Finder" to the primary action.
- The right and bottom panels can be dragged by their divider itself: the resize target is
  centered on the line instead of sitting 4 points inside the panel.
- Ghost, outline and subtle buttons share the primary button's height, so actions that sit
  side by side no longer come in two different sizes.

## 0.2.10 - 2026-11-09

- Messages refresh again after a session moves between directories: the wrapped `previous`
  location sent by OpenCode 2 in `location-switched` messages no longer fails decoding.
- Extension panels open at the width their content needs, never below the 320-point minimum,
  keep a width dragged per extension, and reflow widget rows instead of clipping them.

## 0.2.9 - 2026-11-09

- Native extensions: a folder with `rchamber.json` and Lua adds panels, status sections,
  `@` mentions, slash commands, message actions, tool renderers and chat blocks. Install by
  folder, zip or https archive, review one capability list, and disable without losing data.
- `/new-extension` teaches the agent the native API and ends with an install link that opens
  the approval sheet. `rchamber ext check <folder>` validates a package from the terminal.
- Native `openui-lang` blocks in chat: tables, charts, stats, progress, steps, choices,
  inputs, sliders and buttons draw with the app's own theme.
- Shell code blocks in a finished reply have a Run button and show their output in place.
- Native read-only file viewers for SQLite, Parquet, ZIP, Jupyter, XLSX/ODS, DOCX and PPTX;
  CSV exports to Excel.
- Settings → Shortcuts is searchable and every listed command can be rebound or cleared.
- Chat text size is independent from the interface scale.
- Session totals aggregate every assistant message, next to the existing turn stats.
- New Patina light and dark themes.
- Session ids in a message open the session; Shift+Enter continues a numbered list; a
  message can be quoted with “Looks good” in one click.
- Extension tool calls show their declared title, icon and table/code output.
- Extension panels open automatically after approval, use the puzzle-piece icon, and share
  the close and maximize controls of every other panel. Invalid panel trees show a readable
  error instead of a loading spinner, and JSON nulls from the host reach Lua as nil.

## 0.2.8

- Prefer the OpenCode 2 CLI over an older OpenCode 1 installation. OpenCode 2 is required by the current API; a version 1 binary now produces a clear error instead of an HTTP 400.
- The Flatpak wrapper also prefers the OpenCode 2 binary bundled with a compatible desktop app when present.

## 0.2.7

- Added a Flatpak manifest for Flathub. The sandbox runs the host `opencode`,
  `git`, shell, and file opener through `flatpak-spawn`, so projects, credentials,
  and the user's toolchain keep working.
- The `System` theme now reads the desktop color scheme from the XDG portal on
  Linux, fixing light mode on Plasma and GNOME when the desktop is dark.
- Flatpak installs no longer check for GitHub updates; they show the
  `flatpak update` command instead.
- Snippets are also loaded from the host's `~/.config/opencode/snippets` inside a
  Flatpak sandbox, and the terminal uses the host login shell.
- Linux packages are now built inside a pinned Ubuntu 20.04 container, so the
  published binary only needs glibc 2.31. It runs on Ubuntu 20.04+ (and 22.04/24.04),
  Debian 11+, Fedora 32+, RHEL 9, openSUSE Leap and current Arch, instead of
  only distributions as new as the GitHub runner.
- Native packages are published next to the tarball: `.deb` (Debian/Ubuntu),
  `.rpm` (Fedora/RHEL/openSUSE) and `.pkg.tar.zst` (Arch), with the desktop
  entry, icons and runtime dependencies declared.
- The tarball installer now checks X11/Wayland/OpenGL libraries and prints the
  exact install command for the detected distribution, supports `--uninstall`,
  and refreshes the KDE menu cache.
- The OpenCode CLI is also discovered in `~/.local/bin`, `~/.bun/bin`,
  `/opt/opencode/bin` and other common locations, which fixes launches from the
  application menu where `PATH` is shorter than in a terminal.
- HEIC conversion through `ffmpeg` now passes `-i`, and the terminal falls back
  to `/bin/sh` when `/bin/bash` is not installed.

## 0.2.6-beta

- Linux is now a published target: the release workflow builds a portable
  `RustChamber-<version>-linux-x86_64.tar.gz` with the desktop entry, hicolor icons,
  AppStream metadata, and an `install.sh` that installs to `~/.local` without sudo.
- In-app updates work on Linux for standalone installs: the new executable is verified by
  running `--version`, staged, and swapped in on restart. AppImage and system-directory
  installs open the release page instead of trying to overwrite read-only files.
- Update checks now select the asset for the running platform instead of always looking for
  the macOS ZIP, and the release-feed fallback knows about Linux builds.
- Project and file-manager labels follow the platform, and the project app menu no longer
  lists macOS-only applications on Linux.
- HEIC attachments fall back to ImageMagick, `heif-convert`, or `ffmpeg` when `sips` is not
  available.
- Newer OpenCode servers are detected through `/global/health` when `/api/info` is absent,
  and the managed server receives both the legacy and current password variables.
- The binary accepts `--version`/`-V` and prints the packaged version.

## 0.2.5-beta

- A fresh install starts with no projects. Add a project by folder, clone a repository, or
  import one from OpenCode; only sessions created after that are loaded.
- New sessions open a centered composer with a project/Chat selector and per-project drafts.
- Sessions stay in "In progress" after a turn ends until you mark them done. Running rows
  show a slow spinner and an elapsed counter, and hovering reveals mark-done, archive, and
  shift-to-delete actions.
- The composer shield switches the session between ask-always and allow-all permissions.
- Session tabs were replaced by the session title and project subtitle in the header, with a
  full session action menu.
- Fixed switching a model to the default effort, which sent `variant: null` and failed with
  HTTP 400.
- Added pointer cursors to menu rows, settings navigation, palette entries, and other
  buttons that were missing them.
- Security: settings, workspace and draft files are written atomically with private
  permissions; project reveals use Finder reveal instead of launching app bundles; clone
  URLs reject HTTP and embedded credentials; git output is bounded.

## 0.2.4-beta

- The update button now also shows the current percentage while downloading or installing.

## 0.2.3-beta

- Homebrew updates now download the DMG with a real percentage and progress bar, then install from the Homebrew cache.
- The update dialog shows the current step (Updating Homebrew, Downloading, Installing) and the percentage.

## 0.2.2-beta

- The update check now falls back to the GitHub releases Atom feed when the API is rate-limited, so the sidebar arrow still appears.
- Every check writes its result to `~/Library/Caches/rustchamber/updates/update.log`.

## 0.2.1-beta

- The Dock now shows the RustChamber icon. eframe was replacing the bundle icon with its default icon at launch.

## 0.2.0-beta

- In-app updates: RustChamber checks GitHub Releases at launch and every hour, shows a
  blue download arrow in the sidebar, opens the release notes, downloads in the background,
  and installs on restart.
- Homebrew installs update through `brew upgrade --cask rustchamber`; DMG installs replace
  the app bundle in place and reopen the new version.

## 0.1.0-beta

First beta release. The alpha and beta share the same feature set; this version marks the
first build we consider ready for daily use.

- The settings window now paints above the composer, so the input no longer covers the dialog.
- README screenshots refreshed in the RustChamber light theme, with a new git panel shot.

## 0.0.2-alpha

- The settings window now paints above the composer, so the input no longer covers the dialog.
- README screenshots refreshed in the RustChamber light theme, with a new git panel shot.

## 0.0.1-alpha

First public alpha build.

- Native egui desktop client for OpenCode over HTTP and SSE.
- Managed `opencode serve` lifecycle with automatic port, password, and reconnect.
- Streaming chat with reasoning, tool cards, permission prompts, and queued prompts.
- Session list, search, create, rename, archive, and delete.
- Model, effort, and agent pickers.
- Composer with file, folder, snippet, skill, and command mentions.
- Attachments with HEIC conversion and Office/ODF text extraction.
- Files panel with tree browsing, editor, save, and large-file guard.
- Session diff and native git panel with stage, commit, branch, log, push, and pull.
- PTY terminal with tabs and a VT emulator.
- Theme engine with light and dark pairs, bundled fonts, density, and typography controls.
- Command palette, keyboard shortcuts, and a settings window.
