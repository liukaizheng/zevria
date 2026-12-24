# MCP servers

Zevria connects interactive root sessions to Model Context Protocol (MCP) servers over **stdio** or **Streamable HTTP** using `rmcp` 3.11.0. A server can expose model-callable tools, readable resources and URI templates, and prompts you can run yourself. Explore and Build subtasks and native Ensemble workers do not inherit these connections or their tools.

## Configure a server

Both `mcp.toml` files are optional. Zevria does not create them on first run.

- **Global settings (`config.toml`):** Optional `[mcp]` in `~/.zevria/config.toml` (or `$ZEVRIA_CONFIG`) sets defaults, the output budget, and the master switch. `enabled = false` stops **all** sources, including ACP. Invalid `[mcp]` settings are an error, not a fallback to defaults.
- **Global servers:** `~/.zevria/mcp.toml`, beside the resolved main configuration and `models.jsonc`. With `ZEVRIA_CONFIG=/x/work.toml`, use `/x/mcp.toml`. Main files in one directory share this file. Define each server directly as a top-level `[<name>]` table. Invalid global `mcp.toml` is an error, not a fallback to defaults.
- **Project servers:** `<startup-workspace>/.zevria/mcp.toml`, using the same top-level `[<name>]` table format. No Git-root search or following shell directory changes. Use a regular, unlinked file of at most 1 MiB. When the workspace is your home directory the default file counts only as global. Do not alias the files. Invalid project configuration loads no project entries but leaves global servers available.

**Migration:** `config.toml` accepts only global `[mcp]` settings (`enabled`, timeouts, `max_output_bytes`) and rejects `[mcp.servers.*]`. Move server definitions to sibling `mcp.toml` as top-level `[<name>]` tables, and remove any old `mcp.servers.` prefix from existing `mcp.toml` files (moving `[mcp]` settings back to `config.toml`). Check for duplicate names before combining files; do not overwrite existing entries. Keep the master switch and restrictions, and protect credentials (e.g. mode `0600`). There is no migration or fallback at runtime.

### Share project servers

For example, commit this to `.zevria/mcp.toml` without credentials:

```toml
[docs]
command = "./bin/docs-server"
plan_mode = "none"
```

**Project servers load automatically.** There is no approval step. Enabled
servers can run commands and credential helpers with your OS permissions or
contact remote endpoints on the first prompt, on explicit connection or during
live discovery. Check `.zevria/mcp.toml` and the programs it references before
using a new checkout. `zevria mcp list` shows the effective sources offline.

A project definition replaces the entire same-name global definition without
inheriting credentials, arguments or permissions. `zevria mcp disable docs`
edits only the project file and keeps global `docs` masked. The change can be
shared via Git. Removing the project entry restores its global counterpart.
Other global names still work; toggling one writes only global `mcp.toml`.

Start or reopen a session for the first MCP configuration. Sessions already
using MCP can adopt external changes with idle `/mcp` → `R` (Desktop: Reload).
Edits are not broadcast to other running sessions.

### Global example

