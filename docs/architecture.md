# Architecture

## Shape

RustChamber is a single native process. The UI runs on the main thread with `egui`; a Tokio
actor runs the network, server process, and file work. The two sides exchange values, not
callbacks:

```
UI thread                         Backend thread
─────────                         ──────────────
AppModel  ──── Action ───────────▶ actor loop
   ▲                                  │
   └──────── BackendEvent ◀───────────┘
                                      │
                         OpenCode HTTP + SSE
```

The UI never blocks on I/O. The backend wakes the UI with `request_repaint` only when
something changed, so an idle window costs almost no CPU.

## Crates

| Crate | Responsibility |
| --- | --- |
| `rchamber-api` | HTTP client, SSE subscription, typed wire models, server process lifecycle |
| `rchamber-git` | Git CLI wrapper with timeouts and porcelain parsing |
| `rchamber-term` | PTY sessions and a VT emulator |
| `rchamber-update` | Release discovery, platform asset selection, background download, verification, and self-install |
| `rchamber-ext` | Extension manifest, registry, install/approval, Lua sandbox, declarative widget schema, authoring skill |
| `rchamber-app` | Action and event types, backend actor, state projection, project/session store, drafts, attachments, snippets |
| `rchamber-ui` | egui shell, chat, composer, panels, settings, theme engine |
| `rchamber` | Binary entry point; `rchamber ext check <folder>` validates an extension |

Dependencies point downward: `rchamber` depends on `rchamber-ui`; the UI depends on
`rchamber-app`, `rchamber-git`, `rchamber-term`, and `rchamber-update`; the app depends on
`rchamber-api`. `rchamber-api` has no knowledge of the UI.

## Server lifecycle

The active connection is one of three shapes: the implicit managed local server, a saved
HTTP endpoint, or a saved SSH target. `Action::ConnectServer` selects one and persists it as
the last active connection; the next launch uses the same entry. `Action::ConnectDraft`
saves or updates a connection, activates it, and reconnects in one step, while
`Action::ResolveBoot { target }` re-probes or re-launches the local, saved-endpoint, or SSH
target and emits a fresh typed `BootOutcome` (`local` or connection id, probe status, CLI
detection, server version, or a missing-connection marker). Repeated `ResolveBoot` requests
for the target that just finished are coalesced, and the model ignores a duplicate request
while the same target is already pending. Saved endpoints are probed with the same
`/api/info` → `/global/health` fallback and Basic auth as the client before launch; SSH
targets use the real tunnel launch result instead of a synthetic latency probe.

The onboarding sheet and product tour are driven by `first_run` and `tour` state plus the
boot outcome, never by UI-side I/O. A fresh profile opens the sheet with stage persistence
(`onboarding_last_step`), existing profiles without first-run keys are migrated to
onboarded when workspace projects, saved connections, or legacy endpoint/workspace values
exist, and failed boots render the Home Recovery card with redacted host display
(scheme + host + port only). Both overlays use `overlay::Modal` for the scrim, AccessKit
dialog name, initial focus, trapped tab order, Escape/backdrop results, motion-gated entry,
and focus restoration.

For the managed server, the backend looks for the `opencode` binary in `PATH` and in common
install locations, then starts:

```
OPENCODE_PASSWORD=<random> opencode serve --hostname 127.0.0.1 --port <free>
```

It reads stdout and stderr into the log, polls `/api/info` until the server answers (45 s
budget), and keeps the child handle tied to the client. Dropping the client kills the child.
For an external endpoint, no process is spawned and the password comes from the saved
connection.

Authentication is HTTP Basic with the username `opencode`. Requests scoped to a workspace
also send `x-opencode-directory` and a `directory` query parameter.

## Connections

`connections.json` is the authority for saved servers. Each entry has an id, name, kind,
raw endpoint or SSH command, optional remote folder, optional endpoint password, creation
time, and last use. The
file uses atomic private writes, moves corrupt files aside, and backs up a future version
before defaults load. The legacy settings endpoint seeds the first entry once; after that
the settings fields are ignored.

Saved endpoint passwords migrate to the OS keychain only after a write/read-back
verification; `connection-secrets.json` is a versioned sidecar holding the keychain account
references, while an unavailable keychain keeps the password inline in `connections.json`
with a visible explanation. A corrupt or unreadable sidecar is moved aside (or kept
read-only if it cannot be moved) and a future-version sidecar is read-only, never
overwritten, with the problem surfaced to the user. Editing a connection's endpoint or kind
deletes its stored keychain entry before the new target is saved, so a password can never
follow a server move; a blank password field keeps a stored secret only when the target is
unchanged. A leftover legacy settings password is attached to the active (or only) saved
endpoint connection that has no password, or reported and dropped as stale rather than
written to a dead keychain account. When connections are removed or references become stale
or SSH, the actual referenced keychain account is deleted.

