# Native Claude: Anthropic Messages

Zevria includes a native `anthropic.messages` wire adapter alongside
`openai.responses`. Choose the protocol **per provider** in `models.jsonc`.
Different roles and `/model` selections can use different protocols in one root;
Explore and Builder children get independent runtimes for their selected profile.
This is not Claude Code: the ensemble agent named `claude` runs Claude Code over
ACP, with its own installation and authentication. See [ensemble.md](ensemble.md).

## Configuration

`models.jsonc` (keep literal credentials private):

```jsonc
{
  "providers": {
    "anthropic": {
      "protocol": "anthropic.messages",
      "base_url": "https://api.anthropic.com/v1/messages",
      "api_key": "replace-with-api-key",
      // "auth": "bearer", // default: "x-api-key"; gateways/OAuth tokens
      // "session_id_header": "X-Conversation-ID",
      "prompt_cache_ttl": "5m",
      "prompt_cache_keepalive": false,
      "compatibility": {
        "system_messages": true,
        "inline_tools": true,
        "eager_tool_input_streaming": true,
        "strict_thinking_binding": false
      },
      "beta_headers": [],
      "input_token_count": {
        "enabled": true,
        "derive_url": true,
        "request_timeout_seconds": 30
      },
      "models": {
        "claude-opus-5-5": {
          "context_window_tokens": 1000000,
          "max_output_tokens": 64000,
          "retained_user_tokens": 20000,
          "reasoning_levels": ["low", "medium", "high", "xhigh", "max"],
          "thinking_display": "summarized",
          "refusal_fallback": "default"
        }
      }
    }
  }
}
```

The generated template includes this Claude example. Confirm the model, limits,
and features with your endpoint; Zevria does not discover capabilities. All five
roles remain required in `config.toml`, even when every role uses the same model:

```toml
[modes]
build = { provider = "anthropic", model = "claude-opus-5-5", reasoning_level = "high" }
plan = { provider = "anthropic", model = "claude-opus-5-5", reasoning_level = "high" }
review = { provider = "anthropic", model = "claude-opus-5-5", reasoning_level = "high" }
explore = { provider = "anthropic", model = "claude-opus-5-5", reasoning_level = "medium" }
builder = { provider = "anthropic", model = "claude-opus-5-5", reasoning_level = "high" }
```

