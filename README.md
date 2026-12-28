<p align="center">
  <img src="packaging/macos/AppIcon.png" width="88" alt="RustChamber icon">
</p>

# RustChamber

A native desktop workspace for [OpenCode](https://opencode.ai), written in Rust with
`egui`. There is no webview, no Electron, and no JavaScript runtime.

RustChamber talks to the OpenCode server directly over HTTP and Server-Sent Events. Chat,
terminal, files, changes, and git live in the same window, with a keyboard-first interface
built for long sessions. Projects are explicit: a fresh install starts empty, and only the
projects and sessions you create from RustChamber are shown.

[rustchamber.dev](https://rustchamber.dev) — download, support, and roadmap.

![RustChamber home screen](docs/screenshots/home.png)

## Install

### Homebrew

```bash
brew install --cask rustchamber/tap/rustchamber
```

The cask installs the universal build and clears the macOS quarantine flag, so the app
opens without the "Apple could not verify" dialog. If you already installed RustChamber
from the DMG, adopt it once with
`brew install --cask --adopt rustchamber/tap/rustchamber`. Upgrade with
`brew upgrade --cask rustchamber`; remove settings as well with
`brew uninstall --zap --cask rustchamber`.

### Direct download

macOS builds are published on the [Releases](https://github.com/rustchamber/rustchamber/releases)
page as a universal disk image for Apple Silicon and Intel.

1. Download `RustChamber-<version>-macos-universal.dmg`.
2. Open the image and drag RustChamber to Applications.
3. Install the [OpenCode CLI](https://opencode.ai/docs) and make sure `opencode` is on your
   `PATH`.

Builds are ad-hoc signed unless Apple Developer credentials are configured. A direct
download is quarantined by macOS, so the first launch is blocked; open System Settings →
Privacy & Security and choose **Open Anyway**. If the app is reported as damaged, clear the
quarantine flag:

```bash
xattr -dr com.apple.quarantine /Applications/RustChamber.app
```

### Linux

Linux x86_64 builds are published on the same [Releases](https://github.com/rustchamber/rustchamber/releases)
page. The portable build needs glibc 2.31 or newer, which covers Ubuntu 20.04+, Debian 11+,
Fedora 32+, RHEL 9+, openSUSE Leap 15.3+, and current Arch Linux. Pick the package for your
distribution:

```bash
# Debian / Ubuntu / Linux Mint / Pop!_OS
sudo apt install ./RustChamber-*-linux-x86_64.deb

# Fedora / RHEL / Rocky / AlmaLinux
sudo dnf install ./RustChamber-*-linux-x86_64.rpm

# openSUSE
sudo zypper install ./RustChamber-*-linux-x86_64.rpm

# Arch / Manjaro / EndeavourOS
sudo pacman -U ./RustChamber-*-linux-x86_64.pkg.tar.zst
```

The native packages install `/usr/bin/rchamber`, the desktop entry, the hicolor icons, and
the AppStream metadata, and declare the X11/Wayland/OpenGL dependencies so the package
manager pulls them in. Updates for these installs go through the package manager; the
in-app updater opens the release page instead of replacing a system file.

The tarball remains available for other distributions and for installs without root:

1. Download `RustChamber-<version>-linux-x86_64.tar.gz`.
2. Extract it and run `./install.sh`. It installs to `~/.local` and needs no sudo.
   Running `./rchamber` from the extracted folder works too. Set `PREFIX=/usr/local` to
   install somewhere else, and pass `--uninstall` to remove it.
3. Install the [OpenCode CLI](https://opencode.ai/docs). RustChamber requires OpenCode 2.x
   and looks for `opencode` in `PATH`, `~/.opencode/bin`, `~/.local/bin`, a compatible
   desktop app's bundled CLI, and other common locations. If you have both OpenCode 1 and 2 installed,
   set `RCHAMBER_OPENCODE_BIN` to the 2.x binary.

The tarball includes the desktop entry, hicolor icons, AppStream metadata, and
`check-deps.sh`, which prints the exact install command for the detected distribution when
an X11, Wayland, OpenGL, or fontconfig library is missing. Opening files and links needs
`xdg-open` from `xdg-utils`; the native packages install it automatically.

### Windows

Windows x64 builds are published on the same [Releases](https://github.com/rustchamber/rustchamber/releases)
page.

1. Download `RustChamber-<version>-windows-x64.exe` and run the installer. It installs per
   user to `%LOCALAPPDATA%\Programs\RustChamber`, adds Start Menu shortcuts and needs no
   administrator rights.
2. Or download `RustChamber-<version>-windows-x86_64.zip` and run `rchamber.exe` from the
   extracted folder without installing.
3. Install the [OpenCode CLI](https://opencode.ai/docs) and make sure `opencode` is on your
   `PATH`. RustChamber also looks for `opencode.cmd`/`.bat` shims and npm, Scoop, and
   OpenChamber installs under `%USERPROFILE%` and `%APPDATA%`.

Windows builds are not code-signed, so SmartScreen may warn on first launch; choose
**More info → Run anyway**.

### Flatpak (Flathub)

The Flatpak manifest lives in `packaging/flatpak/` and is prepared for Flathub. Once the
app is published there:

```bash
flatpak install flathub dev.rustchamber.RustChamber
```

The Flatpak runs on the Freedesktop runtime and works on Plasma and GTK desktops. It uses
the host's `opencode`, `git`, login shell, and file opener through `flatpak-spawn`, so
projects, credentials, and the user's toolchain remain available. Updates go through
Flathub (`flatpak update dev.rustchamber.RustChamber`); the in-app updater is disabled for
Flatpak installs. See [`docs/flatpak.md`](docs/flatpak.md) for the local build and the
Flathub submission steps.

### Updates

RustChamber checks the latest GitHub release a few seconds after launch and every hour
after that. When a newer version exists, a blue download arrow appears at the bottom of the
sidebar. It opens the release notes, downloads the update in the background while you keep
working, and offers **Restart to update** when the download finishes.

The update path follows how RustChamber was installed. A Homebrew install runs
`brew upgrade --cask rustchamber`; a DMG install replaces the app bundle in place and
reopens the new version. On Linux, a standalone install downloads the new tarball, verifies
the binary inside it, replaces the executable on restart, and reopens the app. If the app
runs from a mounted disk image, an AppImage, a system package install (`/usr/bin`), or a
folder it cannot write to, the dialog links to the release instead; package installs are
updated by the distribution package manager.

Windows builds check for updates and open the release page instead of installing.

## Build from source

Requirements: Rust 1.95+, a C toolchain, and the `opencode` CLI.

```bash
git clone https://github.com/rustchamber/rustchamber.git
cd rustchamber
cargo run -p rchamber --release
```

On Debian or Ubuntu:

```bash
sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libdbus-1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libgl1-mesa-dev libegl1-mesa-dev libfontconfig1-dev libwayland-dev \
  libx11-dev libxcursor-dev libxrandr-dev libxi-dev
```

On Fedora:

```bash
sudo dnf install gcc gcc-c++ make pkgconf-pkg-config libxkbcommon-devel \
  libxkbcommon-x11-devel dbus-devel libxcb-devel mesa-libGL-devel \
  mesa-libEGL-devel fontconfig-devel wayland-devel libX11-devel \
  libXcursor-devel libXrandr-devel libXi-devel
```

On Arch Linux:

```bash
sudo pacman -S base-devel pkgconf libxkbcommon libxkbcommon-x11 dbus libxcb \
  mesa libglvnd fontconfig wayland libx11 libxcursor libxrandr libxi
```

On openSUSE:

```bash
sudo zypper install gcc gcc-c++ make pkg-config libxkbcommon-devel \
  libxkbcommon-x11-devel dbus-1-devel libxcb-devel Mesa-libGL-devel \
  Mesa-libEGL-devel fontconfig-devel wayland-devel libX11-devel \
  libXcursor-devel libXrandr-devel libXi-devel
```

HEIC attachments use `sips` on macOS and fall back to ImageMagick, `heif-convert`, or
`ffmpeg` on Linux.

To build the macOS app bundle and disk image locally:

```bash
bash scripts/package-macos.sh
```

This needs `jq` and both Apple targets. The output lands in `dist/`.

To build the Linux tarball locally:

```bash
bash scripts/package-linux.sh
```

The output is `dist/RustChamber-<version>-linux-<arch>.tar.gz`.

To build the Windows installer and portable zip locally:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package-windows.ps1
```

This needs NSIS (`makensis` on `PATH`, or `MAKENSIS=/path/to/makensis`). The output lands in
`dist/` as `RustChamber-<version>-windows-x64.exe` and
`RustChamber-<version>-windows-x86_64.zip`.

## What it does

- **First run** — a fresh install opens a skippable onboarding sheet: Welcome, a local setup
  step with live OpenCode 2.x detection, or connect/test a saved or remote server, then
  Ready. A binary picker validates the local `opencode` path, saved connections that fail
  get a Recovery card with a real Retry, and **Get started** reopens the sheet after a skip.
  The six-slide product tour ends in Add project and replays from **Settings → About** or the
  command palette. See [`docs/features/first-run.md`](docs/features/first-run.md).
- **Search and triage** — local full-text search across messages from the palette with role
  scopes, content search in files, unread flags, pinned lists, an Overview page, and a
  pending-permission dock across sessions.
- **Git workflow** — operation journal with safe retry reconciliation, Sync/Publish with
  ahead/behind, dirty-switch guard, conflict workbench with Resolve with AI, stashes,
  update branch, history actions, repo-local identity profiles and signing, AI commit
  drafting, and GitHub PR status, review comments and pull requests.
- **Worktrees and parallel runs** — branch-isolated worktrees with setup/teardown commands,
  archive and restore, plus "Run on several models", a runs overview with Keep this, and
  explicit result fusion.
- **Walkthroughs** — AI-ordered chapters over a diff with hunk previews, shared reviewed
  progress, stale markers and Markdown export.
- **Scheduled tasks and goals** — daily, weekly, once and cron prompts while the app is
  open, loop files with approval fingerprints, session goals with a token budget and an
  evaluator loop.
- **Usage and stats** — a local, exportable usage roll-up with a real Usage & Stats page,
  efficiency metrics, cost warnings and opt-in provider quota cards.
- **Integrations and trust** — a curated remote MCP catalog with consent-sheet install and
  backups, project config trust prompts, and an enterprise `policy.json` for managed
  installs. See [`docs/features/platform-appetite.md`](docs/features/platform-appetite.md).
- **Quick Chat and voice** — an always-on-top Quick Chat viewport, a drop-down summon
  shortcut, dictation through an OpenAI-compatible STT endpoint and read-aloud through the
  system voice or TTS. See [`docs/features/voice-and-quick-chat.md`](docs/features/voice-and-quick-chat.md).
- **Chat** — streaming Markdown, reasoning, tool and shell cards, plans, permission prompts,
  errors, retries, and completion times.
- **Projects** — a local project registry with an add-project modal, folder browsing,
  repository clone, and import from OpenCode. Closing a project keeps its sessions.
- **Sessions** — project-scoped lists, a centered new-session composer with a project or
  Chat target, in-progress tracking, mark done, pin, folders, search, archive, and delete.
- **Permissions** — a per-session shield that switches between asking for every tool and
  allowing everything. New sessions start on the safer ask mode.
- **Composer** — project targeting, `@` files, `/` commands, `$` skills, `#` snippets,
  pasted images, and a queue while the agent is busy.
- **Attachments** — files, images sent inline, HEIC converted to JPEG, and Office/ODF
  documents unpacked into text plus embedded images.
- **Files** — project tree, editor, find and save, plus native read-only viewers for SQLite, Parquet, ZIP, Jupyter, XLSX/ODS, DOCX and PPTX. CSV exports to Excel.
- **UI blocks** — agents can draw native tables, charts, forms, choices and progress in a reply with `openui-lang`.
- **Extensions** — native Lua extensions add panels, status sections, `@` mentions, slash commands, message actions, tool renderers and chat blocks. Build one with `/new-extension`; install links open an approval sheet. **Settings → Extensions** includes a searchable signed store with pinned-key verification, update checks and one-click updates, and folder installs hot-reload when their files change. See [`docs/extensions.md`](docs/extensions.md).
- **Run commands** — shell code blocks in a finished reply have a Run button and show their output in place.
- **Changes** — a native diff workbench: staged and unstaged worktree diffs with per-hunk and
  per-line stage, unstage and discard, unified and side-by-side views with syntax highlighting,
  image before/after previews, binary metadata, notebook changed-cell views, and inline
  comments that attach to the composer as context. Turn diffs keep using the server
  `chat.diff`.
- **Native editor** — Tree-sitter highlighting for Rust, JSON, JavaScript and Python, offline
  parse diagnostics, go-to-definition (F12, Ctrl/Cmd+click, context menu) with background
  local-workspace lookup, and configurable format-on-save / Format Document. See
  **Settings → Editor**.
- **Viewers as context** — select cells in SQLite, Parquet and spreadsheet viewers or
  paragraphs/slides/notebook cells in document viewers and attach the selection to chat with
  provenance (CSV or Markdown, 48 KiB cap). Extensions can read the selection and attach
  context through the `viewer` capability (`host.selection()` / `host.attach_context()`).
- **Git** — status, stage, unstage, discard, commit, branches, log, fetch, pull, and push.
- **Terminal** — a real PTY with tabs, colors, scrollback, alternate screen, and resize.
- **Appearance** — light and dark theme pairs, bundled Inter, JetBrains Mono, and Instrument
  Serif, plus density, type size, and motion controls.
- **Accessibility** — AccessKit roles, names, and state for screen readers, high contrast
  (`RCHAMBER_HIGH_CONTRAST=1`), reduced motion (`RCHAMBER_REDUCED_MOTION=1`), visible focus
  rings, and keyboard paths through onboarding, rail, menus, and settings. See
  [`docs/accessibility.md`](docs/accessibility.md).
- **Command palette and shortcuts** — multi-chord bindings (for example `Mod+K Mod+T`) with
  per-surface keymaps, conflict warnings and per-row resets in **Settings → Shortcuts**. The
  palette (`Ctrl/Cmd+K`) searches actions (`>`), sessions and projects (`@`), files (`#`),
  local branches (`:`) and settings (`/`) with the same command handler as shortcuts;
  branches can be checked out from the palette after clean-tree validation.
- **Server connections** — a managed local server, saved HTTP endpoints, and SSH hosts that start `opencode serve` remotely and tunnel it over one connection.
- **Trust & privacy** — **Settings → Trust & Privacy** reports whether saved server passwords
  and the vault master key live in the OS keychain (Windows Credential Manager, macOS
  Keychain, Linux Secret Service) or fall back honestly to plaintext. With the vault on,
  `workspace.json` and `drafts.json` are sealed with AES-256-GCM; unreadable files are
  quarantined instead of overwritten. Extensions ask for capabilities per project, and agent
  actions (permissions, extension changes, exec/network/file-write host calls, connections)
  append to a hash-chained JSONL audit log with `rchamber audit verify`.
- **Desktop integration** — tray/menu-bar status and close-to-tray (Windows and macOS), a global summon shortcut (or `rchamber --summon` on Linux), desktop notifications with Allow once / Deny / Open for any session, `rchamber://` links, and `--open-session`, `--workspace`, `--summon`, `--new-instance` CLI entry. See [`docs/features/desktop-integration.md`](docs/features/desktop-integration.md).
- **Quick Chat, drop-down shortcut and voice** — a compact always-on-top Quick Chat viewport for the active session, an opt-in Quake-style drop-down shortcut (or `rchamber --quake` / `rchamber --quick-chat` on Linux), opt-in dictation through an OpenAI-compatible speech-to-text endpoint with an audio-file fallback, and read-aloud through the offline system voice or an OpenAI-compatible speech endpoint. API keys stay in the OS keychain. See [`docs/features/voice-and-quick-chat.md`](docs/features/voice-and-quick-chat.md).

![RustChamber chat with session context](docs/screenshots/chat.png)

![RustChamber git panel with an unstaged README change](docs/screenshots/git.png)

## Settings and appearance

![RustChamber appearance settings](docs/screenshots/settings.png)

![RustChamber about window](docs/screenshots/about.png)

### Desktop integration

**Settings → Desktop Integration** collects the OS-level behavior. On Windows and macOS a tray or
menu-bar icon shows the server connection, whether the active session is working, and any session
waiting for permission (`!`); its menu opens RustChamber, starts a new session, or quits. Closing
the window can hide it to the tray while sessions keep running. A validated summon shortcut (for
example `Ctrl+Alt+K`) shows and focuses the window from any app; Linux desktops bind
`rchamber --summon` in their own keyboard settings instead. An opt-in second shortcut (or
`rchamber --quake`) drops the window from the top of the display and hides it again, and
**Quick Chat** opens a compact always-on-top window for the active session (tray, palette,
`Ctrl+Alt+Q`, or `rchamber --quick-chat`).

**Settings → Voice & Speech** turns on dictation and read-aloud. Dictation records from the
microphone on Windows and macOS (audio files are accepted everywhere) and posts to an
OpenAI-compatible transcription endpoint; the transcript is inserted into the draft for
editing and never sent automatically. Read aloud speaks assistant answers with the offline
system voice or an OpenAI-compatible speech endpoint, skipping code blocks and links. API
keys live only in the OS keychain, and nothing is sent to a network endpoint unless you
configure one.

Desktop notifications report a finished agent turn while RustChamber is in the background,
minimized, or hidden in the tray, a new permission request on any session, and a lost server
connection. Permission alerts include **Allow once**, **Deny**, and **Open** actions; they work
while the window is hidden and never offer a persistent "always" decision. Bodies use the session
title only, never message content.

The same integration is scriptable from a terminal:

```sh
rchamber --open-session <id>        # open a session in the running window, or at launch
rchamber --summon                   # show and focus the running window
rchamber --new-instance             # start another window as a separate process
rchamber --workspace <folder>       # start with a project folder (add --new-instance if running)
rchamber rchamber://session/<id>    # forward a link; extension install links open the review sheet
```

The first GUI instance owns `instance.json` in the config folder (loopback port plus a private
token) and receives forwarded links, session opens, and summons; extra windows are independent
processes with their own connection, caches, tray icon, and notification queue. The Windows
installer registers `rchamber://` for the current user, macOS declares it in `Info.plist`, and the
Linux desktop entry advertises `x-scheme-handler/rchamber`. See
[`docs/features/desktop-integration.md`](docs/features/desktop-integration.md) for the protocol,
permission tracking, and platform caveats.

### Import and export

**Settings → Import & Export** moves a workspace between machines without manual file
copying. **Export workspace…** writes a `RustChamber-export-<timestamp>` folder with
`manifest.json`, `settings.json`, `workspace.json`, `connections.json`, optional
`drafts.json` and `snippets/*.md`, and a `report.json`. Drafts are opt-in for export too: the
default bundle omits both `drafts.json` and `new_session_drafts` from `workspace.json`.
Passwords, the legacy server endpoint/password, the workspace path, and extensions are never
written; endpoint connections import without a password and never become active or connect
automatically.

**Import from folder…** scans in the background and previews every add, replace, and skip
before anything is written. Sources are a RustChamber export bundle, another RustChamber
config folder, an OpenCode config folder (`opencode.json`/`opencode.jsonc` and snippets), or
OpenChamber data (best effort). Projects, folders, prompts, hidden providers, and connections
are additive; missing local project folders, drafts, snippet copies, and appearance
replacement (theme, accent, fonts, density) are opt-in. Unknown theme ids and invalid or
conflicting shortcuts are skipped and reported. `opencode.json` is never modified. Before an
import writes files, it copies the target files to `rustchamber/backups/import-<unix_ms>/` and
stores a secret-free `report.json` there. The preview is tied to the live local state and the
plan is recomputed against it immediately before applying, so changes made after the preview
are never overwritten by a stale snapshot. Imported drafts follow the vault policy: sealed
installs write `drafts.json` sealed (AES-256-GCM via the OS keychain) and refuse to overwrite a
sealed or blocked file instead of downgrading it to plaintext. Extensions are excluded;
reinstall them on the new machine.

The same engine is available without opening a window or contacting a running instance:

```sh
rchamber import <path>                  # dry-run plan (Add / Replace / Skip + warnings), exit 0
rchamber import <path> --apply          # back up, write, print the backup path
rchamber import <path> --apply --replace --include-drafts --copy-snippets --keep-missing
rchamber import <path> --json           # machine-readable plan; --apply --json prints the result
rchamber export <dir>                   # writes a new bundle directly into <dir>
rchamber export <dir> --json
```

`import` is a dry run unless `--apply` is given; `--merge` keeps the local appearance (default)
and `--replace` replaces it, and the two are mutually exclusive. `export` creates a missing
folder or reuses an empty one, and refuses any existing entries (including a prior
`manifest.json`) so bundles are never overwritten. `--include-drafts` opts in to both
new-session drafts and unsent chat drafts on import; `rchamber export` always omits drafts
because it has no drafts flag (use **Settings → Import & Export** with **Include drafts** to
export them). With `--json`, stdout is pure JSON and errors are `{"error": "..."}`; logs and
diagnostics stay on stderr. Exit codes are 0 for success, 1 for a failed or refused
import/export (future versions, corrupt bundles, non-empty export folder, unreadable config,
blocked vault drafts), and 2 for usage errors. `RCHAMBER_CONFIG_DIR` relocates the config
folder for portable runs and tests.

## Connecting to OpenCode

By default RustChamber starts a managed `opencode serve` process on a free loopback port with
a random password, then connects to it. The process is stopped when the app exits.

Open **Settings → General** to manage saved connections. The managed local server and saved
endpoints or SSH hosts share the same page. The managed local server is always available and
needs no entry. **Add server** saves an external HTTP endpoint; **Add SSH server** accepts a
bare host, `user@host`, or a full command such as
`ssh -p 2222 -i ~/.ssh/key user@example.com`. Set the optional remote folder to the
directory the remote server should use. The SSH dialog rejects flags that replace the
tunnel, `-o` keys that can run local commands, and re-validates the command on every
connect.

An SSH connection starts one `ssh` child that forwards a free loopback port, runs
`opencode serve` on the remote host, and passes the server password over stdin. The remote
host needs OpenCode 2.x, an `ssh` client, and the user's agent or keys. The first connection
trusts and records a new host key with `StrictHostKeyChecking=accept-new`. Pre-populate
`known_hosts` with `ssh-keyscan` or one manual `ssh` if you need to verify a fingerprint
first. Flatpak installs run the host `ssh` through `flatpak-spawn`.

Saved connections live next to the settings file:

| Platform | Path |
| --- | --- |
| macOS | `~/Library/Application Support/rustchamber/connections.json` |
| Linux | `~/.config/rustchamber/connections.json` |
| Windows | `%APPDATA%\rustchamber\connections.json` |

Endpoint passwords live in the OS keychain through `connection-secrets.json` (Windows
Credential Manager, macOS Keychain, Linux Secret Service). When the keychain is unavailable,
RustChamber keeps the password inline in `connections.json` and says so in Settings and a
warning. SSH entries store no secret. The legacy endpoint and password in `settings.json`
become the first saved connection and stop being authoritative after `connections.json`
exists. The open project path is sent to the remote server and must also exist on that
host; RustChamber does not translate paths.

### First run

A fresh profile opens a centered sheet over Home with two choices: **Run on this computer**
walks through detection of the local OpenCode 2.x CLI and server, with an install command,
an installation guide link, and a validated **Set a custom binary path** picker; **Connect to
a server** lists saved HTTP and SSH connections, tests an address before enabling Connect,
and saves an optional password or token in the OS keychain, never in `settings.json`.
Completing either path reaches **Ready**, where **Open a project** opens the Add-project
dialog. **Skip for now** leaves a persistent **Get started** chip above Home's tiles until a
project exists.

After the first run, a six-slide product tour explains choosing models, sessions and the
queue, reviewing changes, working across machines, and adding a first project. Replay it
from **Settings → About → Take the tour** or the command palette (`> Replay tour`). Profiles
upgraded from 0.4.0 that already have projects or saved connections are treated as
onboarded and never see the sheet or automatic tour. If a saved connection or the local
server fails, Home shows a Recovery card with the failure category, a redacted address and
a real **Retry**; **Use this computer instead** or **Connect to a server…** switches target,
and **Copy details** copies a redacted reason line. Configuration paths honor
`RCHAMBER_CONFIG_DIR` for isolated profiles and tests.

### Workspace data

Project selection, folders, display preferences, new-session drafts, and the last active
project live in a separate workspace file:

| Platform | Path |
| --- | --- |
| macOS | `~/Library/Application Support/rustchamber/workspace.json` |
| Linux | `~/.config/rustchamber/workspace.json` |
| Windows | `%APPDATA%\rustchamber\workspace.json` |

Writes are atomic. Remove the file while RustChamber is closed to start again with no
projects. Sessions themselves remain in OpenCode; RustChamber only shows sessions created
after a project was added with the current installation.

### Permission modes

The shield in the composer toggles the active session between **ask always** and
**allow all**. The choice is written to OpenCode's session permission rules, so it survives
restarts and is visible to other clients. A new session inherits the last mode chosen in the
new-session composer for the rest of the run; the default is ask on every launch.

Allow all is intentionally broad: it overrides agent-level restrictions for that session and
is inherited by its subagents and forks. Enable it only for a workspace you trust.

Useful environment variables:

| Variable | Purpose |
| --- | --- |
| `RCHAMBER_OPENCODE_BIN` | Path to the `opencode` binary |
| `RCHAMBER_WORKSPACE` | Workspace directory for this run |
| `RCHAMBER_THEME` | `dark`, `light`, or `system` |
| `RCHAMBER_HIGH_CONTRAST` | `1` enables the high-contrast palette for this run |
| `RCHAMBER_REDUCED_MOTION` | `1` disables transitions and activity animation |
| `RCHAMBER_SURFACE` | Open `files`, `git`, `changes`, `terminal`, or `context` |
| `RCHAMBER_ZONE` | Dock the panel `open` (right) or `bottom` |
| `RCHAMBER_OPEN_SESSION` | Open a session id at startup |
| `RCHAMBER_UPDATE_FEED` | Override the releases API used by the update check |
| `OPENCODE_PASSWORD` | Reuse an explicit server password |

Snippets are Markdown files in `~/.config/opencode/snippets` or
`<workspace>/.opencode/snippets`. Optional frontmatter adds `aliases` and a `description`;
`#name` in the composer expands the snippet before sending.

## Keyboard

| Action | macOS | Linux / Windows |
| --- | --- | --- |
| Command palette | `⌘K` | `Ctrl+K` |
| New session | `⌘N` | `Ctrl+N` |
| Previous / next session | `⌘⌥←` / `⌘⌥→` | `Ctrl+Alt+←` / `Ctrl+Alt+→` |
| Model selector | `⌘⇧M` | `Ctrl+Shift+M` |
| Toggle sidebar | `⌘B` | `Ctrl+B` |
| Toggle terminal | `⌘J` | `Ctrl+J` |
| Close tab | `⌘W` | `Ctrl+W` |
| Save file | `⌘S` | `Ctrl+S` |
| Settings | `⌘,` | `Ctrl+,` |
| Close overlay | `Esc` | `Esc` |

The session, panel, model and navigation shortcuts can be changed in
Settings → Shortcuts: click the row, press the new keys, and the app stores the binding in
`settings.json`. Close tab, Save file and Esc are fixed for now.

## Architecture

The UI thread never performs I/O. Screens emit `Action` values to a Tokio backend actor,
which owns the OpenCode client, the SSE stream, and the managed server process. The backend
projects results back as `BackendEvent` values; the UI reduces them into state and repaints
on demand.

| Crate | Responsibility |
| --- | --- |
| `rchamber-api` | Typed OpenCode client: auth, sessions, messages, models, permissions, files, VCS, PTY, SSE |
| `rchamber-app` | Actions, backend actor, event projection, streaming reducer, project/session store, drafts, attachments, snippets |
| `rchamber-ui` | egui shell, chat, composer, panels, settings, theming |
| `rchamber-git` | Native git operations with timeouts and porcelain parsing |
| `rchamber-term` | PTY session and VT emulator |
| `rchamber-update` | Release feed, background download, signature checks, and self-install |
| `rchamber-ext` | Extension manifest, registry, install/approval, Lua sandbox, declarative UI schema, authoring skill |
| `rchamber` | Binary entry point |

More detail is in [`docs/architecture.md`](docs/architecture.md).

## Design notes

The interface is immediate mode. That keeps dense, virtualized views cheap and removes the
DOM, but it also means the app owns layout, focus, text measurement, and hit testing. The
backend/UI split keeps network latency out of the frame loop.

A webview would have been faster to ship. The goal here was a native binary with no
JavaScript runtime, a real PTY, and direct control over how diffs and terminal cells are
drawn. Extensions keep that promise: they run as sandboxed Lua in their own process and draw
through the native widget renderer, not an embedded browser.

## Measured numbers

Performance is a contract: a headless harness (`perf_probe`) and an env-gated app probe
(`RCHAMBER_PERF_REPORT`) publish JSON reports checked against committed budgets in
[`docs/perf/baseline-linux.json`](docs/perf/baseline-linux.json) by
`.github/workflows/perf.yml`.

Release-build reference run on Windows 11 (AMD Ryzen 7 5700, 8 cores / 16 threads, 32 GB RAM,
dark theme). These are local calibration numbers, not CI results:

| Measurement | Result |
| --- | ---: |
| Startup inside `RustChamber::new` (`idle`) | 4.0 ms |
| First UI frame since process start, warm launch (`idle`) | 444.6 ms |
| UI frame p50 / p95 / max, `idle` | 0.26 / 0.44 / 0.56 ms |
| UI frame p50 / p95 / max, `transcript-500` | 17.4 / 24.1 / 30.1 ms |
| UI frame p50 / p95 / max, `transcript-2000` | 67.6 / 83.0 / 104.0 ms |
| RSS after first frame, `idle` / `transcript-500` / `transcript-2000` | 143.0 / 144.4 / 147.1 MB |
| RSS at report time, `idle` / `transcript-500` / `transcript-2000` | 165.6 / 200.6 / 284.6 MB |
| Markdown layout 64 KiB, cold / warm | 54.6 / 3.6 ms |
| Markdown layout 1 MiB, cold / warm | 662.9 / 62.0 ms |
| `AppModel::apply`, 10,000 synthetic events | 0.79 ms |

The transcript scenarios inject deterministic fixtures and intentionally re-layout every
message on every frame (immediate mode, no virtualization), so large-transcript frame times
expose that full cost. CI runs the headless budgets on Linux and the app probe on Linux
(xvfb + Mesa software GL), macOS and Windows with memory ceilings and report-only timing.
Metric definitions, caveats (startup starts in `main()`, first frame is not connected time,
CI software GPUs are not representative) and the baseline update procedure are in
[`docs/performance.md`](docs/performance.md).

## Status

macOS and Linux are the tested targets. Windows x64 builds are published, checked in CI, and
received a hands-on Windows 11 polish pass covering paths, Explorer reveal, command quoting,
CLI console output, SSH paths and layout.

Known limits:

- No embedded web preview. Extensions are native Lua packages, not web pages.
- Providers, agents, commands, and skills are shown read-only, as reported by OpenCode.
- AI session renaming, Mini Chat, and worktree moves are visible in menus but disabled
  until their backends exist.
- Windows builds check for updates but open the release page instead of installing.
- On macOS, `rchamber://` links passed as launch arguments open on a cold start, but links clicked
  while RustChamber is already running arrive as Apple Events that winit 0.30 does not surface;
  use `rchamber --open-session <id>` there. macOS notification actions use the legacy
  `NSUserNotificationCenter` path and may not deliver callbacks reliably.
- Windows toast notifications use notify-rust's default host app id; registering a RustChamber
  AppUserModelID requires an installer-registered Start Menu shortcut.
- Extra windows started with `--new-instance` are separate processes; each keeps its own
  connection, caches, tray icon, and notification queue, so memory and background network use
  grow per window.
- An OpenCode CLI must be installed; the app does not bundle it.

## License

MIT. See [`LICENSE`](LICENSE). Third-party attribution is recorded in [`NOTICE`](NOTICE).