## Local trust and audit

`workspace.json` and `drafts.json` are sealed with AES-256-GCM when the vault is enabled,
using a keychain-held master key with a fresh nonce per write and AAD bound to the state
kind, path and version. Sealed envelopes must carry the required format marker and fields;
anything envelope-like that fails parsing, authentication or format validation is moved
aside as `*.undecryptable-<stamp>` instead of being read as empty plaintext. A missing or
corrupt master key also quarantines the envelope; a transient keychain failure leaves the
file in place and blocks saving for the session. Corrupt plaintext state (invalid UTF-8 or
JSON) is likewise quarantined (`workspace.corrupt-*`, `drafts.corrupt-*`) and reported
instead of being silently overwritten. The keychain probe is cached for three seconds so
unavailable availability checks stay cheap, but every real keychain operation retries the
backend and an unavailable keychain is re-probed after the interval without restarting.

Extension network capabilities are canonical `https://` origins (scheme, host and
non-default port only; credentials, backslashes, paths, queries and fragments are
rejected), and origin checks in manifests, grants, the Lua runtime and the backend HTTP
gate all use the same URL parser. Capability grants are global or per-project; the active
project's full id is the grant scope key while its canonical directory is shown in prompts,
audit records and Settings. Changing the workspace updates the active project and extension
gating together.

The audit log is hash-chained JSONL with a head checkpoint covering sequence and last hash.
Verification detects deleted, reordered, duplicated or modified records, and both
verification and append refuse a log whose head checkpoint is missing, corrupt or
disagrees with the last record. Exec commands, URL query values and key/value arguments are
redacted to an allowlisted form before entering audit details.

SSH targets are tokenized with `shell-words`, never a shell. The parser keeps `-p`, `-i`,
`-J`, `-F`, `-l`, safe `-o` keys, and simple boolean flags. It rejects transport flags such
as `-N`, `-L`, `-R`, `-D`, and `-W`, agent forwarding, and `-o` keys that can run local
commands or change the tunnel. A user supplied `-F` config is trusted like a manual `ssh`
invocation. One ssh child carries both the tunnel and the remote server:

```
ssh -T -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 \
    -o StrictHostKeyChecking=accept-new -o BatchMode=yes <user args> \
    -L 127.0.0.1:<local>:127.0.0.1:<remote> <host> \
    sh -c 'read password; ... opencode serve --hostname 127.0.0.1 --port <remote>'
```

The remote command checks for OpenCode 2.x, reads the random password from stdin, exports
the server password variables, then starts the server in the background. A foreground
reader holds the channel open; closing local stdin or losing ssh makes the remote shell
kill the server. A remote bind collision retries with a new remote port up to three times.
The client connects to the local loopback port, so the rest of the app treats SSH exactly
like an endpoint. The ssh child and its stdin hang off `ServerHandle`; dropping the handle
kills both. The backend also checks the ssh child once per second and reconnects if the
tunnel dies. Flatpak routes the host `ssh` through `flatpak-spawn --host`. Project lists
are cached per connection, so the Add project dialog shows one rail entry per saved server
and imports from the server that reported the project. SSH startup failures are classified
into a cause, the ssh evidence, and a next step, so the UI never shows a bare exit status.

## Events

`GET /api/event` streams Server-Sent Events. The parser handles multi-line `data:` frames,
comment keep-alives, and partial chunks. A 45 s idle watchdog treats a silent connection as
dead. Reconnects use exponential backoff from 250 ms to 8 s, and every successful
`server.connected` triggers a catalog refresh.

Events are projected into a small `LiveEvent` enum in `rchamber-app/src/live.rs`. The UI
reducer then applies them to state. Streaming text and reasoning deltas are ephemeral;
`*.ended` events carry the authoritative text. Terminal execution events request a snapshot
refresh.

Snapshots can arrive while a response is still streaming. `merge_messages` keeps the local
live buffers for assistant messages that are still running and merges the authoritative
snapshot around them, so a slow refresh cannot truncate the visible answer.

Failed requests do not clear good data. The backend emits a toast and keeps the previous
catalog. Stale session loads are discarded when the active session changed while a request
was in flight.

## State

`AppModel` owns the session list, catalogs, settings draft, and active `Chat`. A `Chat` owns
the transcript, pending permissions, diff, queue, and its own draft. Panels own their view
state and caches. There is exactly one authority for each piece of data: a server snapshot,
a live event, or a local file.

Settings and drafts are stored as JSON:

