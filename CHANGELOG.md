# Changelog

## 0.5.1 - 2026-12-28

- **Provider icons:** the composer model button, model picker, chat status pill, and
  Settings → Providers now draw bundled brand marks for OpenCode/OpenCode Go, OpenAI,
  Anthropic/Claude, Gemini, DeepSeek, xAI/Grok, Mistral, Groq, OpenRouter, GitHub Copilot,
  Amazon Bedrock, and Azure. Unknown providers keep the coloured initial badge, and
  OpenCode Go uses the OpenCode accent colour.
- **Reasoning effort:** the composer effort control now uses a brain icon instead of the
  sparkles glyph shared with the session goal action.
- **Build and Plan agents:** agents load with the lazily settled OpenCode catalog and
  refresh when `agent.updated` arrives, so the agent picker reliably lists Build and Plan
  instead of falling back to an empty menu.

## 0.5.0 - 2026-12-27

- **First run:** a fresh profile opens a skippable onboarding sheet over Home. Welcome offers
  a local setup checklist (live OpenCode 2.x detection driven by backend events, a 2 s
  ticker only while visible, OS-aware install command with copy feedback, installation guide
  link, and a validated custom binary picker) or a server step with saved connections, URL
  validation, optional keychain-backed password, six-state connection test banners, SSH
  machine setup, and Connect gating. Ready opens the Add-project dialog or starts the tour;
  Skip leaves a persistent **Get started** chip until a project exists. Settings store the
  first-run progress fields with defaults, and upgraded profiles with projects or saved
  connections are inferred as onboarded without showing the sheet or automatic tour.
- **Boot outcome and recovery:** the backend now resolves a typed boot outcome (local,
  saved HTTP endpoint, or SSH with a probe status and CLI detection) and emits it as an
  event; `ResolveBoot` re-probes, reconnects, coalesces repeated requests, and updates the
  outcome. New `rchamber-api` probe classification covers ok/latency, auth, update
  recommended, incompatible, wrong service, and unreachable against local mock servers.
  Failed boots show a Recovery card with the variant-specific copy, redacted scheme/host/port
  display, Retry, target-switch, settings, guide, and redacted Copy details actions; the
  generic failure message remains for unexpected disconnects.
- **Product tour and modal primitive:** a reusable modal/focus-trap primitive backs the
  onboarding sheet and a six-slide painted product tour (models hidden when the catalog is
  empty, saved-server empty state, bold/placeholder parser, arrow/dot/Continue/Esc keyboard
  paths, focus restore, reduced-motion-gated entry, single-column narrow layout). The tour
  runs once after onboarding when no project exists and the connection is Ready, closes when
  the first project appears, and replays from **Settings → About → Take the tour** or the
  palette's **Replay tour** command. `RCHAMBER_CONFIG_DIR` now relocates settings, drafts,
  workspace, connections, and secret-reference files consistently.
- **Daily flow:** local FTS5 message search index with background sync, rebuild/clear
  controls and palette scopes (titles + messages, titles only, my messages, agent replies,
  reasoning); find-in-files content search from the palette with hidden/ignored toggles;
  unread flags and mark-all-as-read, pinned lists, an Overview page with bulk-cleanup
  preview; a cross-session pending-permission dock (deny with reason, Always allow pattern
  confirmation), message timeline with fork and staged revert, Markdown session export,
  and model favourites/recent/effort memory; reviewed-file tracking, find-in-changes and a
  branch diff scope; terminal selection to chat, dev-server URL detection, shell picker and
  login shell; file tree create/rename/delete/copy/show-gitignored, Markdown outline and
  attach; settings quick cards with descriptor search, Copy diagnostics with log redaction,
  and per-event notification toggles with safe templates.
- **Git safety, identity and GitHub:** a network-operation journal that marks interrupted
  push/pull/fetch outcomes and reconciles with "Check again" without auto-retry, Sync and
  Publish dialogs with ahead/behind counts, a dirty-switch guard for every checkout, AI
  commit drafting from the staged diff with insertable highlights and heuristic fallback,
  gitmoji picker, stash list/apply/pop/drop, conflict workbench with Resolve with AI,
  update-branch merge/rebase with auto-stash, history actions, repo-local identity profiles
  with commit-signing toggle, a credential helper with keychain PAT, GitHub PR status card,
  attach failed checks/review comments, and create pull request.