The provider key and exact model key are stable, case-sensitive replay identities.
Omitting `protocol` means `openai.responses`, not auto-detection. Schemas are
strict: Responses-only `supports_websockets`, `compaction`, and
`reasoning_summary_level` are not accepted on Messages providers/models. Messages
sessions can still use the [isolated `web_search` tool](responses-compatible.md#isolated-web-search)
when a Responses search profile is configured.

`max_output_tokens` is required and positive. The default `input_token_limit` is
`context_window_tokens - max_output_tokens`; an explicit limit cannot exceed that
ceiling. Context, retained-user budget, reasoning-set uniqueness, network and
session-header validators also apply. `none` and `minimal` are rejected for
Messages models. Credentials accept a literal string (without interpolation) or
an explicit non-interactive `api_key` command object. The shared
[command-provided API key contract](responses-compatible.md#command-provided-api-keys)
also applies to Messages, including lazy execution, timed caching, and one
refresh-and-repeat on HTTP 401 without a recovery attempt or restart.
Transient helper failures enter completion recovery as `credential_helper`;
terminal failures stop immediately, and both surface and log the redacted diagnostic.
`base_url` must be a full HTTP(S) Messages endpoint, not just a host root.

Gateway-specific `additional_params` are allowed except Zevria-owned fields:
`model`, `messages`, `system`, `tools`, `tool_choice`, `stream`, `max_tokens`,
`thinking`, `output_config`, `cache_control`, `fallbacks`, `temperature`, `top_p`,
`top_k`, `context_management`, `prompt_cache_ttl`, and `prompt_cache_keepalive`.
Beta entries must be nonempty HTTP tokens.

## Wire contract and gateways

The adapter uses raw HTTP, not an SDK or a Responses translation gateway:

- completion: `POST {base_url}`, JSON with `stream: true`;
- counting: `POST {base_url}/count_tokens`, unless explicitly overridden;
- headers: `anthropic-version: 2026-10-21`, `content-type: application/json`,
  `accept: text/event-stream`, and `x-api-key` by default;
- `auth: "bearer"` instead sends `authorization: Bearer <resolved api_key>`;
  both modes apply a sensitive auth header on each exchange, not in client
  defaults, so completion and `count_tokens` requests observe rotated keys;
- an optional configured session header carries the persistent conversation ID;
  authentication and transport headers cannot be overridden through this option;
- `anthropic-beta` is the deduplicated union of `beta_headers` and implied betas.

The endpoint must emit `message_start`, `content_block_start`,
`content_block_delta`, `content_block_stop`, `message_delta`, and `message_stop`
SSE events. Ping events are accepted but do not reset the inactivity clock.
Text, thinking, signature, partial tool JSON, and citation deltas are accumulated.
Unknown **blocks** survive in native replay; unknown **deltas** fail closed rather
than corrupt a signature or tool input. There is no WebSocket or server-side
continuation. Sampling parameters are deliberately never sent under this wire
version.

## Effort and thinking display

Every completion sends adaptive thinking and `output_config.effort`.
`low`, `medium`, `high`, `xhigh`, and `max` map one-to-one from the selected
`reasoning_level`. The per-model `thinking_display` is `summarized` (default),
`omitted`, or `updates`. `updates` implies
`thinking-display-updates-2026-08-18`. Readable thinking streams as reasoning
previews. Omitted display can still produce an empty thinking string with a
signature; it must not be discarded or trimmed.

## Prompt caching

Zevria always marks the following cache breakpoints. Remove the obsolete
`compatibility.prompt_caching` key from older catalogs; either value is now a
configuration error.

1. The single system text block containing `ModelRequest.instructions`. Tools
   render before it and share this stable cached prefix.
2. The last non-thinking block of the final message. This breakpoint moves on
   each new turn; no marker is placed on a thinking/redacted-thinking block.

Top-level tools retain the window's persisted Initial order, not a new allow-list
filter on each request. Changes append inline additions at their recorded history
positions. Routing IDs, retry data, and other per-request metadata never enter
system/tools/messages. Cache eligibility still depends on the endpoint's
minimum-length, model, and lifetime rules; a short prompt need not yield a hit.

The following optional settings apply to **every model of one provider**. Put
both next to `models`, not inside a model, `compatibility`, or `additional_params`.
They require an explicit `"protocol": "anthropic.messages"`.

- `prompt_cache_ttl`: `"5m"` (default) sends the original
  `"cache_control": {"type":"ephemeral"}`. `"1h"` adds `"ttl":"1h"` to both
  markers. The longer lifetime can increase cache write prices. Neither setting
  is sent as a top-level API parameter.
- `prompt_cache_keepalive`: `false` (default) makes no extra requests. Set to
  `true` only if the endpoint supports concurrent, [zero-output Messages
  requests](https://platform.claude.com/docs/en/build-with-claude/prompt-caching#pre-warming-the-cache).
  This is independent of WebSocket prewarm and ping settings.

While a completion is streaming, Zevria schedules a refresh 40 seconds before
expiry: after 260 seconds for `5m` or 3,560 seconds for `1h`, measured from
request dispatch, not from the end of generation. A valid `message_start` must
arrive first. The same prepared prompt is sent to the same endpoint with
`max_tokens: 0`, `stream: false`, and `Accept: application/json`. A hit can cost
a cache read, and a miss can cause a **full cache write**. A successful refresh
starts the next interval at its own dispatch time.

A missed deadline, HTTP or credential failure, 20-second timeout, unexpected
response, or insufficient cache hit stops refreshes for this attempt without
retrying the refresh or interrupting the main stream. Completion, cancellation
or retry drops the old timer and any pending refresh. No refresh runs between
calls, during tools, while awaiting user input, or for token counting.
Refresh usage is logged separately rather than counted in the main response.

Each terminal SSE response logs an INFO record with `input_tokens`,
`cache_creation`, `cache_read`, `output_tokens`, `served_model`, `stop_reason`,
`upstream_request_id`, `stripped_thinking_turns`, `cache_ttl_seconds`, and
`keepalive_count`. Verify growing cache reads
on repeated, sufficiently long prompts. Canonical usage counts total input as
ordinary input + cache creation + cache read, with cached tokens = cache read.
Cache creation is also logged separately, not confused with cache reads.

## Preserved thinking and binding

Native ledgers retain raw assistant blocks, including all signature bytes,
redacted thinking, unknown blocks and their order. A replay is native only when
**both** its source profile and protocol match the destination.

Thinking is bound to the preceding system, tools and conversation. The adapter
stores a versioned, length-prefixed SHA-256 binding over canonical JSON, excluding
cache-control markers. At each historical assistant position it compares the
actual projected prefix to the saved binding. A match preserves thinking
verbatim. A mismatch sends only that turn's text/tool-use blocks, not its
thinking, redacted thinking or unknown opaque blocks.

This intentionally loses reasoning continuity after keep-tail compaction,
Plan/Build instruction changes, folded top-level tool changes, or edited
file guidance/skills on resume. A prefix-sharing summary preserves historical
thinking: it keeps system/tools and ordered directives/additions unchanged, then
appends its user instruction. Effective inline additions do not rewrite bindings
of earlier assistant turns. It does not alter the saved ledger: switching
back to an unchanged original prefix can restore its original thinking. New
post-compaction responses bind to the new history and replay normally.

A specific HTTP 400 saying thinking is “bound to a different conversation”
triggers one WARN-logged retry with all historical thinking removed (unless
`x-should-retry: false` forbids it). It shares the recovery controller and attempt
cap, recomputes the binding, and never repeats tool work.
A second mismatch is terminal.

For CI-style live checks, opt into `compatibility.strict_thinking_binding: true`.
It adds `thinking-binding-controls-2026-08-01` and
`thinking.block_binding.prefix_mismatch_behavior: "error"`. Nonempty
`input_transformations` are logged at WARN so silent upstream repairs are visible.
No live API tests run as part of the local test suite.

## Ordered directives and compatibility

Typed developer/request directives project as mid-conversation `role: "system"`
messages. They follow a user message and are last or precede an assistant turn.
Pending directives defer past the next user message as necessary; adjacent
same-role messages and consecutive directives merge deterministically.
Raw generic `Message::System` input is rejected, never lifted into the prefix.

For models without system-message support (for example Sonnet 5, Opus 4.6/4.7,
Sonnet 4.6, Haiku 4.5), set `compatibility.system_messages: false`. Directives
then become text blocks in the adjacent user turn, with weaker authority. Tool
results always precede other user content, including these directive blocks.

## Tools and eager inputs

Client tools render the request's explicit `{name, description, input_schema}`
declarations without `strict` or host-only annotations; schemas include optional
fields. The provider runtime does not read the registry or filter declarations by
the engine call allow-list. `eager_input_streaming: true` is added
by default so large write/edit inputs keep meaningful SSE progress flowing.
Tool JSON is parsed strictly only at `content_block_stop`; incomplete/invalid
JSON is a retryable failed attempt and **never executes**. On exhaustion the
error names `compatibility.eager_tool_input_streaming`, which can be disabled as
a gateway workaround. A completed tool call must have exactly one result in the
next user message. IDs in portable histories are deterministically re-minted and
results are re-correlated by occurrence.

With `[session] incremental_tools = true` (the default), each compaction window
persists one `Initial` snapshot and append-only `Additional` records for new or
changed tools. Initial tools stay top-level. Additions become
`{"type":"tool_addition","tool":{"type":"tool_definition","definition":{...}}}`
blocks in the same pending mid-conversation `role: "system"` flush as directive
text, retaining their order and eager-input setting. Identical redefinitions are
no-ops upstream; later definitions replace earlier ones from that point onward.
Tools that become forbidden stay declared, but local calls receive the engine's
existing mode denial.

`compatibility.inline_tools` defaults to `true` and is effective only with
`system_messages: true`. Effective inline tools add `inline-tools-2026-09-15` to
the beta header for both completion and `count_tokens`. The beta is model/endpoint
limited like mid-conversation system messages. Disable `inline_tools` for an
endpoint that rejects it; disabling either flag folds additions into top-level
tools, replacing existing names in place and appending new ones. Calls remain
correct, but this changes the cached tool prefix and historical thinking bindings.

Summaries and explicit model conversion retain normal instructions, declarations,
permissions and full ordered input, then append one user message containing the
engine preface and configured summary prompt. This role also works after a final
assistant turn. Returned tool calls are never executed: one retry changes only
`forbid_tool_calls` to `tool_choice: {"type":"none"}`. That fallback can miss the
messages cache; repeated tool calls fail. No `tool_choice` change is made on the
first attempt. The post-checkpoint window declares a fresh current-policy set.

## Counting, stops and recovery

Counting sends only `model`, `system`, `tools`, `tool_choice`, `messages`, and
`thinking`, with the same prompt shaping as completion. The shared
`input_token_count` table supports `enabled`, `derive_url`, `url`, and
`request_timeout_seconds`. HTTP 404/405/501 cache an unsupported result for that
runtime; subsequent counts do not keep hitting an absent endpoint.

Counts retain Claude's published estimate qualification rather than claiming a
mathematical exact count. Local preflight walks Messages-format direct images and
nested tool-result images, not Responses shapes; base64 PDFs are explicitly
unmeasured. Model-level `image_accounting` accepts the same local-only schema as
Responses, validated for the Messages protocol. Unknown models/geometries use
[explicit best effort](image-input.md#model-aware-context-accounting), not an
image constant. No accounting setting changes transmitted detail or payloads.
Bare HTTP 413 has a distinct upload-size diagnostic. Only a confirmed first
pre-execution prompt-token rejection can authorize the shared one-shot ordinary
round checkpoint/retry; counting-stage errors and terminal partial responses do
not authorize replay.

- `end_turn`, `stop_sequence`, `tool_use`: successful completion.
- `max_tokens`, `model_context_window_exceeded`: terminal; inspect
  `max_output_tokens` and context limits. Partial output is discarded.
- `pause_turn`: terminal in v1 (no server tools).
- `refusal`: terminal, including `stop_details.category`; partial output is
  discarded, not committed as a successful assistant answer.
- Empty assistant content is terminal.

`refusal_fallback: "default"` opts into `fallbacks: "default"` and
`server-side-fallback-2026-07-01` (enabled in the example). The last fallback
marker establishes the echo boundary: only text before it survives; old
thinking, client/server-tool calls and unknown blocks are dropped along with
all fallback markers. Only post-boundary tool calls can execute. Check
`served_model`, which may differ from the configured model.

HTTP 408, 429, 5xx/529, SSE overload/API or `server_error`/`rate_limit_exceeded`
errors, transport failures, idle timeouts, premature EOF and malformed tool JSON
use the same `recovery.rs` controller as Responses: a **300-second outage window**
from the first attempt or latest meaningful progress, **30-attempt absolute cap**,
and **four interrupted-response cap**. The window schedules retries, never
interrupts a running attempt or total useful work. Internal children and synthetic
summaries inherit it; exact counts retain separate deadlines.

Backoff begins at 0.5 seconds, caps at 15 seconds with 75–100% jitter, and resets
after progress. `retry-after-ms` and numeric `Retry-After` (including decimal
seconds) replace backoff for retryable failures, including 429, 503 and 529. A
hint longer than the remaining window stops immediately with the requested delay;
there is no fixed 60-second cutoff. Malformed and HTTP-date hints are ignored.
`x-should-retry` overrides HTTP status defaults except typed input-size failures.
HTTP 400/401 otherwise stay terminal except the existing one-time, zero-delay
thinking-binding repair, which also passes through the controller. HTTP 413 or a
400 “prompt is too long” remains typed `ModelInputTooLarge`.

Local header timeouts escalate the next request-start deadline 30 → 60 → 120 →
180 seconds, capped at the response idle timeout; longer header waits warn at the
stall threshold. Quiet warnings carry controller-computed `will_retry`.
`TurnRetrying.attempt` is the **upcoming attempt** (2, 3, …), with the exact delay
and next-start window remainder; neither event exposes an attempt denominator.
Upstream `request-id` and original transport source chains are retained (reqwest
URLs removed). Retry details are `category: full chain`; final Display includes
attempts/elapsed time, stop reason, full last cause and actionable advice for
headers, idle timeout, connectivity/proxy, or provider unavailability. Shared WARN
logs record each failure and exhausted recovery. See `responses-compatible.md`
for the policy and classification table.

**Adapter capability gap:** Messages does not yet produce provider-neutral
`ResponseAttempt` values or incomplete-response recovery records. It keeps
ordinary message previews and clears/discards partial output on retry; readable
abandoned output is not restored. This is intentionally different from Responses,
which tracks every non-silent transmission independently of search advertisement.
Partial tool calls never execute. Committed Messages ledgers retain ordinary
message rendering both live and after restore. Transient
recovery reuses the immutable `PreparedRequest`, preserving byte-identical bodies,
headers, instructions and cacheable prefix. Only the existing explicit
thinking-binding semantic repair changes its prepared body; network metadata is
never serialized.

## Mixing protocols and limitations

`/model` and `/model-session` can switch between Messages and Responses profiles.
Cross-profile/protocol projection keeps visible text and supported calls/results,
but drops signatures, reasoning, opaque blocks and native IDs. Replay-only
opaque checkpoints still require confirmed portable conversion. Repointing a
provider key to another protocol never sends foreign native items.

Messages has no native remote compaction. `compact()` reports `Unsupported`,
which selects core's existing local-summary path. Roots with multiple selectable
profiles also keep the existing portable-compaction policy. Responses requests,
ordinary request tool prefixes remain unchanged for the same supplied declarations.
Old transcripts load without migration and acquire an Initial at the next enabled
dispatch. An existing Initial latches incremental layout even if the session flag
is later disabled.

Hosted web search is a follow-up, not part of this adapter. Native Bedrock and
Vertex authentication are not supported; use the Claude API or a compatible
HTTP gateway. PDF documents and images use base64 sources; unsupported content
fails locally. Claude image limits (for example 8,000 pixels per side) can be
stricter than Zevria's 16,384-pixel admission limit. Following the existing image
policy, stricter upstream image rejections surface as provider errors, not
silent resizing or mutation of saved content.