- macOS: `~/Library/Application Support/rustchamber/`
- Linux: `~/.config/rustchamber/`
- Windows: `%APPDATA%\rustchamber\`

Drafts are flushed 500 ms after the last edit. Window and panel geometry live in the same
settings file.

Projects, folders, display preferences, and new-session drafts live in `workspace.json`,
separate from settings. Saved servers live in `connections.json`. Both files are written
through a process-wide lock and a unique temporary file, then renamed into place. A corrupt
file is moved aside instead of being overwritten silently.

`rchamber-ui::transfer` implements workspace import/export as a pure plan/apply engine.
`load_source` detects an export bundle, a RustChamber config folder, an OpenCode config
folder, or OpenChamber data and parses it read-only on a worker thread; a future manifest,
workspace, or connections version is refused with a clear message, and corrupt JSON in a
config source is reported per file without moving the source. `plan` merges against the
current state additively: projects union by normalized path (missing local paths are skipped
unless kept), folders and drafts follow surviving projects, connections union by kind and
endpoint/SSH with passwords always dropped and active never changed, shortcuts only fill
ids absent locally, and appearance is one all-or-nothing group behind an explicit toggle.
`apply_plan` copies existing target files to `backups/import-<unix_ms>/`, writes atomically
and privately, copies opted-in snippets with `create_new` (never overwriting), and stores a
secret-free `report.json`. Workspace and drafts writes follow `rchamber_app::vault`: sealed
installs stay sealed, a blocked save is refused with an error, and a sealed file is never
downgraded to plaintext. `export_bundle` writes `manifest.json`, sanitized JSON files, and
a report into a new timestamped folder; `export_bundle_into` writes directly into a new or
empty folder and refuses existing entries, and extensions are excluded on both sides. The
drafts gate covers both `drafts.json` and `workspace.new_session_drafts`: without
`include_drafts` the exported workspace copy has those drafts cleared. The settings page
fingerprints the live target state with each cached preview and rebuilds the plan against the
current state immediately before applying, so a preview that survived closing Settings can
never write a stale merge snapshot.

Usage, quotas and leads keep their own local files in the same config folder, never sealed
by the vault and never included in export bundles:

- `usage.sqlite` is a grow-only daily roll-up (`usage_daily` keyed by local day, server,
  project, provider, model and variant, plus `usage_sessions`, `usage_session_days`
  baselines and `usage_projects` cursors). The backend worker reads sessions in bounded
  batches and folds assistant message metadata in on a blocking thread; nothing touches
  SQLite on the UI thread. Re-syncing is idempotent and deleting a session never changes
  existing totals. Delete `usage.sqlite` (or use Reset usage history) to rebuild from the
  sessions that still exist on the server.
- `quota_cache.json` stores last-known provider quota windows. Endpoints are only contacted
  for providers switched on in Settings -> Usage, and tokens are read from the provider's own
  local sign-in, never logged or cached.
- `leads.json` stores lead briefs, child-session handoffs and declined digest suggestions.
  Lead briefs are not injected into model context; digest replies are sent as ordinary
  visible user messages.

The headless CLI commands `rchamber import` and `rchamber export` call `cli_import` and
`cli_export` in the same module. They load the local settings, workspace, connections, and
drafts read-only from the explicit config root (`RCHAMBER_CONFIG_DIR` wins, else the platform
config folder), refuse corrupt or future-version target files instead of overwriting them,
and reuse `plan`/`apply_plan`/`export_bundle_into`. Workspace and drafts reads go through the
vault policy, and drafts are only read or unsealed when drafts are opted in (`--include-drafts`
or the UI export toggle); a default export bundle contains neither `drafts.json` nor
new-session draft text. `main()` dispatches them before tracing
initialization, the single-instance listener, and eframe startup, so they never open a window
or forward to a running instance. `import` prints the plan unless `--apply` is passed;
`--json` prints one JSON object on stdout and keeps diagnostics on stderr.

RustChamber does not import the whole OpenCode session history. `AppModel::tracked_projects`
turns the local project registry into a small set of directories; the backend lists only
those directories and drops sessions older than the project's `added_at` timestamp. A fresh
install therefore starts empty, and a large old OpenCode database does not delay launch.

Each session can carry permission overrides in OpenCode. The composer shield writes a
wildcard allow rule for **allow all**, or an empty ruleset for **ask always**.

## Composer

The composer keeps a single text buffer and renders mentions inline. `@` lists files and
folders from the workspace, `/` lists server commands, `$` lists skills, and `#` lists
snippets. Attachments are prepared on a worker before the prompt is sent:

- images below 10 MiB are sent inline as base64;
- larger files and directories are passed as `file://` URIs;
- HEIC/HEIF is converted to JPEG;
- Office and ODF archives are unpacked into text and embedded images.

Prompts sent while the agent is busy are queued locally and can be reordered or edited
before delivery.

## Surfaces

- **Files** builds the tree lazily, reads directories through the server, keeps an editor
  buffer per path, and refuses to open files above the configured size.
