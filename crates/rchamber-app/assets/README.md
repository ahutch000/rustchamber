# Bundled assets

## `integrations.json`

Curated snapshot of publicly documented third-party **remote** MCP servers.
It is compiled into `rchamber-app` with `include_str!`; RustChamber never
refreshes it over the network.

- **Source:** each provider's public documentation, linked from the `docs`
  field of every entry. Descriptions are original summaries.
- **Licence:** ships under the RustChamber project licence. The metadata is
  not copied from any third-party catalog.
- **Snapshot:** see the `snapshot` and `source` fields in the file.
- **Controls:** endpoints, transports and auth modes belong to the providers
  and can change. The docs link is always shown on the Integrations page;
  verify there before connecting.
- **Accuracy:** entries are included only when a provider documents a hosted
  remote endpoint. Regional variants (for example Datadog sites) are noted in
  the description; only the primary endpoint is listed.

### Schema

`{ "version": 1, "snapshot": "...", "source": "...", "license_note": "...", "entries": [...] }`

Each entry:

| Field | Required | Notes |
| --- | --- | --- |
| `id` | yes | Lowercase `a-z0-9-`, unique; becomes the OpenCode `mcp.<id>` key. |
| `name` | yes | Display name. |
| `category` | yes | Used for category filters. |
| `description` | yes | Short original summary. |
| `auth` | yes | `oauth`, `token`, or `none`. |
| `url` | yes | `https://` remote MCP endpoint. |
| `docs` | yes | `https://` provider documentation. |
| `tags` | no | Search keywords. |
| `token_env` | token only | Environment variable referenced as `{env:NAME}` in the config header. |
| `token_header` | token only | Header name, e.g. `Authorization`. |
| `token_prefix` | token only | Value prefix before the env reference, e.g. `Bearer `. |

Secrets and API tokens are never stored in this file and are never written
into the OpenCode config by RustChamber; token-auth entries write only an
environment variable reference.

Validation lives in `crates/rchamber-app/src/integrations.rs` and is exercised
by unit tests (`cargo test -p rchamber-app integrations`).