- **Worktrees and parallel runs:** worktree create/list/remove/archive/restore with
  sibling-folder default, per-project setup/teardown commands with redacted audit, moving
  or creating sessions in worktrees grouped under their project; "Run on several models"
  with run-group metadata, overview cards with Keep this, optional worktree per run, and an
  explicit fused result from a chosen judge model.
- **Walkthroughs:** AI-ordered chapters and stops over the current diff with strict schema
  validation, content-addressed cache, painted hunk previews, reviewed progress shared with
  the diff view, stale-step detection and Markdown export.
- **Scheduled tasks and goals:** daily/weekly/once/cron tasks in `scheduled.json`, a
  leader-leased backend scheduler that runs only while RustChamber is open, Run now,
  existing-session dispatch through the inbox, loop files with SHA-256 approval,
  check-command gate and worktree per run; per-session goals with token budget and a
  scripted evaluator loop, plus goals on scheduled tasks and queued messages.
- **Usage, costs and leads:** local grow-only usage roll-up (`usage.sqlite`), a real
  Usage & Stats page with ranges, daily bars, model breakdown, efficiency metrics and CSV
  export, cost warning thresholds, opt-in provider quota cards, and lead-lite sessions with
  a brief editor, local digest strip, visible replies and reversible child-session handoff.
- **Integrations, trust and platform:** a curated remote MCP catalog with a read-only
  Integrations page, consent-sheet install/uninstall/restore with backups and audit, a
  project config trust store; enterprise `policy.json` gating; VS Code-style theme import;
  `rchamber://connect` confirm sheet; a Quick Chat always-on-top viewport, Quake drop-down
  shortcut, dictation through an OpenAI-compatible STT endpoint and read-aloud through the
  system voice or an HTTP TTS endpoint; XLSX cell-level diff, a CSV/TSV table viewer and
  submodule pointer summaries. See `docs/features/` for the first-run, platform and
  voice/quick-chat guides.
- **Interface polish:** first-run and tour now sit on a frosted, blurred backdrop with a
  large editorial tour card and six painted preview scenes; the Welcome step no longer
  scrolls. The composer footer is a single slim icon row (attach, permissions, optional
  multi-run/goal/dictation actions, model, effort, agent, round send/stop). Panel tabs use
  a deterministic no-scroll strip that shrinks labels, folds extra tabs into an overflow
  menu, and keeps terminal header actions in a menu. The Git panel loads snapshots on a
  worker thread, avoids refresh churn on reopen and uses uniform 16px side padding across
  sections, with the Worktrees section reflowed for narrow panels.

## 0.4.0 - 2026-12-26

- **Native diff workbench:** the Changes surface now loads worktree and index diffs
  asynchronously through `rchamber-git` instead of the server for repository workspaces,
  including untracked files, staged and unstaged sections, rename/mode/binary changes, and
  CRLF/no-newline fidelity. Hunks and individual lines can be staged, unstaged, or discarded
  with synthetic patches applied atomically via `git apply --cached` (and `-R` for reverse);
  whole-file actions cover binary, mode, rename, and new/deleted files. Unified and
  side-by-side views paint cached syntax spans with intraline emphasis, images show
  before/after previews, binaries show metadata and hex, and Jupyter notebooks show
  changed-cell diffs with a raw JSON toggle. Inline comments can be attached to the chat
  composer, including stale/outdated comments. Turn diffs and non-repository workspaces keep
  using `chat.diff`. See `docs/architecture.md`.
