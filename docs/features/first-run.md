# First run, recovery and product tour

Use this script to verify the first-run experience manually on a clean profile and on an
upgraded profile. Automated coverage lives in:

- `crates/rchamber-api/src/probe.rs` — mock-server probe classification (ok, auth, update
  recommended, incompatible, wrong service, unreachable/timeout, Basic auth, latency).
- `crates/rchamber-api/src/process.rs` — custom binary validation (`--version` major check,
  missing and non-executable paths).
- `crates/rchamber-app/src/state.rs` — `BootOutcome`, `ProbeResult`, and `BinaryValidated`
  projection plus `BootState` request coalescing.
- `crates/rchamber-ui/src/persist.rs` — first-run fields, upgrade inference, and the
  synthetic `crates/rchamber-ui/tests/fixtures/settings-0.4.0.json` fixture.
- `crates/rchamber-ui/src/first_run.rs` — stage/gating tables, recovery variant and action
  matrices, redacted host/details, connect enable rules, URL validation and install command.
- `crates/rchamber-ui/src/tour.rs` — slide capability rules, bold/placeholder parser,
  navigation labels, tour gating and project-close rule.
- `crates/rchamber-ui/src/overlay.rs` — modal cancel reasons, entry motion, state capture.

## Isolated profile setup

Use a throwaway config folder so the real profile is untouched. `RCHAMBER_CONFIG_DIR`
relocates `settings.json`, `drafts.json`, `workspace.json`, `connections.json` and
`connection-secrets.json`.

```powershell
$env:RCHAMBER_CONFIG_DIR = Join-Path $env:TEMP "rustchamber-qa"
Remove-Item -Recurse -Force $env:RCHAMBER_CONFIG_DIR -ErrorAction SilentlyContinue
cargo run -p rchamber
```

On macOS/Linux use the same environment variable exported in the shell.

## 1. Fresh local path

1. With an isolated folder and no `settings.json`, launch RustChamber.
2. Confirm the Home empty-state is dimmed and the onboarding sheet opens at **Welcome to
   RustChamber** with two tiles and **Skip for now**.
3. Confirm focus starts on **Run on this computer**; `Tab`/`Shift+Tab` stays inside the
   sheet; `←`/`→` moves focus between the tiles; `Enter`/`Space` activates a tile; `Esc`
   skips for now.
4. Activate **Run on this computer**. The Local step shows:
   - **OpenCode CLI found** with the resolved path (or "Not found yet" with the reason).
   - **Local server ready** changing from `Starting…` to `Ready (OpenCode <version>)`.
5. When the local server is ready, the sheet advances to **You're set** with the local
   version, **Open a project**, and **Take the tour first**.
6. Activate **Open a project** (or press `Enter` on it). The Add-project dialog opens; the
   sheet closes and does not return on the next launch.

## 2. Local not ready → ready

1. Launch on an isolated profile with no OpenCode 2.x available (for example set
   `RCHAMBER_OPENCODE_BIN` to a path that does not exist, or use a clean `PATH`).
2. From Welcome choose **Run on this computer**. Confirm the checklist reports the miss and
   the waiting line; the 2 s ticker re-checks only while this step is visible.
3. Press **Check now**. The button shows **Checking…**, then the status line changes to
   **Not detected yet.** with a concrete reason and focus stays usable.
4. Confirm the OS-aware install command card (Windows: `npm install -g @opencode/cli`;
   macOS/Linux: `curl -fsSL https://opencode.ai/v2/install | bash`). Press **Copy command**
   and confirm it changes to **Copied** for about 2 seconds.
5. Open **Installation guide** and confirm the browser opens `https://opencode.ai/docs`.
6. Expand **Set a custom binary path**:
   - Click **Pick…** and choose an invalid file (or type a missing path) and press
     **Apply**. Confirm the inline error appears and the app does not reconnect.
   - Choose a real OpenCode 2.x binary and press **Apply**. Confirm the path is saved in
     `settings.json` as `opencode_binary`, the backend reconnects, the checklist turns green,
     and the sheet advances to Ready.
7. Expand **Having trouble?** and confirm the PATH / Windows shim / Flatpak hints appear.
   Go back with **Back** and confirm focus starts on the first Welcome tile.
8. With `RCHAMBER_REDUCED_MOTION=1` (or Settings → Accessibility → Reduced motion), repeat
   the modal entry and confirm no scale/fade transition or pulsing marker plays.

## 3. Six probe states (Connect step)

Point the Server URL at a local mock server or an address you control. To verify every
state deterministically, use a small local HTTP server that answers `/api/info` or
`/global/health`:

| Mock response | Expected banner and Connect behaviour |
| --- | --- |
| `200 {"version":"2.0.1"}` | "Connected in {latency} ms." — Connect enabled |
| `200 {"version":"2.3.1"}` | "Reachable. This server reports OpenCode 2.3.1; RustChamber targets 2.x — you can connect, but update one of them if something misbehaves." — Connect enabled |
| `401` or `403` with no password | "Reachable, but it asks for a password or token. Enter it above to continue." — Connect disabled until a password/token is entered; with one entered the banner says "Password will be sent to this server." and Connect is enabled |
| `200 {"version":"1.18.31"}` | "This server reports OpenCode 1.18.31. RustChamber needs OpenCode 2.x." plus "Pick a different server or use this computer." — Connect disabled |
| `200` HTML / `{"healthy":true}` without a version | "Something answered at that address, but it isn't an OpenCode server. Check the URL." — Connect disabled |
| closed port or refused connection | "Couldn't reach that address. Check the URL, that the server is running, and your network or SSH key." — Connect disabled |
| server accepts but never answers | same unreachable banner with a timeout reason — Connect disabled |

