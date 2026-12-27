# Zevria Privacy Policy

Last updated: November 11, 2026

Zevria is an open-source coding assistant that runs on the machine where you
launch it. **Running locally does not mean all processing stays local.** Zevria
sends information to the model endpoints and integrations used for your tasks.

This policy describes the Zevria application and installer scripts maintained in
this repository. It does not replace the privacy policies of model providers,
gateways, editors, external agents, command-line tools, or distribution services.
Their processing, retention, and use of information are governed by their own
policies and your arrangements with them.

## Information used for coding assistance

Depending on the task, configuration, and tools used, Zevria's model requests can
include:

- Prompts, conversation history, assistant responses, and context summaries.
- Images you submit, including pasted screenshots.
- Application instructions, user and project guidance, and activated skill
  instructions or resources.
- Workspace and file paths, source code, file contents, and changes read or
  produced by tools.
- Shell commands, tool arguments, command output, errors, and tool results.
- Delegated-agent reports and evidence used to prepare a combined response.

Tools can add information to later requests beyond what you initially type.
Source files, screenshots, and command output may contain credentials, personal
information, or confidential material. Do not assume such content is automatically
identified or redacted before transmission or local storage.

The terminal UI does not monitor the clipboard. On Windows, only an explicit
`Ctrl+V` in an editable TUI composer reads the system file list (`CF_HDROP`).
This can read ordinary files on local NTFS or ReFS drives outside the workspace,
such as an app's cache. Reads are bounded and read-only; network paths, devices,
alternate data streams, and reparse points are rejected. A bad entry leaves the
whole draft unchanged. Textual paths and URLs are not opened as images, and
Side Chat excerpt reads do not request the file list. FileDrop source paths are
not stored as part of the prompt or included in paste diagnostics.

Paste drafts are memory-only and not sent automatically. If submitted, images
from the clipboard become part of the conversation and its saved history, as
embedded base64. See [image input and clipboard behavior](docs/image-input.md).

## Configured model providers and supporting services

You configure the model endpoints and credentials in `models.jsonc` before model
use. An endpoint can belong to a model provider, a gateway, or a locally hosted
service. The endpoint operator receives the request content and ordinary network
metadata, such as the connecting IP address.

In addition to ordinary model requests, Zevria can make these requests:

- **Optional WebSocket prewarm:** disabled by default. Setting
  `network.prewarm = true` permits a best-effort authenticated WebSocket
  handshake for the selected mode while a session is idle, including before
  your first prompt. This contacts the configured provider and resolves its API
  key, including running a configured credential helper, at session start rather
  than waiting for the first request. The handshake sends authentication and
  configured routing headers and exposes ordinary connection metadata, but not
  instructions, tools or conversation content. HTTP-only and Anthropic profiles
  do not prewarm.

- **WebSocket keepalive:** on an open socket, Zevria sends an empty Ping after
  30 seconds without a successful client write by default, even while receiving
  output or waiting for a tool or user. `network.websocket_keepalive_seconds = 0`
  disables proactive Pings but not replies to server Pings. Keepalive sends no
  prompt and never opens or reconnects a socket in the background.

- **Responses recovery:** after a disconnect, including one reported by a relay
  during streaming, Zevria can resend the full prepared request within its retry
  budget. This replays the input rather than sending the unfinished answer back
  for continuation. Generation and provider-hosted operations may be billed again.

- **Anthropic prompt cache keepalive:** disabled by default. Setting
  `prompt_cache_keepalive: true` on an `anthropic.messages` provider allows
  extra authenticated requests to that provider during a long active response.
  Each refresh resends the **full original prompt**, including instructions,
  tools, history and attachments, with a zero output budget. It can invoke the
  credential helper and incur cache read or write charges. Refreshes stop with
  the active request; no timer runs while the session is idle. Refresh usage
  is logged separately, not added to the transcript. `prompt_cache_ttl` requests
  a cache lifetime of five minutes (default) or one hour, subject to endpoint policy.

- **Exact input-token counting:** enabled by default and used conditionally, such
  as for image-bearing or capacity-sensitive requests. Counting can send the
  prepared instructions and full input to an endpoint derived from the Responses
  URL or to a separately configured counting URL. It is not just a transmission
  of a token total. You can disable it with `input_token_count.enabled = false`
  in the provider configuration.
- **Context summarization and compaction:** automatic or user-requested context
  reduction can send conversation context to a model. If you configure a remote
  `compaction.url`, Zevria can also send context to that endpoint. No separate
  remote-compaction URL is configured by default; ordinary model-based
  summarization can still occur without one.
- **Isolated web search:** disabled by default. When enabled in `config.toml`,
  the local `web_search` tool sends the query, optional model-supplied context,
  and any configured approximate location to the configured search provider.
  It does not send the root conversation history. The provider and its search
  services may process that input. Zevria does not discover a location for you.