- **Keyboard command grammar:** shortcuts accept one to three chorded key combinations
  (`Mod+K Mod+T`) with canonical named-key parsing, legacy strings still load, and scopes
  (`Global`, `Session`, `Terminal`, `Files`, `Git`, `Changes`, `Extension`) resolve surface
  overrides before global overrides and defaults. The runtime matches modifier state from key
  events, waits on ambiguous prefixes (1200 ms), cancels on Escape, ignores repeats, gates
  text/terminal focus, and consumes matched events. The command palette (`Ctrl/Cmd+K`) is a
  unified quick-open for actions (`>`), sessions/projects (`@`), files (`#`, debounced
  search), local git branches (`:`, validated checkout with clean-tree check), and settings
  (`/`); palette and shortcuts share one dispatch handler. **Settings → Shortcuts** gains a
  scope selector, multi-chord capture, conflict warnings, source labels, and per-row/scope
  reset.
- **Local-first trust:** saved server passwords migrate to the OS keychain (Windows
  Credential Manager, macOS Keychain, Linux Secret Service) only after a verified write and
  read-back, keeping inline fallback with a visible explanation when the keychain is
  unavailable; `connections.json` is v3 with keychain references in the versioned
  `connection-secrets.json` sidecar. A corrupt sidecar is quarantined as
  `connection-secrets.corrupt-*`, a future-version or unreadable sidecar loads read-only
  without overwriting it, and the problem is surfaced in Settings and startup warnings.
  Editing a connection's endpoint or kind deletes its stored keychain entry so a password
  can never follow a server move, removing a connection or dropping stale/SSH references
  deletes the referenced account, and a leftover legacy `settings.password` is attached to
  the active or sole saved endpoint connection without one (or dropped as stale) rather
  than written to a dead account. The keychain probe is cached for three seconds and lazily
  re-probed while real operations always retry the backend. With `vault_enabled`,
  `workspace.json` and `drafts.json` are sealed with AES-256-GCM using a keychain-held
  master key (fresh nonce per write, AAD bound to kind/path/version); envelopes must carry
  the `rustchamber-sealed` format marker, and unreadable, missing-key or malformed envelopes
  are quarantined as `*.undecryptable-<stamp>` instead of being parsed as empty plaintext,
  while a transient keychain failure leaves the file in place and blocks saving. Corrupt
  plaintext workspace/drafts files are quarantined as `*.corrupt-*` and reported. Extension
  capability grants gain per-project scopes with a permission prompt modal (Allow for this
  project / Allow everywhere / Not now) and revocable project grants keyed by the full
  project id with the canonical directory shown in prompts and Settings; switching
  workspaces updates the active project and extension gating together. Network capabilities
  require canonical credential-free `https://` origins and all origin checks share one URL
  parser, while worker frames, effects and host calls are revalidated and bounded in the
  app process. Extension `print`/`warn` go to the log frame instead of stdout. A
  hash-chained JSONL audit log records permission and capability decisions, extension
  lifecycle changes, connection changes, and sensitive host calls (commands redacted to
  allowlisted flags, HTTP origins only, query values and secrets redacted, file paths
  only) with a head checkpoint that detects missing, truncated or mismatched heads and
  refuses to extend them, Settings controls, chain verification, and headless
  `rchamber audit verify [--json]` / `rchamber audit path`.
- **Deep desktop integration:** Settings → Desktop Integration adds tray/menu-bar status (Windows
  and macOS) for connection, active-session work, and pending permission requests from any
  session, close-to-tray, a validated global summon shortcut (Windows and macOS; bind
  `rchamber --summon` on Linux), and desktop notifications with Allow once, Deny, and Open
  actions. Alerts and notification actions keep working while the window is focused elsewhere,
  minimized, or hidden in the tray: the app now runs its event polling and integration tick from
  eframe's background logic hook. `rchamber` accepts `rchamber://` links, `--open-session`,
  `--workspace`, `--summon`, and `--new-instance`, forwards work to the running instance over a
  token-protected loopback bridge, and opens extra windows as separate processes. Pending
  permissions are tracked for every session so inactive sessions still notify, mark the tray,
  and can be allowed once or denied from the notification; persistent "always" decisions are
  never offered from a notification. See
  [`docs/features/desktop-integration.md`](docs/features/desktop-integration.md).