Also check:

1. Selecting a saved connection fills the URL and name and shows **Test connection**.
2. The server URL validates on blur and shows **Enter an address like https://host:4096**.
3. The password field is masked and its helper says **Saved in your OS keychain — never
   written to settings**. After Connect, check `settings.json` contains no password/token.
4. **Add SSH machine…** opens the existing validated SSH form over the sheet; save an entry
   and confirm it appears in the saved list with an `SSH` chip.
5. **Use this computer instead** saves nothing and goes to the Local step.
6. Pressing **Connect** on a reachable server saves, activates, reconnects, and reaches
   **You're set** with "Connected to {name}.".

## 4. Recovery card and retry

1. Save a server connection pointing at a mock server, activate it, then stop the mock
   server and restart RustChamber with that profile.
2. Confirm Home shows the Recovery card **Can't reach {name}** with the address reduced to
   scheme + host + port (no path, query or credentials).
3. Start the mock server again and press **Retry**. Confirm the card shows a pending
   ("Checking…" / "Retrying…") state, the backend re-probes, and the UI enters Home without
   restarting. Repeated clicks while pending are coalesced into one boot.
4. Repeat with a stopped server for each category: wrong service, incompatible (mock
   reports 1.x), auth (saved password rejected), missing connection (delete the saved
   connection while it is active), and local unavailable (invalid local binary).
5. Confirm action sets: **Retry** is absent where not listed; **Open Settings → General**
   appears for auth; **Open installation guide** appears for local unavailable; **Copy
   details** copies a redacted line (no password/token/path) for all but missing.
6. Confirm **Use this computer instead** switches the active target to the managed local
   server and resolves boot, and **Connect to a server…** opens the sheet at Connect.
7. Kill an active connection unexpectedly (e.g. stop the mock server while Ready) and
   confirm the old generic "OpenCode is not reachable" message still appears when no typed
   boot outcome exists.

## 5. Skip and Get started chip

1. On an isolated profile, press **Skip for now** on Welcome (or `Esc`).
2. Confirm Home shows its normal empty-state tiles with a **Get started** chip above them.
3. Press **Get started**. Confirm the sheet opens at Welcome; completing onboarding clears
   `onboarding_skipped` and the chip disappears once a project exists.
4. Add a project and confirm the chip never returns.

## 6. Product tour

1. Complete onboarding with **Take the tour first** (or launch with onboarding done, no
   projects, a Ready connection, and no `tour_seen_version`).
2. Confirm the tour opens over Home with **Welcome to RustChamber** and **Step 1 of 6**.
3. Verify all six slides: Welcome, Choose your models (hidden entirely when the model
   catalog is empty), Sessions, queue and context, Review before you commit, Work across
   machines (empty-state line when no saved servers exist), Open your first project.
4. Use `←`/`→`, the dots (AccessKit name = slide title with current state), **Continue**,
   and the final **Add project** button. Confirm the final CTA closes the tour and opens the
   Add-project dialog.
5. On **Choose your models**, press **Add provider** and confirm Settings opens at
   Providers.
6. Press **Skip** (or `Esc`) and confirm the tour does not return on the next launch.
7. Replay from **Settings → About → Take the tour** and from the command palette
   (`Ctrl/Cmd+K`, type `> Replay tour`). Confirm Settings closes first, replay works even
   with projects present, and the tour does not disappear because Settings was opened.
8. With a project present, open an automatic tour (reset `tour_seen_version`) and add a
   project while it is open: the tour closes and marks itself seen. Replay still ignores the
   project count.
9. Resize below 690 px wide and confirm the tour switches to one column with the preview on
   top; at 200 % scale confirm text and controls remain reachable.

## 7. Upgrade fixture

1. Copy `crates/rchamber-ui/tests/fixtures/settings-0.4.0.json` to
   `$RCHAMBER_CONFIG_DIR/settings.json`.
2. Add a project entry to `workspace.json` (or a saved connection to `connections.json`).
3. Launch. Confirm no onboarding sheet and no automatic tour appear, and `settings.json`
   is treated as onboarded (a save writes `onboarding_done: true` and
   `tour_seen_version: 1`).
4. Repeat with only the old settings file (empty object or no projects/connections):
   the profile must stay fresh and show Welcome.

## 8. Accessibility pass (manual)

1. With Narrator (Windows) or VoiceOver (macOS), open the sheet and tour and confirm the
   dialog role/name is announced, Tab stays inside, and focus returns to the previously
   focused element after Skip/Back/close.
2. Confirm Welcome tile names include title and description, dots announce the slide title
   and current state, status/error rows are not color-only, and checklist/banner changes are
   readable when focus moves to the status node.
3. Check light, dark, and high-contrast (`RCHAMBER_HIGH_CONTRAST=1`) palettes for borders,
   focus rings, and status text. Document any gap found in `docs/accessibility.md`; egui
   0.37 has no live-region announcements, so the labelled status node is the accepted
   fallback.

## Optional screenshots

`RCHAMBER_SCREENSHOT=<file>` captures a frame after startup. Use it with the isolated
profile and the fixture to review the Welcome, Local, Connect, Ready, Recovery and tour
surfaces in light, dark, and high-contrast modes. Checkpoints for startup performance are
unchanged when `RCHAMBER_PERF_REPORT` is enabled.