- **Changes** parses patch text from tool output and from the session diff endpoint, keeping
  per-file additions and deletions.
- **Git** runs native `git` commands with a timeout, parses porcelain status, and exposes
  stage, unstage, discard, commit, branch, log, fetch, pull, and push.
- **Terminal** spawns a PTY with `portable-pty`, feeds bytes through a `vte` parser, and
  stores cells, colors, cursor, scrollback, and the alternate screen. Input encoding covers
  control keys, arrows, function keys, and Alt combinations.

## Extensions

An extension is a folder with `rchamber.json` and a Lua entry point. The registry lives in
the app data directory (`extensions/extensions.json`), installs are approved capability by
capability, and each enabled extension gets its own process with its own `mlua` state. The
sandbox exposes only the host functions the manifest asked for: storage, prompts, sessions,
project files, allowlisted HTTPS origins, notifications, clipboard and, when explicitly
approved, `exec`.

The UI is declarative. `rchamber-ext` defines a `Widget` tree (text, tables, charts, forms,
buttons, tabs, details and so on); extension panels, status sections and chat blocks all
return that tree. The same schema is parsed from the agent's `openui-lang` fences, so a
block written by the model and a block drawn by an extension use one renderer. Actions and
forms return a `BlockResponse`; a chat block sends it as a user message, a panel or status
section routes it back to the extension's `command` function.

The worker is the app binary re-executed with `--ext-worker`: newline-delimited JSON frames
over stdin/stdout carry calls, results, logs, effects and host calls. Host calls are
answered off the backend actor loop, so a slow HTTP request or command never stalls
sessions or prompts; the extension's Lua deadline is paused while a host call is in flight.
The app still keeps a thread-based worker for tests and as a fallback when the process
cannot start. `WorkerEvent` carries results and logs, `BridgeMessage` carries host
calls/effects from a thread worker, and `WorkerRequest::Reply` answers a process worker.
The parent treats the worker as untrusted: frames and payloads are size-limited, HTTP URLs
and `open_url` targets are revalidated against canonical origins, and every effect or host
call is checked again before a capability prompt or execution. Lua `print` and `warn` are
routed through the log frame with control characters stripped and bounded line length, so
extension text cannot forge protocol frames.
Extension instructions are appended to the prompt just before it is sent, and
`turn.finished` / `permission.asked` events are broadcast to extensions that declared them.

The signed extension store lives at `https://rustchamber.dev/extensions/index.json`, with a
detached Ed25519 `index.json.sig` and per-entry signatures over id, version and archive
digest. The app pins the public key in `rchamber-ext/src/store.rs`, enforces https (loopback
http only for local tests), refuses redirects, caps the index at 2 MiB and archives at 40 MiB,
and checks size, SHA-256 and signatures before installing. Store installs are ordinary copied
packages with a `store` source; updates replace the package in place, keep grants when the
capability list is unchanged, and return to Needs approval when new capabilities appear.
Active folder extensions are fingerprinted (path, size, mtime) twice per second while any are
present, and reload their worker after the same change is seen on two scans; idle with no
folder extensions runs no timer.

## Theme engine

Palettes come from bundled JSON theme files. Each file defines a light or dark variant; the
settings hold one of each and a brightness value interpolates between them. Text colors are
checked for contrast against their surface after alpha compositing, and corrected when they
fall below the floor. UI scale, spacing, font family, code size, terminal size, density, and
motion are applied globally from the same settings object.

The fonts are bundled: Inter, JetBrains Mono, and Instrument Serif. Icons are vector data
compiled into the binary.

## Testing

- `cargo test --workspace` covers parsing, state projection, layout math, editor behavior,
  key encoding, and theme resolution.
- `cargo test -p rchamber-ext --features test-worker` spawns the extension worker as a real
  child process and round-trips calls, host calls, storage and logs over its pipe.
- `cargo clippy --workspace --all-targets -- -D warnings` is clean.
- CI checks formatting, lints, and tests, then builds the workspace on Linux, macOS, and
  Windows. `scripts/package-linux.sh` produces the Linux release packages,
  `scripts/package-macos.sh` the macOS app bundle and disk image, and
  `scripts/package-windows.ps1` the Windows installer and portable zip used by the release
  workflow.

`RCHAMBER_SCREENSHOT=/path/out.png` runs the app off-screen, captures one frame after the
backend settles, and exits. It is used for the screenshots in this repository.

## Boundaries

The app reads provider, agent, command, and skill catalogs but does not write their
configuration. It does not bundle the OpenCode binary; the CLI is installed separately.
There is no embedded browser, no JavaScript runtime, and no silent updater. The extension
host is native: sandboxed Lua and a widget renderer, never an iframe.