For guided setup, ask “Add the `notes` MCP server at
`https://notes.example.org/mcp`.” The built-in `mcp-setup` skill needs no
installation, just like the built-in `skill-creator`. Invoke it explicitly
with `$mcp-setup` in the TUI or `_zevria/skills/invoke` with `name: "mcp-setup"`
in ACP. See [built-in skills](skills.md#get-started-with-the-built-ins).

The skill guides the model through edits, access changes, diagnosis, or
migration from clients such as Claude, Cursor, and Codex. A project `.mcp.json`
is not active configuration. Treat imports as data, not permission to run a
command, use a credential helper, or contact an endpoint. The skill checks
configuration offline first and reports live discovery separately for the
named, authorized, enabled targets. This is guidance, not a runtime importer
or a security guarantee. To adopt changes, use idle `/mcp` → `R` in a session
already using MCP, or start a new session for the first configuration.

Optional global settings in `~/.zevria/config.toml`:

```toml
[mcp]
enabled = true
startup_timeout_seconds = 30
tool_timeout_seconds = 120
max_output_bytes = 262144
```

Global server definitions in `~/.zevria/mcp.toml`:

```toml
[catalog]
command = "/path/to/catalog-mcp"
args = ["--stdio"]
cwd = "."
env = { CATALOG_PROFILE = "work" }
plan_mode = "read_only"

[notes]
transport = "http"
url = "https://notes.example.org/mcp"
headers = { "X-Workspace" = "engineering" }
bearer_token = { command = "./mcp-token", args = ["notes"], timeout_seconds = 15, refresh_interval_seconds = 300 }
plan_mode = "none"
plan_tools = ["search_notes"]
```

Names use 1–48 lowercase ASCII letters, digits, hyphens, or underscores. Do not start or end with punctuation or use `__`. Zevria infers the transport from `command` or `url`; use only one transport's settings. Stdio runs the executable directly, not through a shell, and resolves relative `cwd` from the startup workspace. HTTP connections do not follow redirects. Use HTTPS for credentials except on a trusted loopback endpoint.

A bearer token or custom header can be a literal string or a helper command. Helpers run without interaction or shell interpolation; relative executable paths resolve next to the `mcp.toml` defining the server. A helper prints a single UTF-8 HTTP header value to stdout. Zevria bounds the output and runtime, caches successful values for the configured interval, and retries once with refreshed command credentials after HTTP 401. Use `bearer_token` without the `Bearer ` prefix, or a custom `Authorization` header, not both. URLs in the inspector omit paths and query strings, and credentials, environment values, and stdio arguments are not included in inspection output. A server's own results or diagnostics can still contain sensitive material.

Use `enabled = false` to keep a server in configuration without starting it. Enabled servers validate at session open and connect lazily on the first prompt (or on demand from `/mcp`) so creating and resuming sessions stays fast. An unavailable optional server is reported as a diagnostic notice and in the inspector; `required = true` rejects prompt turns until the server connects or is disabled. Set individual startup and tool timeouts on a server to override the global defaults. Text results share the configured byte budget; supported images are checked and prepared separately using Zevria's image pipeline. Oversized and unsupported results may be truncated or replaced with a notice.

## Build and Plan access

Build can use all enabled tools from connected servers, subject to `enabled_tools` and `disabled_tools`. Those lists and `plan_tools` use **original server tool names**, not the provider-facing names. An explicit disable wins over any allow-list. Plan applies the following per-server policy:

| `plan_mode` | Tools available in Plan | Resources and explicit prompt invocation |
| --- | --- | --- |
| `read_only` (default) | Tools with `readOnlyHint: true` and no `destructiveHint: true`, plus exact `plan_tools` entries | Available |
| `none` | Only exact `plan_tools` entries | Unavailable |
| `all` | All enabled tools | Available |

The hints come from the server and are not enforcement or a sandbox. A stdio server or credential helper has the process's OS permissions. A remote server receives the arguments and resources you ask it to process. Connect only to servers you trust; use an explicit Plan allow-list if you do not trust their annotations. Stage changes in tool catalogs take effect at an idle or turn-start boundary. If a connection dies, subsequent calls are denied.

## Inspect, read, and run

- **`/mcp`** opens the inspector. It shows connection state (including `Pending` before the first prompt), transport, and the tools, resources/templates, and prompts each server advertises. It can be opened during a turn; reload, reconnect/connect, and enable/disable require an idle session. TUI controls: `j`/`k` or arrows to move, `Enter` to inspect, `Tab` to switch sections, `Space` to toggle, `r` to connect/reconnect, `R` to reload, and `Esc` to go back. A session started without MCP servers needs a new session to adopt its first configuration.
- **Resources** are available to the model through `mcp_list_resources` and `mcp_read_resource`. The read call takes a server name and a concrete URI, including one expanded from a template. Zevria sends the URI to that server; it does not open files or download links based on the URI itself.
- **Prompts** are user-controlled. In the Prompts tab, select a prompt, fill its arguments, and run it. You can also type `/prompt notes:summarize topic="release notes" format=short` (even on the first turn before MCP connects; `/prompt` completion populates once MCP connects). Quotes protect spaces; `\"` and `\\` escape quotes and backslashes inside a quoted value. The expansion enters the conversation as a normal user prompt with its server/name provenance, not as an assistant or developer message.

## CLI without model configuration

```sh
zevria mcp list [--json]
zevria mcp inspect <name> [--json]
zevria mcp test [<name>] [--json]
zevria mcp enable <name>
zevria mcp disable <name>
```

`list` validates and summarizes MCP configuration without contacting endpoints
or running servers or credential helpers. `inspect` and `test` perform live
discovery, then disconnect. They can start a process, contact an endpoint, or
run a credential helper, but they don't call tools or prompts and never start
disabled servers. `inspect` is scoped to the named server; its exit status can
be zero for a disabled target, so check the selected connection state. Use
`test <name>` for a scoped readiness check; `test` returns nonzero for failed
connections. These commands resolve the main file path, read optional `[mcp]` from it when present, and neither create `config.toml` nor read or create `models.jsonc`.

## ACP and caching

Interactive ACP clients may supply `mcpServers` to `session/new`, `session/load`, or `session/resume`. Stdio and Streamable HTTP are supported; legacy SSE is rejected. Delegated servers are session-local, must use distinct names, and never write either `mcp.toml`. Supply the delegation again on a later load or resume. See [ACP agent](acp-agent.md) for the trust boundary.

Without effective or delegated servers, Zevria registers no MCP resource helpers and leaves the existing instruction and tool bytes unchanged. With MCP active, the fixed instructions contain no server names, tool names or server-supplied instructions. Zevria pins the initial tool list for the active history window; newly discovered or revised tools are appended as additional declarations. Providers configured for inline declarations keep the top-level tools unchanged; provider compatibility modes that fold declarations into top-level tools cannot preserve that part of the wire prefix. Server instructions and revocations are separate ordered records. Disabling a tool changes execution permission immediately at the boundary; it does not rewrite past declarations. Compaction can install a new initial list.