- **Accessibility:** shared widgets, settings navigation, onboarding tiles, and the rail now
  publish AccessKit roles, accessible names, and state (selected tabs, checked toggles,
  slider values, combo box values) for screen readers. Settings → Accessibility adds high
  contrast and reduced motion controls, live contrast ratios, a keyboard map, and known
  limitations; `RCHAMBER_HIGH_CONTRAST=1` and `RCHAMBER_REDUCED_MOTION=1` override them for a
  run. High contrast strengthens text and borders to WCAG thresholds, makes focus rings and
  borders opaque, and flattens translucent fills. Reduced motion zeroes egui animation and
  scroll timing and stops spinner and activity repaint loops, and settings pages support
  arrow/Home/End navigation. See [`docs/accessibility.md`](docs/accessibility.md).
- **Import & Export:** Settings → Import & Export exports a portable workspace bundle with
  passwords, legacy server settings, workspace paths, and extensions stripped, and imports
  from an export bundle, another RustChamber config folder, OpenCode config (built-in theme
  ids and opt-in snippet copies only; `opencode.json` is never written), or OpenChamber data
  as a best-effort source. Every import is previewed per item as add, replace, or skip with
  reasons before applying; projects, folders, prompts, and connections union additively,
  missing paths, drafts, snippet copies, and appearance replacement are opt-in, and
  shortcuts only fill ids absent locally without overriding conflicts. Existing files are
  backed up to `rustchamber/backups/import-<unix_ms>/` with a secret-free `report.json`
  before writes. OpenChamber's schema is not published, so its import is best effort and
  reports what it could not read. The same engine is available headlessly as
  `rchamber import <path> [--apply] [--replace] [--merge] [--include-drafts] [--copy-snippets]
  [--keep-missing] [--json]` (dry-run plan by default) and `rchamber export <dir> [--json]`
  (writes directly into a new or empty folder and refuses existing bundles); these commands
  never open a window or use single-instance forwarding, print pure JSON on stdout with
  `--json`, and exit 0 on success, 1 for refused or failed sources, and 2 for usage errors.
  Exported bundles exclude both `drafts.json` and `new_session_drafts` unless drafts are
  opted in (UI toggle or `--include-drafts` on import), the preview is fingerprinted against
  live state and re-planned immediately before applying so stale snapshots are never written,
  and imported drafts follow the vault policy (sealed when enabled, refusing blocked or
  sealed-unreadable files instead of overwriting them in plaintext).
- **Measured performance contract:** a repeatable headless harness (`perf_probe`) measures
  markdown cold/warm layout (64 KiB and 1 MiB corpora), `AppModel::apply` throughput and
  settings/workspace JSON parsing against committed budgets in
  `docs/perf/baseline-linux.json` with generous caps and a 30% regression band. An env-gated
  app probe (`RCHAMBER_PERF_REPORT`, `RCHAMBER_PERF_SCENARIO=idle|transcript-500|transcript-2000`)
  reports startup checkpoints, first frame, connection settle, frame percentiles and RSS;
  `perf_gate` enforces memory ceilings and writes a Markdown table, and the new
  Linux/macOS/Windows `Performance` workflow uploads JSON reports. See
  [`docs/performance.md`](docs/performance.md).
- **Viewers as context:** SQLite, Parquet, and spreadsheet viewers and Word, PowerPoint,
  and notebook viewers select cells or passages (click, drag, Shift+click; Parquet column
  chips filter attachments) and attach them to the chat composer as formatted CSV or
  Markdown with a provenance line, a 48 KiB cap, `Sheet!A1:C4` labels, and no database
  row-id claims. Extensions gain the `viewer` capability with `host.selection()` and
  `host.attach_context()`; per-project capability prompts apply, attachments only queue in
  the composer and are never sent automatically, and the backend keeps the latest snapshot
  and clears it on workspace changes.
- **Native editor:** bundled Tree-sitter highlighting for Rust, JSON, JavaScript, and
  Python, offline parse diagnostics (gutter markers, toolbar error count, dismissible
  strip), F12 / Ctrl+Click / context-menu go-to-definition with same-file jumps and a
  background local-workspace scan, format-on-save and Format Document with direct
  formatter commands, and a Settings → Editor page. Remote workspaces stay read-only and
  never format or scan.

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