Your configured API key is sent for authentication to the model, token-counting,
and remote-compaction endpoints that are used. Separately configured supporting
endpoints can be on different hosts. Only configure endpoints you trust with
both your content and credentials. Authentication keys are sent only in the
`Authorization` or `x-api-key` header, not in the prompt or request body.

Requests also contain model settings and tool definitions, and may contain
response IDs, prompt-cache identifiers, or a configured session-ID header. Normal
Responses model requests send `store: false` by default. Compatibility settings
and other request types differ; for example, token-counting requests omit that
field. **These request fields are not guarantees about a provider's logging,
retention, caching, or use of data for training.** Review the policies of every
provider and gateway you use. Zevria does not control their processing locations
or deletion practices.

See [provider configuration and compatibility](docs/responses-compatible.md) for
endpoint and feature settings.

## External programs and editor integrations

Zevria's command tool runs programs with the operating-system permissions of the
Zevria process. Commands can read files outside the workspace, access inherited
environment variables, and contact external services. Tool output can enter the
model context and saved history. **Zevria does not provide an operating-system
sandbox.** Plan and Explore restrictions are not security isolation.

On Unix, the default command environment captures exported variables from one
login-shell startup per process and reuses them for non-login commands. This can
run your trusted shell profiles at session start, before the first command. The
capture runs the current Zevria binary's private environment exporter, with
bounded output/time; captured variables remain in memory and are not written to
transcripts or logs. Profile exports can include credentials and are available
to subsequent commands, just as inherited variables were before. Set
`command.shell_environment = "login"` to restore a login shell for every command;
Windows command-environment selection is unchanged.

