# Platform appetite: themes, policy, connect links, table and workbook diffs

Shipped behavior for the platform/appetite work package.

## Theme import (THEME-01)

Settings → Appearance → **Import theme…** reads a VS Code-style color theme
file (`.json` or `.jsonc`, up to 512 KiB) with a native file picker. Comments
(`//`, `/* */`) and trailing commas are accepted; files with missing required
keys or invalid colors are rejected with an inline error next to the button.

- Required: `colors` object with valid `editor.background` and
  `editor.foreground` colors, and `type` of `dark` or `light` when present
  (otherwise the variant is inferred from the background luminance).
- Read: `editor.background`, `editor.foreground`, sidebar/panel surfaces,
  border/focus/selection/hover colors, button/link accent colors, editor error/
  warning/info and git decoration colors, diff backgrounds, markdown link
  color, and `tokenColors` (array or object form; scopes for comment, keyword,
  storage, operator, string, numeric constant, function, type/class, variable,
  property, punctuation and invalid).
- Each import writes a native pair `themes/user-<slug>-dark.json` and
  `themes/user-<slug>-light.json` in the RustChamber config folder and selects
  both in the Appearance theme pickers. The matching variant keeps the imported
  surfaces; the companion variant uses RustChamber's opposite-variant surfaces
  with the imported accent, status, syntax and diff colors and is named
  `<name> (derived light|dark)`. Re-importing the same name overwrites the pair.
  No network access is used.

## Enterprise policy (POLICY-01)

A read-only `policy.json` is read at startup from:

| Platform | Path |
| --- | --- |
| Windows | `%ProgramData%\RustChamber\policy.json` |
| macOS | `/Library/Application Support/RustChamber/policy.json` |
| Linux | `/etc/rustchamber/policy.json` |

`RCHAMBER_POLICY_PATH` overrides the path (used by tests and portable setups).
A missing file means no managed policy. Maximum size 64 KiB.

Fields (all optional):

| Field | Managed behavior |
| --- | --- |
| `organization` | Advisory label only; shown in the Settings managed badge and the policy section. |
| `allow_network` | `false` blocks saving, probing, or using remote endpoint and SSH connections. Saved entries remain visible but locked so they can be removed; the app starts on the managed local server. |
| `allow_ssh` | `false` blocks saving, probing, or using SSH connections. |
| `allowed_extensions` | When present, only these extension ids (case-insensitive) may be installed, enabled, approved, updated, or shown. An empty list allows none. |
| `allow_local_extensions` | `false` disables folder/archive extension installation. |
| `opencode_binary` | Pins the OpenCode binary path; the first-run custom binary field becomes read-only and the backend rejects other paths. |

Fail-closed rule: if the file exists but is unreadable, larger than the limit,
not UTF-8, not valid JSON, or has a wrong field type, the policy is treated as
invalid and **fails closed**: `allow_network=false`, `allow_ssh=false`,
`allowed_extensions=[]`, and `allow_local_extensions=false`. `opencode_binary`
cannot be inferred from a corrupt file, so it remains unset and the startup
warning explains the state. Every active policy field is logged once at
startup through tracing; the policy file path and organization are shown in
Settings → About.

## Server connect links (DELLINK-01)

Format:

```
rchamber://connect?url=<percent-encoded URL>[&label=<name>][&token=<secret>]
```

- `url` is required. Only `https`, or `http` for loopback and private-network
  hosts, is accepted. Accepted private/loopback hosts: `localhost` and
  `*.localhost`, `127.0.0.0/8`, `::1`, RFC 1918 IPv4 ranges, IPv6 unique-local
  (`fc00::/7`) and link-local ranges, and IPv4-mapped equivalents. Plain HTTP
  to public hosts is refused. Target URLs must not contain userinfo, query
  strings, or fragments.
- `label` is optional display text (up to 80 characters, no control chars).
- `token` is optional server authentication. It is accepted only as this
  parameter, stored only in memory until confirmation, never displayed,
  logged, or included in errors, and saved through the existing connection
  secret flow (OS keychain when available, with the existing honest inline
  fallback).
- Any other parameter (`header`, `authorization`, `password`, etc.) is refused.
  Links are capped at 4096 bytes and URLs at 2048 bytes.

Links are accepted from CLI arguments (`rchamber rchamber://connect?...`), the
single-instance forwarder, and OS scheme registration (the existing `rchamber`
scheme handlers, which pass links as arguments). Clicking a link opens a
confirmation sheet that shows the origin, full URL, label, whether a token is
present (never its value), and the result of `rchamber_api::probe`. **Saving is
disabled** for unreachable, wrong-service, or incompatible results; a
reachable server, update-recommended server, or auth-required server can be
saved. Confirming saves or updates the matching saved endpoint (reusing an
existing entry with the same URL) and **never auto-connects**. With managed
policy `allow_network=false`, connect links are refused with a warning and no
probe is sent.

## Workbook cell diff (EXTRA-01)

Native diffs for `.xlsx`, `.xls`, `.xlsb`, and `.ods` files open a cell-level
view instead of the binary hex placeholder. Both blobs are read with
`calamine` (16 MiB / 20,000 stored-cell cap; the view reports truncation and
offers **Show raw diff**).

- Sheets are matched by name. Added/removed sheets mark every cell as
  added/removed; common sheets list added, removed, and changed cells by A1
  coordinate with before → after values.
- Values compare the displayed/cached value. Formulas also compare formula
  text, so a formula edit is detected even when the writer stored no cached
  result; pure cached-value recalculations with the same formula also show as
  changed cells. Blank cells and formatting-only changes are ignored.
- Unchanged sheets collapse to a single line. If a blob fails to parse, the
  binary view with hex preview remains as the fallback.

## Delimited table viewer (EXTRA-02)

`.csv`, `.tsv`, `.tab`, and `.psv` files open in the native table viewer:

- Delimiter sniffing across the first 20 non-empty lines (quote-aware),
  choosing comma, tab, semicolon, or pipe with consistency and extension
  fallback. Parsing supports quoted fields, escaped quotes, embedded newlines,
  CRLF, BOM, and ragged rows padded to the widest row.
- Guards: 4 MiB read cap (partial trailing line dropped), 500 preview rows,
  200 columns, with visible notices when truncated.
- Sortable columns (toggle ascending/descending by column chip) and a text
  filter across all cells. Column stats show non-empty and distinct counts plus
  numeric count/min/max/distinct when the column is fully numeric (stats cover
  the loaded rows, not hidden rows beyond the cap).
- Cell selection uses the existing viewer selection pipeline: attaching to chat
  produces a fenced CSV block with provenance (`CSV · path · rows x–y`,
  including active filter/sort notes). Stats and controls do not claim to cover
  rows beyond the caps.

## Submodule pointer summary (EXTRA-03)

Native diffs detect gitlink entries (mode `160000`). The Changes surface shows
the submodule path, old/new short SHAs, and commit subjects looked up locally
with `git log -1 --format=%s` in the submodule (falling back to the
superproject). Subjects that are not available locally (uninitialized
submodule, commit not fetched, remote/SSH workspaces) stay as a short SHA with
an honest note. Dirty worktree submodules are marked. Raw
`-Subproject commit` lines are replaced by this summary; the whole pointer is
staged or unstaged from the file header.