An explicitly configured `api_key` command in your user-owned `models.jsonc`
also runs a local program with Zevria's privileges and inherited environment. It
runs directly without a shell, with closed stdin and the `models.jsonc` directory
as its working directory. Only configure trusted, non-interactive helpers: they
can read local files or contact external services, and are not sandboxed. Their
stdout supplies the authentication key; stdout/stderr and runtime are bounded,
and timeout/cancellation kills the process tree. Zevria holds generated keys only
in memory, sharing a timed cache within the session and refreshing once on HTTP
401 (except for best-effort Anthropic cache keepalives, which do not retry).
It never writes those keys or helper stdout to transcripts or logs. Errors
can include a bounded, URL-scrubbed stderr excerpt, so helpers must not print
secrets to stderr. Arguments are omitted from Debug output and errors but remain
part of the helper configuration on disk. See
[command-provided API keys](docs/responses-compatible.md#command-provided-api-keys).

Ensemble workflows launch configured ACP agents as local subprocesses. Workers
can receive task input, workspace information, supported image attachments, and
follow-up feedback. Their reports and selected evidence can be sent to the model
that synthesizes the combined response. External agents may use their own
credentials, provider connections, tools, and storage. They can inherit process
environment variables. The default ensemble configuration includes third-party
adapters invoked through `npx`, which may download packages when launched. These
programs' behavior and privacy practices are separate from Zevria's own provider
configuration. See [ensemble workflows](docs/ensemble.md).

When you run Zevria as an ACP agent, the connected editor or client sends prompts
and receives responses and tool activity, which can include file contents and
changes. Clients can also access saved sessions exposed by the ACP interface.
The ACP frontend does not request client permission before executing tools. Only
connect clients you trust with the workspace and its history. See
[ACP integration](docs/acp-agent.md).

## Local storage and diagnostics

Zevria saves data locally to support configuration, conversation continuity,
resume, recovery, and troubleshooting. Common locations are:

| Location | Information it can contain |
| --- | --- |
| `~/.zevria/config.toml` and `~/.zevria/models.jsonc` | Settings, provider endpoints, and literal API credentials or local credential-helper commands/arguments (not generated keys). `ZEVRIA_CONFIG` selects another configuration file and its sibling `models.jsonc`. |
| `<workspace>/.zevria/sessions/` | Root conversation history, Plan approvals and reserved Build IDs, handoffs, reviews and fixes, submitted images, skill activation records, tool calls and results, model settings, and provider replay data. |
| `<workspace>/.zevria/side-chats/` | Frozen settings, parent-prefix references, local messages, excerpts, images, provider replay and shared snapshots of referenced parent history. |
| `<workspace>/.zevria/subsessions/` and `<workspace>/.zevria/ensemble-sessions/` | Histories of delegated subtasks and native ensemble workers. |
| `<workspace>/.zevria/agent-runs/` and `<workspace>/.zevria/plans/` | Ensemble evidence, worker journals and diagnostics, and generated plans. |
| `~/.zevria/logs/zevria.log` | Operational logs, errors, paths, request or response identifiers, usage information, and other diagnostic details. The directory and log level are configurable under `[log]`; `RUST_LOG` overrides the configured level. |

Here `~` means the local home directory resolved by Zevria. Windows, Linux, and
macOS use the same six workspace state directories directly under
`<workspace>/.zevria/`. Older Windows state under `<workspace>/.zevria/windows/`
remains on disk but is not read or migrated automatically. See the
[optional offline transfer](docs/windows.md#optional-offline-transfer-of-legacy-windows-state).
External agents can create additional files elsewhere.
Builds with the optional cache-diagnostics feature can also write local
fingerprints and request/cache metadata beside session history.

Skill activation records retain instruction bodies even after a skill is revoked;
revocation does not erase saved history. Application and file guidance are not
saved as engine instruction records, but conversation text and summaries can
quote them. See [guidance](docs/guidance.md) and [skills](docs/skills.md).

**Zevria does not encrypt configuration, history, or log files at the application
level.** Submitted images are embedded as base64 in saved history; base64 is not
encryption. Worker journals and diagnostics can also contain sensitive prompts,
messages, tool inputs and outputs, or images. Limited diagnostic redaction is
not a general secret scrubber. Protect these locations from unauthorized access,
accidental commits, backups, and synchronization to services you do not intend
to receive them.

Zevria has no built-in first-party analytics or automatic crash-report upload
service. Application logs, panic messages, and cache diagnostics are written
locally rather than automatically uploaded to the maintainers. This does not
prevent configured providers, external agents, commands, or other software from
making their own network requests.

## Retention and deletion

Saved conversation histories, worker artifacts, and the application log file do
not have a general automatic age-based expiry. They may remain until you remove
them. Summarizing model context or starting a new conversation does not erase
previously saved history.

Editing a parent can retain old messages (including tool results, images and
provider data) in `side-chats/<root-id>/snapshots/`. Several Side Chats may
need the same snapshot. These files are history, not disposable caches. Back up
and restore the entire `side-chats/<root-id>/` directory together with
`sessions/<root-id>.jsonl`; use the same access controls for both. A Side Chat
file by itself is not a complete backup. Stop old writers before switching to
ZT3. Older transcripts are neither read nor automatically converted.

An interrupted first save of an older draft can leave extra parent history
in a snapshot. After a successful dependency check, writable startup can
remove unreferenced snapshots and trim unreferenced suffixes. Read-only
inspection and failed checks do not perform this cleanup. This is not secure
erasure and does not remove any referenced history.

To delete Zevria's workspace history and generated artifacts, first stop **all
sessions and workers using that workspace** and back up any state you want to
keep. Run `zevria clean` from the workspace. **It deletes `sessions/`,
`subsessions/`, `ensemble-sessions/`, `agent-runs/`, `plans/`, and `side-chats/`
directly under `<workspace>/.zevria/` without confirmation**,
even if another OS created them.

Older `.zevria/implementations/` files can contain sensitive summaries, paths and
command output. Zevria does not read, migrate or clean them. Remove them manually
if appropriate. Plan and Build transcripts now carry the link; selective deletion
can break routing or make an already-used reservation appear retryable.

This cleanup does not remove legacy `.zevria/windows/` data, global configuration
or logs, skills, other unlisted files, external agents' separately stored
records, or backups. Remove those separately if needed. It is ordinary filesystem deletion, not a secure-wiping
facility. Deleting local data does not delete copies already received by
providers, gateways, clients, or other services; use those services' deletion
processes separately.

## Your choices and security

- Choose endpoints, providers, agents, and ACP clients whose privacy practices
  meet your needs before submitting sensitive information.
- Review prompts, screenshots, guidance, skills, and tool-accessible material.
  Keep credentials and private history out of version control and shared logs.
- Leave `[web_search]` disabled in `config.toml` to avoid sending search queries
  and model-supplied context to a separate search profile. Exact token counting
  and remote compaction can be disabled in the provider configuration. None of
  these choices makes ordinary model requests local or offline.
- Use HTTPS/WSS endpoints for encrypted transport. Zevria also accepts HTTP/WS
  endpoints, so encrypted transport is not enforced for every configuration.
- Use an appropriately restricted OS account, container, VM, or sandbox when
  filesystem, credential, or network isolation is needed.
- To stop new local work, cancel active tasks, exit Zevria, and stop external
  agents or tool processes. This cannot recall information already sent or ensure
  that a remote service stops processing it.

## Installation and third-party hosting

The repository's installer scripts contact GitHub to resolve a selected release
and download release archives and checksums. Installing through a package manager,
building from source, or launching package-based agent adapters can also contact
the relevant hosting services or package registries. Those services receive
ordinary download/request metadata under their own privacy policies. This is
separate from Zevria's model requests and local diagnostics.

## Questions and policy updates

For questions about this policy or Zevria's own data handling, contact the
maintainers through the
[Zevria issue tracker](https://github.com/liukaizheng/zevria/issues). GitHub issues
are public: do not include API keys, confidential code, sensitive personal
information, or unredacted logs and histories. If confidential handling is needed,
ask for a private contact method before sharing details.

Changes to Zevria's data handling will be reflected in updates to this file and
its last-updated date. For information already sent to a third-party service,
contact that service about its privacy and retention practices.
