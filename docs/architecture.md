# Provider-Routed Model Architecture

ACP-backed planning and review orchestration is described in [ensemble.md](ensemble.md). The editor-facing ACP agent frontend is described in [acp-agent.md](acp-agent.md). Automatic supplemental file instructions are described in [guidance.md](guidance.md).

Zevria is a provider-neutral session engine assembled with pure Responses and
Anthropic Messages codecs at compile time and a validated provider/model catalog
at startup. It deliberately does not perform dynamic plugin loading. Each
configured provider selects `openai.responses` (default) or `anthropic.messages`;
`ProviderRouter` lazily owns independent heterogeneous runtimes per profile.
Core, transcripts, TUI and ACP remain protocol-agnostic. See
[native Messages](anthropic-messages.md) for its wire contract and thinking safety.

## MCP client boundary

`zevria-mcp` is the root-session MCP adapter. It owns the SDK, credentials, transports, and dynamically registered handlers. The engine and frontends use transport-neutral MCP types from foundation and the service interface in session-api. Workers and subtasks are composed independently without that service.

```mermaid
flowchart LR
  UI[CLI / TUI / Desktop / ACP] --> API[session-api + foundation]
  Host[host] --> Core[core]
  Host --> MCP[zevria-mcp]
  Core --> API
  MCP --> API
  MCP --> SDK[rmcp: stdio and Streamable HTTP]
```

Server notifications stage catalogs. Core adopts a complete snapshot only at idle or turn start, using the pinned tool window and append-only MCP instruction directives. Execution checks current permission even when a declaration is still present in history. See [MCP servers](mcp.md).

## Response attempts, recovery and display

Conversation content, provider replay, abandoned-response recovery and live
presentation have distinct owners. `zevria-content::ResponseAttempt` is a
provider-neutral, in-memory display value; it is never a successful transcript
record. Each Responses **transmission** gets a fresh ID for every non-silent
reporter, whether search is disabled, advertised but unused, or used. Retries,
stale-continuation resends and WebSocket-to-HTTP fallback start new attempts;
handshakes do not. A model call is one `complete()` invocation, which can contain
several transmissions. Silent summaries and maintenance collect no attempts.
The Anthropic Messages adapter does not yet produce attempts: it keeps ordinary
previews and discards partial output on retry (an explicit capability gap).

The Responses reducer inspects raw lifecycle, reasoning, text/refusal deltas,
annotations, added/done parts and terminal items independently of the native
ledger. Indexed presentation retains output index, summary/content-part identity,
available item ID and native-tool call bindings. Readable parts stream before
completion without waiting for a search action. Text-done fences text deltas,
not later annotations; completed parts/items have higher authority. Duplicate
sequences and lower-authority events cannot extend a finalized part. Citations
render against original character offsets, with future ranges waiting for text.
Only changed parts are rendered; incomplete citation tokens never withhold
surrounding prose. Opaque/encrypted reasoning remains exclusively in replay.

`AssistantStreamSnapshot` holds an ordinary message, an attempt, or both. An
activity-only snapshot is not a stream clear. All root and child relays preserve
this distinction and reconcile indexed content in place instead of duplicating
the generic tail. Attempt revisions are independent of transport revisions.
`ResponseAttemptUpdated` is lossless and non-fencing, including in child events.
`Intermediate` and `TurnCompleted` correlate their commit using an optional,
event-only `attempt_id`; `TurnRecovered` needs only its turn ID. These identities
never enter transcript content or model requests.

A committed Responses response is stored **only** as `zevria_provider_replay`.
The shared pure `responses_native_display` derivation projects readable reasoning,
text/refusals with sanitized citations, native-tool bindings and hosted search
items from that authoritative ledger. Core uses it to finalize live attempts;
TUI restore and ACP replay use the same derivation. Final output replaces the
provisional presentation and hosted activity rather than merging it. In
particular, hosted actions seen live but absent from final output disappear at
commit. Anthropic ledgers and bare assistant messages keep ordinary message
rendering live and after restore. No successful attempt, link, sidecar, elision
flag or reconstruction-dependent transcript record is persisted.

A transmission that never commits can instead leave exactly one immutable
`zevria_incomplete_response` v1 record. It stores the attempt/profile/optional
response identity, a **failed** or **interrupted** outcome, readable presentation
and hosted activity. Native-tool bindings are dropped because there is no
canonical call to bind to. Empty attempts leave no record. There is no revision,
in-progress checkpoint or completed outcome in this format; duplicate attempt
IDs are rejected. Recovery records are absent from every model-input, capacity,
compaction, skill, request, Plan and ensemble projection. They cannot split a
prompt from its required request boundary. Restore displays them headerless and
without promoting partial text into canonical assistant history.

Raw ingestion and collection are synchronous before cancellable delivery. Core
owns an immutable request snapshot while the provider runs. On failure, the
provider closes its attempt, collects it, and waits on a dedicated checkpoint
acknowledgement before publishing its reliable closure, clearing the stream or
retrying. Acknowledgement follows the durable completed append and never waits
for frontend capacity. On success the provider returns `ModelResponse` with
in-memory provenance only: it does not reconcile, checkpoint or finalize display.
After releasing the provider future, core drains the shared collector. It
finalizes the committed attempt from the response record and closes every other
attempt as interrupted on cancellation, otherwise failed. A completed response
that loses the cancellation race is uncommitted and recoverable as interrupted.
Already-checkpointed IDs are never appended twice, including after a failed write.

Recovery records append individually; successful responses use plain append,
not a whole-file display rewrite. A completed append repairs a degraded writer
first. All writes for a model call (recovery, then immediate/tool-call/premature
response commit) precede any awaited frontend publication, which in turn precedes
`Intermediate`, `TurnCompleted`, cancellation or failure terminals. Completed
writes that fail retain truthful memory and report degraded persistence. Deferred
ensemble finals retain their existing small in-process window before the atomic
response/workflow commit. An attempt still in flight when the process dies is
lost: there are no per-token or unused in-progress checkpoints.

Hosted web search is one `HostedActivityKind`, not the reason an attempt exists.
Its one `status` field changes only from provider events or native items; attempt
closure never changes it. A terminal status is displayed as is. A live attempt
shows a non-terminal action's live status; after closure that action shows `•`
(**completion unconfirmed**), not a manufactured provider failure. Each failed or
interrupted display has one **Incomplete response · failed/interrupted** marker.
The shared projection groups adjacent detail-free actions into counted blocks;
late details split them. It also exposes structured action kinds, ordered
queries, page addresses, find patterns and individual status icons. The desktop
coalesces consecutive visible web blocks within each entry by their first
member's identity; TUI grouping and copy text are unchanged. Terminal escapes
and directional controls are removed from display copies only. Consecutive
visible reasoning shares one heading; empty and opaque-only reasoning creates
no selectable block.

`AssistantPresentationContent::Answer.sources` carries ordered, deduplicated
Responses `url_citation` destinations and optional sanitized titles for display
only. It can advance independently of provisional Markdown when a citation's
range hasn't arrived. The committed ledger replaces provisional sources, and
restoration derives them from native annotations. `sources` is additive and
omitted when empty in incomplete-response v1 and ACP `zevria.response_display`
v2. No source list enters canonical text, native replay or model input.

The opt-in search definition and task allow-list still meet at
`prepare_turn_request`; completion transports and exact counts use the same
snapshot. Hosted calls never enter local function dispatch. Request bodies,
`full_input`, instructions, compaction, continuation and the provider's cacheable
prompt prefix are unchanged. Native replay remains byte-faithful. Cross-profile
projection keeps readable source links and re-correlated functions, removes
hosted/opaque state, and estimates the expanded portable text.

ACP retains standard text/tool projections and separate
`hosted-search:<attempt>:<output-index>` IDs. Notification metadata uses
`zevria.response_display` v2 only when hosted activity, failed/interrupted output,
or previously emitted metadata requires reconciliation. Ordinary successful
Responses previews add no metadata. Worker logs retain normalized display events
as display-only evidence, never reports, decisions, permissions or workflow
authority. Retired root display envelopes and display v1 worker events are
unsupported; no legacy reader or automatic upgrade exists. See
[ACP metadata](acp-agent.md#ordered-response-display-metadata) and
[search configuration](responses-compatible.md#isolated-web-search).

Replay-backed requests still own or borrow the private `ReplayMessage` pair:
canonical conversion happens once, and trusted cloning never decodes the ledger
again. `ModelResponse` moves its validated `MessageRecord` into transcript
admission; its `attempt_id` is not part of that record. Native validation precedes
continuation installation. The feature-gated benchmarks measure these ownership
boundaries; see [transcript-performance.md](transcript-performance.md). Owned
request snapshots, frontend messages and continuation ledgers remain real costs.

## ZT3 transcripts and Side Chat prefixes

The first JSONL line is a `session` header (`format:3`, `sid`, `scope`). Each
remaining line is one `commit` with nonempty ordered `events`. Both have a
64 MiB physical bound. Request contracts live on owners; `request.boundary`
is positional within that commit. There is no event address, parent pointer,
sequence or commit chain. Profile provenance is in `assistant.native`, not the
last `session.models` selection. ACP agent-run journals and implementation
indexes have separate protocols. Shut down previous writers before cutover;
there is no legacy reader or in-place migration.

`TranscriptItem` is not independently serializable. `disk::v3` is the only
persistent event codec. Capacity admission counts the same commit envelope,
owner contract, boundary and newline that the writer emits. Each tool slot
keeps its result, metadata and optional skill application in one entry. The
model view shares immutable result content; display metadata is projected only
for consumers that need it.

`Conversation` owns validated state and immutable commit blocks. Borrowed ranges
feed model projection, accounting and workflows. A checkpoint replaces only the
model projection, not approval or execution evidence. A fork binds a safe cut,
its reducers and frozen instructions/tools; neither a later tail nor a summary
can confer permissions. The file stores only its suffix. `base` is `empty` with
zero-turn metadata, or `parent_prefix` with root ID, generation and expanded
fact count including metadata. Origin and boundary are synthesized. Only local
items reach Side Chat presentation. Resume groups cuts by generation and checks
all Side Chat dependencies before repair, including for ACP without child
startup. On close, the supervisor keeps the validated generation and cut, not
the local suffix. Reopening verifies the header and reduces the latest local
commits. A failed incremental reduction runs independent full validation to
preserve error precedence and report the original file, line and event.

Side Chat recall addresses a zero-based local `RequestPrompt`, not a display
row or an inherited prompt. The supervisor routes edits through the same
single-writer engine and permit as submissions, with the fork's mode, Side Chat
behavior and no nested references. The engine measures the retained prefix;
only a replacement question with its request boundary can atomically rewrite
the local suffix. The ZT3 header, frozen prefix and cache affinity stay fixed.
The first question carries the original excerpt. Only the edited engine drops
its provider continuation. `TurnEvent::Started` commits the display cut and
new turn count. Existing references are snapshots; subsequent references use
the revised committed answers. Edits never enter the Desktop follow-up queue.

Appending does not change a root generation. Under the workspace lease, a
per-root gate serializes first child publication and root replacement. Child
headers are authoritative. Before replacing a referenced root, publish its
maximum referenced prefix to `side-chats/<sid>/snapshots/<generation>.jsonl`.
Late drafts may extend that file only after matching the shared portion. A
missing or conflicting dependency fails closed. The files are **not** one
atomic transaction: sync and publish the snapshot first, then rename the new
root, keeping the open staged handle. Directory sync strengthens crash durability
on Unix; on other platforms `sync_directory` is a no-op. A post-rename sync
failure is a warning, not rollback. All staged publications, including implicit
repairs and shutdown, hand off the Tokio multithreaded worker without detaching
the writer or its lease. Ordinary edits never delete archives. Only writable
startup, after preflight, may remove orphan generations or atomically shorten
an oversized snapshot to the longest remaining committed reference.
Back up the parent and its complete Side Chat directory together.

## Dependency direction

The workspace has twenty-two packages, including the native desktop for macOS and x64 Windows.
Arrows below mean production dependencies;
“lower values” means only the foundation/content/instructions/model/workflow
owners a package actually uses. All consumers import the owner directly: core
is an engine, not a shared-contract umbrella.

```text
foundation
content       -> foundation
instructions  -> foundation + content
model         -> foundation + content + instructions
workflow      -> foundation + content
transcript    -> lower values
session-api   -> lower values
core          -> session-api + transcript + lower values
responses     -> foundation + content + instructions + model
anthropic     -> foundation + content + instructions + model
provider      -> responses + anthropic + session-api + lower values
tools         -> session-api + lower values
acp           -> session-api + transcript + lower values
theme         -> external color/serialization dependencies only (no terminal types)
presentation  -> session-api + transcript + lower values
tui-widgets   -> presentation + theme + lower values
tui-input     -> presentation + tui-widgets + theme + lower values
tui           -> presentation + tui-input + tui-widgets + theme + session-api + transcript
                 + lower values
ensemble      -> acp + session-api + transcript + workflow + lower values
host          -> core + provider + tools + acp + ensemble + theme + lower owners
zevria        -> host + selected frontends + directly used public domain APIs
desktop       -> host + presentation + theme + session-api + transcript + lower values
                 + GPUI Kit (macOS and Windows target dependency)
```

- **Foundation/content:** identities and policy values, generic filesystem/config
  helpers, tool/question/subtask data, prompts/images, citations and display values.
- **Instructions/model/workflow:** instruction discovery/pins/directives and unchanged
  prompt bytes; validated model/replay/request values, compaction and estimates;
  pure Plan/ensemble/review state and reducers. Ordered message blocks belong to `zevria_foundation::message`.
- **Transcript/session API/core:** storage, journals and shared replay validation;
  storage-independent commands/events/provider interfaces and execution channels;
  the private session state machine, admission, capacity and durable workflows.
- **Responses/Anthropic/provider:** pure wire conversion, parsing and accumulation;
  transport, routing, retries, attempt publication/acknowledgements and continuation.
- **Presentation:** source-neutral semantic blocks, native/ACP conversation projection,
  slash/skill and completion grammar, lifecycle/telemetry, Plan workflow, typed admission
  and the single `SessionModel` event reducer. No renderer, theme, host or engine dependency.
- **Theme/widgets/input/TUI:** one ratatui-free process-wide sRGB token graph; a thin
  terminal adapter in `tui-widgets::theme`; reusable rendering primitives, composer,
  focus/selection/viewport hooks, frame policy and terminal loop.
- **Ensemble/host/binary:** ACP worker supervision and its configuration; frontend-neutral
  application configuration, runtime construction, registries, leases and services;
  CLI dispatch, terminal setup and frontend selection.
- **Desktop:** leaf native frontend using host composition and the shared presentation
  reducer; GPUI-free root/child/question routing on every platform, with GPUI views,
  controller, runtime and launch code enabled on macOS and Windows.

Only host depends directly on core in production. Adapters have no transitive
engine dependency. Session API has no storage dependency, neither codec has a
runtime/storage dependency, and host has no terminal frontend/widgets/input
dependency. Desktop must remain a leaf, cannot reach any TUI crate, and has no
ratatui/crossterm dependency. Integration tests may depend upward through explicit
dev-dependencies. The binary's
[manifest-boundary tests](../crates/zevria/tests/crate_boundaries.rs) discover
`crates/*` and enforce these rules, including target-specific production edges,
without invoking Cargo.

## Native GPUI desktop

`crates/desktop` is the `zevria-desktop` workspace member and binary. It inherits
workspace dependency versions and the root `Cargo.lock`, and depends on
`zevria-host`, `zevria-presentation`, `zevria-theme`, session API, transcripts and
lower values. GPUI Kit, the math renderer, the desktop log appender and the
native modules are target-gated to macOS and Windows. The Linux stub and the
CLI's normal `-p zevria` build graph contain neither GPUI nor RaTeX.
`--help` works everywhere, and noninteractive argument handling is complete
before provider config or GPUI initialization. Neither the host nor the
desktop depends on Ratatui/Crossterm. There is no app-server, RPC or serialization
layer between the window and host.

Windows uses the locked GPUI Windows backend in a GUI-subsystem executable.
With no workspace argument it opens the selection screen instead of treating
its cwd as a workspace; `--continue` still supports cwd-based resume. Kit's
caption controls and in-window menu bar dispatch to the same desktop actions
as the platform shortcut table. macOS keeps the system menu and its launch
behavior. See [Desktop setup and keyboard shortcuts](desktop.md#build-and-run).

Workspace CI runs release-profile desktop tests on Windows and macOS with GPUI's
simulated platform, and the GPUI-free model and stub on Linux. The pixel gallery
is macOS-only. The only CI Desktop package is a manually dispatched unsigned
Windows development ZIP, uploaded as a workflow artifact. CLI release jobs
still exclude `zevria-desktop`, keeping the shipping CLI's feature set and
provider-prefix gates isolated.

One process-wide Tokio runtime owns the engine and supervisors. GPUI foreground
tasks await its handles and the sole `SessionEventReceiver` directly. Each wake
reduces at most 64 updates, then yields and notifies once; lifecycle backpressure
and receiver stream fences are not replaced by a forwarding queue. Initial
restoration projection runs on `spawn_blocking`. Session discovery and large
file-diff parsing use GPUI's background executor. Retained markdown entities are
keyed by projection epoch/block identity, use cumulative `set_text`, and notify
row remeasurement after asynchronous parsing; `MessageScroller` uses fingerprinted
splices/remeasurements rather than resetting the viewport for each token.

Desktop `WorkspaceModel` owns only root/subtask routing, active questions and
command-registry metadata. Every pane's event handling is `SessionModel`.
Live ACP worker review/abandonment routing remains in TUI `SessionViews`; extracting
that routing into presentation is a prerequisite to desktop worker controls, not
permission to create a second copy. Root ensemble rows remain visible.

Window close, the Quit menu item and Cmd+Q/Ctrl+Q use ordered shutdown. The controller drops
its event pump/receiver, cloned senders, exit observer and tick, awaits the host's
ordered shutdown, then flushes the named `zevria-desktop.log` logging guard and quits.
Startup/replacement/shutdown transitions are serialized, including a replacement
requested while startup is pending. Engine failures also clean up before another
session can start. The OS-termination hook is best-effort only (the platform's
short quit grace is not the normal shutdown path).

See [desktop implementation and validation](desktop.md) for workspace commands,
supported controls, bounds, history and explicit limitations. This integration
changes no instruction text, registration order, request construction, routing
policy, transcript envelope or provider cacheable prefix.

## Captured file guidance

The instructions crate's `guidance` loader captures only `~/.zevria/AGENTS.md` and the supplied
startup workspace's `AGENTS.md` at session opening/resume, using shared contained
regular-file reads. `GuidanceState` is independent of `RootCapabilities`:
roots and native workers capture independently; Explore and Build children inherit
the parent's immutable snapshot without child-root discovery, skill inheritance,
I/O, or repeated warnings. Cached values flow into the deterministic instruction
set used by admission, previews, dispatch and accounting.
`refresh_application_guidance` only drains opening diagnostics; it is not a
filesystem reload API.
Normal resumed dispatch and compaction use the same rendered active-policy
instructions from captured guidance, including compaction before the first
post-resume dispatch. Summarization only appends a trailing user instruction.

The application preamble and nonempty `guidance:global`/`guidance:project`
components render as Application guidance and File guidance in the stable prefix
of top-level `instructions`. File wrappers contain only scope, source, and explicit
user-controlled-body boundaries. The engine protocol alone states project-over-global
precedence, workflow constraints, and the inability of complementary guidance to
grant capabilities.
Empty resume captures contribute no obsolete body. Existing startup notices
deliver warnings. Frontend events and persisted JSONL bytes are unchanged; the
transcript stores neither instruction sets nor checkpoint instruction state; only
skill bodies/revocations persist as ordered directives. See [guidance.md](guidance.md) for the byte cap, Unix/Windows handle-relative safe-reader
backends, capture timing, trust boundaries, and persistence/privacy rules.

## Session contract

Frontends send three explicit `SessionCommand` families:

- `Turn(TurnCommand)`: submissions, transcript edits, skill invocations, manual
  compaction, ensembles, versioned Plan decisions, typed handoffs, and
  `ContinueAfterJobs { mode }`. The latter is a frontend-dispatched, engine-validated
  Standard request, never an orchestration grant or a Plan workflow transition. Each
  dispatched command gets a monotonic `TurnId`; `TurnCommand::mode()` is total.
- `Control(ControlCommand)`: question answers, targeted/untargeted cancellation,
  run/turn/worker-scoped Plan feedback, confirmation and optional baseline selection, and shutdown. Control
  traffic never allocates a root turn ID or enters the work queue. Worker controls
  have their own correlated request IDs and a bounded, nonblocking router.
  `Command(CommandControl)` inspects, terminates, or backgrounds a shell job, with
  a correlated `CommandControlResult` reply. Idle, busy, and direct dispatch use
  the same registry; these controls never touch turn cancellation or model input.
- `Manage(ManagementCommand)`: correlated root mode selection (`SetMode`), model selection, and skill management.
  Mutations are idle-only; skill queries can use the captured live projection.

`handle_command` dispatches the same families directly, including question
answers through the responder. `handle_turn` runs a child under its parent's
`TurnContext` (identity and cancellation) without allocating another ID. Each
context's `build_subtasks` capability is copied from its effective policy rather
than inferred from nominal mode. `TurnPolicy` also owns `WorkspaceContract` and
an optional `WorkspaceBinding { root, startup }`; request-shape fingerprints include
all three fields.
`ResumeEnsemble` is private `TurnWork`, reconstructed only from durable records.

Ensemble Plan `/baseline` confirms an exact eligible revision and selects one
worker as synthesis foundation/preference authority; `/unbaseline` retains its
confirmation. A shared run reducer atomically derives displacement from the one
accepted root marking event. Original confirmation and later marking receipts
retain independent turn identities. Root review v1 and worker journal v1 use
additive optional metadata; missing means no baseline and unmarked synthesis
bytes stay unchanged. Root-derived worker IDs drive live/historical badges,
never worker audit text. The final confirming control immediately freezes the
entire participating set. Synthesis precedence is subordinate to explicit
requirements, captured choices and repository facts. Canonical publication
remains `PlanRecord::Published`, without Ready approval or a Build transition.

The persisted `EnsembleStart` selects direct publication only for Plan with one
original worker. After the same explicit revision seal, worker finalization and
`ReportsReady`, the host publishes the sealed snapshot's exact Markdown without
root model/tool calls or provider token counting. Multi-worker runs still synthesize
even if abandonment leaves one survivor; Review is unchanged. `PlanRecord::Published`
carries typed synthesized or confirmed-worker provenance (run, worker, host revision).
Only the latter permits noncanonical sections/title; nonemptiness and the 128 KiB
artifact ceiling remain, with eligibility checked before sealing. Replay cross-checks
the original selection, seal, exact Markdown and ordering. Projection and both
implementation handoffs preserve direct artifact bytes, including newline behavior.
Recovery after reports never reconstructs synthesis for direct runs; recovery after
publication appends only missing completion state. A shared retained-item completion
tail commits the engine notice, artifact and ensemble completion, then emits Plan
state and projection warnings. Explicit version-checked implementation remains a
separate authorization. These choices live in typed state/transcript-tail evidence,
not dynamic stable instructions or tool schemas.

`zevria_content::prompt::UserPrompt` is the narrow ordered text/image user-input contract.
Immutable `PromptImage` values validate encoded bytes, MIME, dimensions and decode
budgets; Debug is metadata-only. Session commands, skill arguments, worker inputs,
and ensemble starts retain these values rather than reconstructing transport
from text projections. Canonical user messages contain embedded image blocks.
Root and worker record IO is bounded at 64 MiB, including mirrored inputs.

The TUI composer tracks registered token ranges and draft generations. Ctrl-V
uses an explicit single-operation native clipboard service off the event loop;
results address the originating pane/draft, not the visible pane. Optimistic
submission stages complete snapshots across acceptance/rejection. ACP adapters
preserve ordered embedded content, and provider accounting replaces payloads only
in temporary estimates while charging the shared approximate image allowance.
See [image input](image-input.md) for user behavior, limits, and privacy.

`SessionEngine<P>` is the single owner of history and emits:

- `TurnStarted { turn_id, message, mode }` after the user message is durably
  accepted into local history;
- coalesced `StreamUpdated`/`StreamCleared` state tagged with `turn_id`;
- tagged `Intermediate` and `ToolResults` lifecycle events;
- root-scoped, fencing `CommandJobsReported { turn_id, notice }` for passive
  dispatch-boundary delivery and `JobContinuationStarted { turn_id, mode, notice }`
  for accepted continuation turns. `JobContinuationChanged { mode: Option<SessionMode> }`
  is instead frontend-only, non-persisted, non-fencing eligibility metadata;
- tagged `TurnCompleted`, `TurnRecovered`, `TurnRejected`, `TurnFailed`, or
  `TurnCancelled` terminal events; manual compaction and non-inference Plan
  decisions retain their domain-specific completion acknowledgements;
- `SubtaskLaunched`, `SubtaskSession`, and `SubtaskStatus` for child-subsession
  lifecycle and forwarded child events (see "Subtasks" below); and
- authoritative `PlanStateChanged` snapshots for live transitions (not startup
  readiness), including draft-only Planning updates immediately after a saved batch's ToolResults; typed handoff events; and non-blocking `PlanProjectionWarning` events with optional draft sequence. Frontends do not advance revision/decision phases for Planning-to-Planning draft snapshots; and
- persistence-health events for frontend-visible transcript failures; and
- `UsageUpdated` events carrying the latest completed response usage, exact
  active provider/model profile, `ModelRole`, input ceiling, and physical
  context window. Core publishes completed usage after response persistence and
  attempt updates, before the intermediate/final outcome; adapters return usage
  in `ModelResponse` without awaiting this lifecycle event. Ensemble finals keep
  their deferred atomic workflow commit and publish usage at that boundary; and
- `ContextUsageUpdated` events carrying the authoritative projected size,
  count source, trigger, input ceiling, and physical window for the next
  prepared request; and
- opt-in `EngineIdle`, a non-fencing, frontend-only ordering barrier with no
  presentation content. The interactive ordinary root grants
  `with_idle_notifications()` alongside mode management. After dispatched turn
  work exits and finishes publishing all lifecycle events, the run loop emits it
  only on Continue with no further queued turn work. Management, control, queries,
  shutdown and fatal outcomes emit none; worker/profile engines remain unchanged.
  It is never persisted or included in model input. In particular, Plan completion
  publishes `TurnCompleted` before `PlanStateChanged::Ready`, then `EngineIdle`.

Replay and execution availability are explicit engine-owned enum states:

- `SessionReplayState::Valid { skills, plan }` contains both successful reducers.
  `Failed(SessionReplayError)` replaces the entire bundle on an unexpected
  committed replay failure, retaining the failing domain(s) and diagnostics but
  no stale skills or fake Idle Plan. It is a terminal latch, not a recovery mode.
- `EnginePhase` is `Idle` or `Turn { skill_queries }`. `RootCapabilities` owns
  optional model management, Plan projections, questions, and the ensemble
  launcher. Model management's service/revision/generation/session identity is
  independent of phase. A confirmation preview requires idle management; entering
  a turn invalidates it without moving or losing the management context.
- `ContextState` groups per-profile usage, per-role snapshots and compaction
  arming, model-count failures, and `TurnInputCountState`. Prepared exact counts
  are one-use and bound to turn and role; same-turn count failures suppress retry.
  History/catalog invalidation drops prepared counts, not failure suppression;
  model replacement resets the group. `SkillState` owns the installed immutable
  registry/catalog, management service, and separately captured mode permissions.
- `AcceptedTurn` carries request-local first-dispatch compaction state; it is not
  a loose engine field. `DispatchState` tracks subsequent model/tool rounds.

`with_transcript_items` and `with_history` validate both replay domains before
adopting history and return `Result<Self, SessionReplayError>`. Restored context
telemetry and skill/Plan/context-token accessors are fallible too. Invalid
sessions cannot be restored, even if an edit would discard the malformed tail.
A live committed replay failure stops dispatch, cleans up turn resources, and
returns the original typed error from `run` or either direct command API. It
emits no recoverable terminal event or synthetic transcript error, performs no
shutdown durability repair, and cannot be reseeded into service. Repair must
happen outside that engine. Provider errors, conversion requirements, capacity
rejection, and recoverable persistence degradation remain nonfatal.

`run` checks the installed replay latch at startup and idle dispatch rather
than re-reducing the conversation. Construction/restoration installs valid
state, and replay-affecting mutations keep it current; direct command APIs
still perform their own refreshes. The runtime then discovers writable
unfinished ensemble recovery and dispatches it before prequeued frontend
commands, supervises active work and control traffic, and attempts best-effort
transcript durability repair only after normal shutdown or channel exhaustion.
Repair never materializes a pending metadata-only new session. Read-only sessions neither queue automatic recovery nor repair the transcript.
One supervisor handles both turns and model maintenance. Incoming turns queue
FIFO during either kind of work. Management mutations are rejected as busy,
while skill queries read the captured projection. `CancelTurn { None }` cancels
whichever work is active; a specific ID only targets a matching turn, never
maintenance. A matching model-management Cancel cancels its own request.
Shutdown cancels and drains active work, then discards queued turns.

The engine implementation lives in `core/src/session/`: prompt admission,
capacity, compaction, model-loop finalization, Plan, ensemble, records, and tools
have private modules. Public command/event/provider and execution contracts live
in `session-api`; pure policy identities live in foundation. Transcript replay
validation is shared by storage and the engine, while the terminal replay-failure
latch remains private to core.
Prompt phases are `admit_prompt` → `measure_prompt` → optional checkpoint →
re-measure → `accept_prompt`. One `CapacityAssessment` classifies payload,
conservative, usage-based, and exact counts at the trigger/input-limit bands.
A rebuild discards the old usage candidate and recounts a previously exact
request. Each prepared request attempts automatic compaction at most once.

Before acceptance, `Rejection` can only produce an event: validation, capacity,
configuration, failed required commits, and persistence-gate refusals emit
`TurnRejected` without appending an Error row. Pre-commit cancellation emits
`TurnCancelled` without a row. An append checkpoint may already be durable and
survives a later prompt rejection; an edited checkpoint is folded into the single
atomic tail rewrite. After acceptance, `Failure` retains completed provider/tool
work and records terminal Error rows (plus ensemble terminal records where
applicable). `finish_rejected`/`finish_accepted` own failure terminals, and
`finalize_turn` enforces model submission gates; `commit_turn_completion` shares
successful model/direct Plan persistence, projection, and ordered
completion → Plan state → projection-warning publication.

Runtime owners observe returned errors separately from clean completion and
task panics, using the existing runtime-exit channel. ACP prioritizes available
runtime exits, resolves pending requests, rejects later work as unavailable,
and shuts down once. A failed child of either kind reports one failed child outcome
without terminating its healthy parent.

Lifecycle traffic uses a bounded MPSC channel (256 entries by default), while
streaming uses a private Tokio `watch` snapshot: each root or child update
replaces that target's previous complete value, so token-rate deltas cannot
grow an event backlog. These are implementation details behind one public
`SessionEventReceiver`, which yields `SessionUpdate::Lifecycle(SessionEvent)`
or `SessionUpdate::Streams(SessionStreamBatch)`. Consumers cannot split or
borrow the internal sources.

Every publication receives a checked, channel-local `u64` sequence shared by
lifecycle and stream publishers. A lifecycle sender reserves bounded queue
capacity before taking a sequence, then assigns and publishes synchronously;
a failed `try_send` therefore consumes no sequence. Child stream revisions
are local to the child channel, so forwarding one assigns a fresh sequence on
the parent channel.

The receiver prioritizes queued lifecycle events and rechecks them after every
stream wake. Each delivered lifecycle sequence becomes a causal fence for the
root or named subtask pane it targets. A stream state is emitted only when it
is newer than both that pane's fence and its last emitted state, and each batch
contains only targets that passed those checks. Thus an unread `Intermediate`,
tool-result, retry, or terminal event structurally discards an older preview,
while a preview already consumed before that lifecycle event is cleared by the
authoritative `App` reducer. Root and child fences are independent. Empty
batches are skipped, and receiver closure is reported only after both internal
sources have closed and all eligible updates have drained.

## TUI state and pending/active contract

Both native frontends consume `zevria_presentation::SessionModel`. It owns
`session`, `workflow`, `conversation`, committed profile fallbacks, pane scope
and pending transcript-edit acceptance. `reduce(SessionEvent) -> Reduction`
reports accepted/settled operations, conversation replacement, Plan readiness and
correlated mode settlement at the former TUI hook points. Typed admission enters
Pending before returning commands; `apply_stream`, restoration and the live tail
are shared too. The Ratatui `App` is now an input/render façade over that model,
not another implementation of the event semantics:


- `SessionState` owns the next idle mode, pending/active operation lifecycle,
  immutable in-flight mode and exact `ModelRole`, post-turn quiescence, one event-authoritative
  profile/usage/context telemetry slot per role, correlated mode selection, and persistence health;
- `WorkflowState` owns the authoritative `PlanWorkflowState` snapshot separately
  from local review visibility and choice; identical snapshots preserve dismissal;
- `ConversationState` owns committed history, native tool correlation,
  subtask attachment/status, coherent ensemble worker rows, selection walking,
  and transcript/ACP projection;
- `ComposerState` owns the grapheme-safe text editor, command/skill registry,
  and completion highlight;
- `InteractionState` owns Normal, Insert, or Selecting focus, with Message and
  Block selection scopes, persistent selection-reveal intent, Normal-mode `v`
  entry and its timed `Esc Esc` alias, block-scope `yy`, and `gg` / `z` chords;
- `FoldState` owns pane-local explicit folding intent: inclusive history-range
  Span keys sit above Message keys, which sit above stable presentation block
  identities and selectable non-conversation item indices. Unfolding an outer
  layer preserves the inner folds;
- TUI `EditState` owns the recall draft and its local pending/recovery lifecycle;
  target truncation and pre-turn-compaction acceptance live only in `SessionModel`;
- TUI `FollowUpQueue` owns at most 20 memory-only root follow-ups with complete
  `ComposerDraft` snapshots, classified prompt/skill work, captured mode, bounded
  sanitized preview and an optional pause reason. Items have no engine turn IDs
  until ordinary admission; no queue state is persisted or added to GPUI;
- `DraftSubmissions` owns immutable staged/rejected drafts and replacement-generation
  checks, including detached queued drafts that never clear a newer composer; `WorkerReviewUiState` owns the bound worker, ordinary/urgent controls and
  the accepted-result-to-snapshot handoff;
- `PaneState` explicitly distinguishes Root, LivePlanWorker, HistoricalAgent and
  SubtaskInspect. Appearance, titles, diagnostics, model-role overrides and external
  ACP context accounting do not decide composition capability; and
- `ViewState` owns application-surface layout caches, viewport/follow intent,
  completion and Plan-choice viewport state, and rendered composer and
  conversation-window measurements.

`workspace::SessionViews` owns stable pane identities and global workspace chrome
in addition to the root and child panes. `OverlayController` owns skills, sessions,
models and questions. One immutable surface snapshot supplies both overlay paint
order and input precedence; captured input cannot fall through to a pane. A question
above a picker owns input while the picker retains its selection. Model management
has explicit loading, model/reasoning selection, conversion preview, pending-change,
cancelling, error and settled phases, with request/mode/scope/revision validation.
Cancellation retains the submitted target until settlement. The lifecycle is
`zevria-presentation::models::ModelPicker`, shared with desktop `WorkspaceModel`:
unique request identity, captured mode/scope, catalog revision/capabilities, current
and pending target, engine-issued conversion preview, errors and settlement live
there. Search editing, `ListNav`, Ratatui geometry and GPUI focus/rendering stay
frontend-local. Late catalog/preview results never reopen a cancelling picker;
a correlated committed success still wins a cancellation race. Disconnect/new
session retires identity. Raw `ModelsResult` reduction cannot install metadata;
only correlated success reaches `SessionModel::install_validated_model_result`,
which updates effort in place and replaces profile/context telemetry only for a
changed profile or supplied replacement snapshot. Management has no conversation
tail/waiting row, including desktop's renderer-specific live tip. If cancellation
races a partially durable rejection, the lifecycle retains its correlated error
as a settlement notice; the frontend must report the saved checkpoint/global
default even though the picker closes.

`runtime` owns the terminal loop, channels, clocks and clipboard execution rather
than pane collections. The surface policy scopes pane navigation and cursor
ownership; repeats/releases and unsupported modified keys are ignored before
activation. Independent capabilities govern draft editing, work submission,
transcript editing and session management. Normal focus is not an editing lock.
See [TUI interaction](tui-interaction.md) for the input/cancellation matrix and the
remaining architectural migration work.

The workspace header retains the absolute startup directory,
discovers the nearest ordinary/linked-worktree/submodule Git directory, and
refreshes the directly parsed `HEAD` label after root tool results and terminal
focus regain. Pane navigation and modal state therefore reuse one workspace
identity rather than copying repository metadata into each `App`. On the canvas,
a bold `` home icon, the bold path leaf, and the bold right-aligned Git label
(` main` or ` detached@01234567`) share the visible pane's status accent
(Build-role mint, Plan blue); parent directories are muted and a leading
home-directory prefix is displayed as `~`. The home icon (`U+F015`) and
Powerline branch icon (`U+E0A0`) require a compatible font, such as a Nerd Font.
Fitting uses terminal display widths and grapheme-safe clipping. Only the
display path is abbreviated; Git discovery retains the absolute startup path.
Workspace-header presentation uses `/` separators on Windows, Linux, and macOS
(for example, `C:/work/zevria` or `~/work/zevria`). Home-prefix matching happens
on native path components before display conversion.

Generated workspace-relative file references use the same `/` representation
through discovery, ranking, and completion insertion. Native `Path`/`PathBuf`
values still own workspace identity, Git discovery, and filesystem traversal.
Only native Windows separators are normalized: literal backslashes in Unix
filenames remain filename characters, including during basename ranking, and
completion quotes/escapes them without rewriting manually typed references.

The crate-private `FrameLayout` owns terminal-frame geometry: outer padding,
fixed-row allocation, the single flexible transcript region, the optional
protected first-row workspace header, protected modal bounds, external
transcript chrome, and deterministic short-terminal degradation. At 21 rows
and above the header occupies the existing top padding and the spacious gap
renders a border-colored `─` rule across the same inset width on the canvas
before the transcript, without allocating another row. In compact frames of at
least six rows the gap collapses and the header consumes one flexible
transcript row. `ViewState` continues to own cached content, viewport intent,
and rendered composer measurements; frame geometry is not persisted
application state.

A crate-private `Viewport` and half-open `RowRange` model all overflow in
wrapped terminal-row coordinates. `ViewState` owns the conversation, composer,
command/skill completion, and Plan-choice instances; `SessionPicker` and each
question prompt own their modal instances. Model lists, reasoning choices,
conversion details and skill views use the same primitive; selection is revealed
within measured local bounds, even in short terminals. The primitive owns only geometry
(reconciliation, panning, jumps, target revelation, visible ranges, and
scrollbar projection), while transcript follow/re-pin policy and question
manual-pan/reveal intent remain with their views. The transcript projects its
scrollbar into the terminal's outer-right gutter, with the adjacent gutter cell
reserved for selection brackets. Composer, command/skill menu, picker,
question, and Plan surfaces retain local right-edge scrollbars. No scrollbar
reduces the width used to measure or wrap its content.

Every engine-backed frontend action—submit, transcript edit, skill, ensemble,
manual compact, and each versioned Plan decision—must enter
`SessionActivity::Pending` before its `UiAction` is returned. The pending and
active records carry `ModelRole` independently from `SessionMode`: ordinary
Build requests (Standard or orchestrated) use Build, ordinary Plan uses Plan, and
Plan and Review ensembles use Plan and Review. Typed ensemble edits preserve
their workflow role, and child panes override nominal Build turns and compaction
with Explore or Builder. Orchestration is request behavior, not a mode or model role. An
authoritative `EnsembleStarted` resolves from its workflow; `TurnStarted`
resolves from the pane override or announced mode. This local lock prevents
duplicate commands from racing engine acknowledgement. A pending operation has
no `TurnId`, so `Ctrl+C` sends `CancelTurn { turn_id: None }`; after
`TurnStarted`, `EnsembleStarted`, `PlanHandoffStarted`, or `CompactionStarted`
promotes it, cancellation carries the learned ID. A terminal event is accepted
only for the exact active ID or for the sole pending operation whose ID is not
known yet, but a turn terminal cannot settle correlated model management.
An early `TurnRejected` from `Compact`, `ResolvePlan`, or any other admission
failure unlocks the UI and restores a pending Plan dialog without interrupting
accepted tool rows or pruning a rejected edit's original tail.

Work admission locks immediately, but root prompt/image, `/orchestrate` and skill
follow-ups can enqueue locally while non-management turn work runs. Valid busy
built-ins, ensembles and recalls retain their inert behavior; invalid queueable
classification shows a local notice without clearing the draft. An unpaused queue
also captures new submissions during the idle window before the barrier, preserving
FIFO. The runtime checks the root even when a child is visible and sends at most
one ordinary `TurnCommand` per loop through explicit-mode admission APIs.

Automatic dispatch requires idle root activity, quiescence, no Ready Plan or open
review, no recall/edit and no pending staged draft. Local non-management admission,
authoritative start and compaction clear quiescence; `EngineIdle` sets it only
without pending/active turn work, ignoring a stale barrier after a new command.
If the head's captured mode differs from the current selection, automatic dispatch
pauses instead of switching persisted mode. Explicit blank-composer Enter or Insert
Ctrl-Enter can send a queued item without quiescence or a mode match, so even a
missing barrier cannot strand work. Only that explicit action consents to a queued
mode switch.

Cancellation requests pause only an already nonempty queue. Failed/Rejected
settlements, new Ready publication and mode mismatch also pause it; normal,
cancelled and recovered terminals do not. Only an explicit send-queued action or
a successful direct prompt-like/ensemble send while idle and paused resumes it.
Plan decisions, mode changes, transcript edits and compaction do not. Normal `e`
restores the newest exact draft into an empty composer; idle root transcript Ctrl-C
clears the queue before quit. Session replacement/fresh-handoff actions are refused
while queued, and restoration resets the queue. See the
[TUI interaction contract](tui-interaction.md#queued-follow-ups) for recovery and
ownership details. Provider instructions, tool schemas, request construction and
the cacheable prefix are unchanged: dispatched items are ordinary turns.

Active presentation is also typed: running turns have exactly one waiting,
streaming, or retry tail, while compaction is a separate phase. Accepted
progress replaces a retry notice. Manual compaction completion returns idle;
automatic pre-turn completion waits for the matching start, and automatic
mid-turn completion resumes the running turn. Stale starts, progress, and
terminals are inert. Pure acceptance predicates run before tail/retry mutations.
Late subtask status and correlated worker review/completion evidence use explicit
stable-identity exceptions: they can repair existing rows without erasing a newer
root stream or retry tail. Authoritative review/receipt revocations outrank late
outcome or ReportsReady summaries in both live and restored projections.

Native TUI headers carry pane-local, rebuildable display ordinals: `› You · #3 · 09:05`
and `● Assistant · #(3 - 1) · 09:06 · 12s`. The parentheses describe a (turn - call) pair,
not subtraction. `DisplayTurn` and `NativeHeader` belong only to TUI presentation
state; engine `TurnId` and raw dispatch markers remain separate lifecycle guards.
Accepted user prompts (including direct skills), new ensembles, Plan handoffs,
implementation reviews and fixes, and background job continuations allocate
sequential 1-based display turns. Numbered workflow cards retain their own titles
with the same ` · #N · HH:MM` suffix. Pending, rejected, management, and
standalone compaction operations consume no turn.
Engine ID gaps or restarts do not affect the display sequence. Each native root
or child pane owns independent numbering; ACP headers, queued/feedback
annotations, and statuses are unchanged.

The local 24-hour `HH:MM` is sampled once when a new live prompt number is
allocated, or when each `ModelCallStarted` is accepted, not on the first token.
Only the hour and minute are kept, without rounding. Retries, clock or zone
changes, and completion cannot change that label. The separate Assistant duration
uses a monotonic clock and includes tool execution. A narrow pane omits the whole
start-time segment before clipping the original title. These observations live
only in the pane's in-memory header ledger. Restored headers show their numbers
without a time or duration; new calls get their own times, even on a resumed turn.

An accepted `ModelCallStarted` immediately exposes a numbered, render-only
Assistant header, before any body arrives. Its identity passes unchanged into
streamed content, web-search entries, intermediate tool responses, and final
output (captured before lifecycle settlement). Visible content for that call
suppresses the empty transient copy, including during tool execution. No empty
message, selectable block, or copy payload is manufactured. Header-only tails
use the same wrapping, gutter, separators, scrolling, and bottom-follow geometry
as streamed headers. Native header identity participates in block fingerprints,
so identical content in successive calls receives its new label while unrelated
blocks remain cached. Clock-only frames update just the title as elapsed seconds
change; body geometry and selection are independent of both time labels.

Live calls count accepted model/tool-loop dispatches, not tools, content blocks,
network attempts, provider retries/continuations, token counting, or compaction
requests. The raw 1-based marker restarts for each runtime loop, but a resumed
ensemble reuses its original display turn and continues after that turn's
observed calls. A dispatch that fails before reaching the network still counts
live. Duplicate, stale, pending, pre-start, idle, and post-terminal markers do
not allocate or revive a header. Missing authoritative call metadata leaves
Assistant output unnumbered rather than inventing call zero. Retries and
automatic compaction preserve the current identity and elapsed timer. Terminal
settlement or restoration drops transient headers, not labels on existing content.

Restore processes transcript records individually, never parsing text or using
the model-input projection. Actual prompts, skills, ensemble starts, Plan
handoffs, implementation review/fix starts and job continuations anchor turns. Each committed assistant `Message` or `ProviderMessage`
consumes one call, including tool-only and opaque-reasoning responses with no
readable body. Responses replay derives an indexed Completed attempt with a
local `transcript-<index>` ID, then commits that same message to it. Tool results,
errors, directives, session metadata, compaction replacement histories, Plan
artifacts and worker reports/reviews consume neither number. Incomplete responses
restore as headerless rows and consume no call. Live attempts inherit the current
call; event-only commit correlation binds them once. Orphan assistant content
stays unnumbered. Failed runtime-only dispatch counts are not recoverable, so
restored numbers can differ from the previous live display; restore is not exact
runtime replay. Subsequent turns continue after the reconstructed sequence.
Accepted edits truncate the old tail and its numbering ledger before allocating
a replacement; pending or rejected edits preserve all labels. Display numbers
never replace `TranscriptEditTarget` prompt ordinals. None of this metadata is
persisted or included in message text, copy/recall, model history, provider
requests, or the cacheable instruction prefix.

`ConversationTail` is a synthetic, render-only final item in the scrollable
transcript, never a replacement for a real message or a persisted/model-input
entry. Pending and active operations retain a monotonic start from the local
`Pending` lock, before engine acknowledgement; authoritative work first seen
from idle starts at that lifecycle observation. Tools, retries, automatic
pre-turn compaction and its awaiting-start phase, and mid-turn compaction all
preserve this whole-operation time. Settlement or restoration drops the timer.
Elapsed text uses completed seconds (`12s`, `1m 05s`, `1h 02m 03s`).

Operation timing renders as a roleless status block without gutter accents,
including wrapped status rows and retry details. The gutter remains reserved
whitespace, preserving alignment and wrapping. A single-cell four-dot corner
rotates clockwise (`⠏ ⠹ ⠼ ⠧`) every 250 ms, using the already observed elapsed
time for the whole operation. Waiting, tool execution and streaming share the
same `⠏ Turn #1 · 12s elapsed` summary, even for a snapshot with no displayable
rows. Unnumbered work shows `⠏ Running · 12s elapsed`. The marker uses the
terminal's `running_summary` ink (amber by default), and the caption uses
`text.secondary`. Preparation, MCP loading and compaction use `feedback.info`
for the marker and muted text, e.g. `⠏ Compacting context… · 12s`.
The status bar stays index-free, for example `Build · Waiting`. Real committed
and streamed messages retain their role headers and semantic accents; opaque
reasoning remains opaque.

One layout-owned blank row separates visible transcript content from status,
never a horizontal message divider. Status directly after committed history
reuses its trailing gap; streamed content or a header-only pending tail gets
its own blank boundary before status. No leading gap is added when there is no
visible transcript content. Streamed messages and pending Assistant headers
participate in chat-to-chat separators. The gap has no gutter accent or selection highlight. Timing and
its spacing stay outside both committed and streaming caches and outside
persisted/model-input data and selection/copy history.

Retry status uses the same info-colored animated `StatusIcon::Running` glyph,
followed by a warning glyph and warning-colored headline/elapsed text, for example
`⠏ ⚠ reconnecting (attempt 3) · next attempt in 4s · retrying up to 4m 41s · 12s`.
The attempt is the upcoming attempt (without an attempt-cap denominator); the
status bar shows `Reconnecting · attempt N`. A second receipt-time countdown
shows the recovery window remaining. Quiet warnings use controller-computed
`will_retry` for “automatic retry” versus “request will stop”.
Plain muted connection-error lines wrap below it. Positive remaining delays
round up to seconds, zero announced delay means `reconnecting now`, and an
expired nonzero delay says it is waiting for the next attempt to start. A scoped
`NetworkStatus::AttemptStarted` ends the backoff display and shows the actual
transport phase during recovery. Routine first-attempt start/connect/awaiting
statuses remain internally tracked but add no network detail to the ordinary
running/streaming display. This resets for each model call. Quiet warnings live
beside the preview rather than replacing it; resumed progress clears them. Turn, model-call, and attempt correlation
rejects stale statuses, and new calls/terminal outcomes clear them. These
metadata events do not fence unread stream previews. ACP reports low-volume
transitions as diagnostics only for quiet warnings, recovery phases, and resumed
progress after a warning/recovery; healthy first attempts remain silent. Only an
actual retry resets answer segments. Animation continues throughout positive backoff, immediate reconnect, and
expired backoff. No retry history is retained in the status block. Scrolling,
selection/copy history boundaries, and existing status-bar precedence are
unchanged. Persistence and handoff warnings still own the primary status field;
the index-free ordinary title remains in its existing detail field. Child-pane
titles likewise have no progress suffix. Narrow status bars retain width-safe
truncation. Header wrapping and selection geometry include the numeric decoration,
without adding headers, status timing, or blank boundaries to selection ranges.

Idle and pending Plan-decision states have no synthetic tail unless a root queue
is nonempty. Queue rows append after operation/network status with the same gap
rules and no gutter accent: optional warning pause header, five mode-labelled
Pending rows, then a hidden-item count. Sanitized single-line previews are bounded
at enqueue and width-truncated for rendering. Queue status remains outside caches,
history, folding, selection/copy and turn targets; composer flags show count/pause.
Native child panes time their forwarded session lifecycle; ACP-only agent panes do not
fabricate native turns or timers. `SessionViews` observes the visible app's
clock immediately before each draw. A 250 ms Tokio interval with skipped
missed ticks triggers redraws only while that visible app is busy; hidden busy
roots do not animate an idle or ACP pane. Hidden native panes still observe
lifecycle receipt, then get a fresh clock observation when displayed, so time
spent hidden is included. Clock-only redraws do not force manual scroll back
to the bottom or invalidate unchanged committed layouts. Event-driven redraws
remain independent of this timer cadence.

Hosts capture authoritative restoration state from the configured engine before
spawning it. `App::restore_session(RestorationInput)` installs transcript, workflow,
selected mode, model profiles/contexts, all reasoning levels and known persistence
health after resetting transient state. The transcript-only `restore` path preserves
configured reasoning for inspect-pane inheritance; bootstrap uses the complete
input rather than relying on setter order. Whole projection replacement gets a new
`ProjectionEpoch`, retiring selection anchors even when positions/IDs repeat.
Native, ACP, hosted and child blocks share a pane-projection allocator instead of
reserved bit ranges. Provider call IDs and durable edit ordinals stay separate.
Restoration sends no commands, live starts or clocks. ACP initializes mode and
workflow from the same host snapshot; its initial restored-Ready publication is
independent of engine events.

`PlanStateChanged` always replaces the workflow snapshot after a live
transition; it is not a startup readiness signal. A newly published ordinary Plan
Ready version opens review with **Revise** selected. Arrows clamp; `n` and numbers
select only; Enter activates an eligible exact-version decision. Esc/Ctrl+C hide
review without deciding, and `p` reopens it. In an idle root with hidden Ready,
composer feedback or `$skill` uses an exact-version typed revision command in Plan
mode; it never approves or implements. Visible review still requires an explicit
choice, and queued work, compaction, ensembles, edits and mode/model management
remain blocked while Ready. Identical snapshots neither reopen it nor reset the choice. Ensemble `Published` displays the canonical artifact without a
dialog, implicit approval, Build transition or fresh-session handoff. Revision settles on the new Plan snapshot; implementation approval settles on `FreshHandoffRequested`. The separate Build slot owns `PlanHandoffStarted` and the Build turn. While a decision is pending,
the dialog remains reviewable but confirmation is disabled, and an early
failure restores the initial or recovery dialog for retry.

Interactive Ensemble Plan uses the shared `WorkerReviewState` reducer and a
serialized root coordinator. Root review v1 records own accepted generations,
explicit revision/digest-bound receipts and revocation; worker JSONL v1 owns ACP
evidence and mirrors host input. Irreversible `/abandon` is accepted by the root,
not inferred from worker evidence. The final confirmation or abandonment and
all ordered immutable outcomes share one `WorkersConfirmed` seal; its existing
`final_confirmation` field accepts either control. At least one participant must
remain and every survivor must have an exact receipt. Abandoned outcomes are
sanitized lifecycle metadata, excluded from model input and reconciliation along
with their captured answers. Abandoning the last participant follows ordinary
ensemble cancellation without a seal or synthesis. Only after durable surviving-worker terminal
mirrors does `ReportsReady` unlock root inspection/reconciliation and canonical
publication. Worker proposals, prose and protocol completion never confirm.
Long-lived actors serialize feedback on the same ACP session, release active-work
permits during idle review, and retain healthy connections. Plan has no host
startup/prompt/user-wait deadlines; the renamed configured deadlines are
Review-only. Reliable review snapshots/results are separate from lossy previews.
A Plan worker pane is its own restricted capability, not a root interactive pane.
Root and live-worker drafts remain editable in Insert mode during pending/active
work. Work admission locks immediately; drafting, undo/redo, images and completion
remain available. The root ensemble turn and provider status labels do not decide
worker capability. A request/target/generation handoff blocks another work item
between an accepted `WorkerControlResult` and its review snapshot, in either event
order. Acceptance clears only the exact unchanged submitted draft; content edits,
undo back to identical text, pending paste and target rebinding cannot revive an old
acknowledgement. Cursor-only motion does not create a new draft identity.
Rejection restores into an untouched empty replacement or retains the rejected
draft for advertised Normal-mode `r` recovery, without replacing newer text.
Explicit freeze/rebind retires frontend requests; a terminal snapshot keeps pending
correlated acknowledgements long enough to settle snapshot-before-result ordering.

Workers reuse the root classifier/editor: popup Enter accepts the highlighted
completion and calls the existing submission path only when the completed whole
draft classifies as a parameterless built-in. Tab/Ctrl-I only complete text.
Nonblank suffixes and images are preserved without automatic control execution;
root ensemble commands and skills remain completion-only even with prompt suffixes.
No matching row makes Enter inert. Enter outside completion inserts a newline,
and Ctrl+Enter classifies the actual draft without accepting the highlight first.
Passive selection, text-only completion and protocol completion are not user
activation. Busy, recall, read-only, clipboard and pending-request protections,
exact Plan-version/worker-revision binding, and acknowledgement handling remain
owned by the existing submission path. This routing is frontend-only and does
not alter provider instructions, schemas, request construction or cacheable prefixes.
Typed worker controls retain separate eligibility from feedback/retry admission;
eligible `/cancel` and `/abandon` can be submitted while busy. Ctrl+C clears only a
focused composer's draft first; from transcript/selection it cancels eligible local
work without touching an unfocused draft. Worker cancellation never escalates to
root cancellation or quit. `/abandon` remains irreversible and has no second
confirmation dialog: explicitly pressing Enter on its valid popup completion
can dispatch it, while Tab and passive highlighting cannot. Normal
`c`/Ctrl+Y confirmation requires an empty draft and an eligible exact revision;
Insert Ctrl+Y is redo. Restored controls require an exact coordinator binding;
abandoned, sealed, historical and ended-run panes are inspect-only. Committed
transcript edits retain a stronger draft lock until durable acceptance/rejection.
Root records restore abandonment even without a worker sidecar mirror; existing
logs still receive strict format/identity preflight. Recovery skips abandoned
execution suffixes, startup, queued dispatch and finalization. Actor exclusion is
fire-and-forget after root durability: stop prompt/callback lifetimes and the
driver with bounded cleanup, release active capacity, then best-effort persist
its abandonment mirror and sanitized outcome. Mirror failure cannot undo consent
or block siblings. Scoped cleanup also closes exact questions on hard task abort.
Artifacts and prior transcript evidence are retained, not rolled back. Image-bearing inputs use v1 root-review/worker-journal formats, without migration
shims. Complete unsupported records are never trimmed as crash debris.

### ACP input presentation

ACP panes carry an explicit `TranscriptAppearance::Acp` through live worker,
frozen and historical states. Native adaptation leaves prompt metadata absent;
composer availability, titles and the diagnostics toggle never determine appearance.
The presentation reducer groups an input's existing text/image blocks by the first
block's stable ID. Only that block owns a display-only `PromptAnnotation` with
origin, host generation/request correlation, latest attempt, cancellation intent
and lifecycle. Text remains literal, image order/ordinals and per-content copy
payloads remain unchanged. No header decoration becomes a selectable block.
Plan-scope resets remain independent of origin: all accepted review inputs retain
the review scope, including Initial inputs.

The role header owns one mutable phase badge. Queued (`○`), dispatched (`⠏`),
cancelling (`⠏ cancelling`), recovering (`⠏ recovering N`, retaining the latest
attempt number), failed (`✗`) and interrupted (`◼`) are projections of correlated
host evidence. The running glyph is info-colored; separate cancelling/recovering
explanatory spans are warning-colored.
Successful settlement remains terminal internally but removes the badge. Duplicate
request IDs, mirrored transitions, stale attempts and late terminal updates are
guarded before changing headers or echo queues. Routine lifecycle history lives in
chronological muted `Host review` diagnostics under `d`; transparent metadata does
not split an active assistant text/reasoning segment. Input success is neither a
confirmation receipt nor implementation permission.

Quiet cards use the existing panel surface and user accent, with a small inset
that shrinks at tiny widths. Literal grapheme wrapping uses the effective inner
width. The same cached physical rows measure card surfaces, role accents, headers
and selectable bodies; headers, separators and gaps stay outside body selection.
Selection overrides the panel, and decoration clips to the viewport. ACP role
accents follow each block/group instead of inheriting the first role of a mixed
entry. Cache fingerprints include appearance, inner width and header/group context;
a badge change touches only its header owner, preserving unrelated Markdown and
completed-tool layouts. Native transcript surfaces and gutters are unchanged.

Outcome/audit notices reuse diagnostic blocks with semantic tones and
`BlockVisibility::Always`; visibility, not kind, distinguishes normal notices from
raw diagnostics. Snapshot and mirror paths upsert review notices by control receipt
or generation/outcome identity. Provider, connection and payload errors remain
independent. A surviving non-replay, nonempty Markdown publication suppresses the
fresh-publication notice after successful settlement; replacement/removal and
failure follow host candidate/retained semantics. This bookkeeping never grants
eligibility. Both staged non-review replay commit/rollback and interactive review
echo suppression remain presentation-only. Typed tool-result outcomes and optional
display diagnostics persist outside model messages and travel in ACP
`_meta["zevria.toolResult"]`; malformed or uncorrelated sidecars are ignored.
Tool argument normalization happens at the presentation boundary once, while raw
arguments/output remain available for copying. Error-prefix text is not outcome
evidence. These sidecars intentionally disclose display metadata to ACP peers and
logs, without changing provider-facing result text or the cacheable prompt prefix.

### Shared status and logical tool headers

Tool-call suffixes, hosted web activity (native and ACP), subtask rows,
checklist/task/reconcile markers, prompt badges and the operation tail use the
single-cell `StatusIcon` vocabulary. `StatusIcon::color()` maps meaning to the
existing semantic theme tokens, in generated light/dark themes and the fallback:

| Icon | Meaning | Unselected foreground |
| --- | --- | --- |
| `○` | Pending | `text.muted` |
| `⠏ ⠹ ⠼ ⠧` | Running | `feedback.info` (Turn summary: `running_summary`) |
| `✓` | Done | `feedback.success` |
| `✗` | Failed | `feedback.error` |
| `⊘` | Denied | `feedback.error` |
| `◼` | Interrupted/cancelled | `feedback.warning` |
| `–` | Dismissed | `text.muted` |
| `•` | Successful update | `text.muted` |
| `?` | Unknown/unconfirmed | `text.muted` |

TUI adapters map subtask Starting/Running to Running, Completed to Done, Failed to
Failed, and Cancelled to Interrupted. Ensemble rows and pane badges use the same
semantic mapping; abandoned workers are muted rather than success-colored. Checklist and task items
map Pending/InProgress/Completed to Pending/Running/Done; unknown checklist states
use Unknown. Recorded reconcile decisions map Applied to Done and
ObjectivelyInapplicable to Dismissed. Unavailable decisions map RootQuestionRequired
to Pending and ObjectivelyInapplicable to Dismissed, retaining those disposition
labels. `⚖` identifies a disagreement row type, not an outcome.

Every visible logical tool header begins with display-only `◆`, including
specialized native tools, ordinary ACP tools, hosted activity and child rows.
The prefix and ordinary labels use `roles.tools`; each status glyph has its own
semantic foreground. Wrapped continuations, bodies, list items, diffs and
diagnostics do not acquire extra diamonds. Fully covered launch batches remain
hidden; partial-launch count notices deliberately have no aggregate status.
Completed task item text stays muted. Final `style_selected_line` styling always
overrides semantic icon foregrounds, including folded summaries.

Specialized outcome evidence is preserved: a confirmed task update uses `•`, a
dismissed question uses `–`, and task/reconcile completion without both a result
and success metadata uses `?`, never an unearned `✓`. Hosted activity retains
its per-action confirmation rules, full grouped counts and source ordering.
Error-body visibility and compact diff eligibility are independent of glyph color.
Operation tails, job output titles and the Subtasks overlay advance running
frames every 250 ms; cached rows and badges use frame zero (`⠏`). Clock-only
frames do not invalidate completed content layouts. Fold summaries reserve status space and may omit `◆` only in
the explicit tiny-width status-only fallback; zero-width areas paint nothing.

Status glyphs and colors are presentation-only; they do not grant confirmation,
baseline selection, synthesis or implementation authority. Raw provider messages,
tool execution results and cacheable prompt prefixes remain unchanged. Theme
palette generation and arbitrary assistant Markdown list semantics are not part
of this refactor.

Normal-mode transcript navigation uses `Ctrl-B` / `PageUp` to scroll up one
visible page and `Ctrl-F` / `PageDown` to scroll down one visible page. `Ctrl-U`
and `Ctrl-D` scroll up and down half a page. A full page is
`max(1, visible_rows)` and a half page is `max(1, visible_rows / 2)`, rounded down,
using the last reconciled conversation viewport height, not terminal height or
the cached selectable-content window. Consecutive keys work before another draw;
after resize invalidates measurements, navigation uses the one-row fallback until redraw. Unmeasured and zero-height viewports
use the one-row minimum. Upward movement saturates at the top and detaches live
tail follow; downward movement clamps and re-pins only at the rendered bottom,
including streaming content. Insert pages its measured editing viewport; completion
pages its list. Plan review pages the reviewed transcript while arrows select
choices. Dialog lists clamp and use their own measured viewports; detail views pan
content. Home/End use the same focus-local target. Ctrl page/half-page chords belong
only to Normal and Select; composer editing, dialogs and pickers keep ownership. In inspect
panes, Ctrl-D scrolls while plain `d` still toggles diagnostics.

Lowercase `v` in Normal mode enters transcript Select mode immediately;
double Esc remains an alias and can also leave Insert mode before selecting.
Both enter **Message scope**, highlighting the whole logical message
(`HistoryEntry`) containing the lowest semantic item with any selectable content
row in the current conversation window, not the newest item in history. That item
remains the cursor for subsequent Block scope. Partially visible items count,
including an item surrounding the whole viewport. The cache retains every visible
item's wrapped row range even when unselected, preserving original content indices
through diagnostics filtering. Painting and hit testing share entry extents,
including trailing gaps; ensemble ranges measure each segment once, including
wrapped worker failures but excluding role headers and confirmation summaries.
Conversation role headers,
separators, gaps, compaction dividers, and native streaming/status tails are not
new selection units. Plan artifacts/handoffs and errors retain whole-entry
ranges; empty-content placeholders and visible ACP diagnostics remain eligible.

Entry queries only valid render-derived geometry from the actual
`FrameLayout::conversation_content` rectangle, after workspace-header and composer
allocation and viewport reconciliation. Before a usable render, in zero-area or
invalidated panes, or with only nonselectable rows visible, either shortcut leaves
the pane in Normal mode without changing scroll or follow intent. Geometry
measurements expire on content replacement, restoration, diagnostics toggles,
resizing, composer reallocation, and pane activation without unnecessarily
discarding reusable block layouts. Input validates cached coordinates against
current semantic eligibility;
there is no off-screen or newest-item fallback.

Selection entry uses the shared pane-local input path in root, worker, and
read-only inspection panes, including while work is active; it does not require
edit or submit permission. Insert mode and completion still type `v`, `Ctrl+V`
retains clipboard paste behavior, and Plan review and capturing dialogs keep
input ownership. Pressing `v` while already selecting does not toggle or reset
the selection.

Successful entry detaches follow but persistently suppresses selection-driven
revelation: only the visible portion is highlighted, and repeated renders, copy,
ignored keys, and updates revalidating the same coordinates do not scroll. The
reveal flag is interaction state, not a one-frame marker consumed by rendering.
Explicit `j`/`k` or Up/Down navigation requests revelation even when clamped to
the same first or last target, preserving the directional oversized-item behavior.

Message scope moves between entries with selectable content, placing the cursor
on each entry's first visible block. `Enter` enters **Block scope** at the cursor,
first unfolding the message if necessary. Block navigation stays inside the entry
and clamps at either end; `Enter` on a launch/worker block opens its child pane.
`Esc` in Block scope returns to Message scope on the same entry; `Esc` in Message
scope exits Select mode. Scope changes clear reveal intent and pending `yy`
without moving the cursor or scrolling. If a cursor block becomes hidden, Message
scope retargets the entry's first selectable block; Block scope instead clears an
invalid selection. Structural replacements that explicitly clear selection still
honor that invalidation contract. In ACP inspect panes, one entry is a whole
prompt cycle (prompt card, assistant content, and tools), so Message scope selects
that cycle; Block scope reaches its individual parts.

In Message scope, `y` copies every visible item's primary copy payload, joined by
blank lines; `yy` is the same as `y`, never tool output. `Ctrl-E` recalls via the
first editable block, or the ensemble's prompt row, regardless of the cursor's
block. Existing recallability and pane/busy gates still apply. In Block scope,
`y` copies the selected content or tool parameters and `yy` copies tool output;
`Ctrl-E` targets that exact block. Folding does not alter any copy/edit payload.

Block-scope `Y` is a separate **readable-list** action, advertised as `Y list` in
composer and inspect hints when space allows (compact narrow hints remain short):

| Target/action | Clipboard payload |
| --- | --- |
| Checklist `y` or `Y` | `<icon> text`, retaining `(priority)` when present |
| Subtask `y` | `kind · title <icon>`; no newly copied workspace or private fields |
| Native tool `y` | Unchanged raw primary arguments; submit-plan still copies its Markdown |
| Native tool `yy` | Unchanged result payload |
| Native task/reconcile `Y` | Compact header plus resolved operation icon, then full explanation/list rows in source order |
| Web primary copy | Existing summary text and full grouped outcomes, byte-for-byte unchanged |
| Message-scope `y` | Existing concatenation of primary payloads; only checklist/subtask primary contents change |

Readable native-list copies retain failed/denied/interrupted update context and
full item text/identifiers (including reconcile supporting text), not viewport
truncation, ANSI styles, selection decoration, fold summaries or `◆`. Rendering
and copying use shared presentation projections, never stripped screen lines.
Malformed recognized task/reconcile arguments fall back to their existing raw
primary copy; unsupported block types have no `Y` action. `Y` clears pending yank
and fold chords, so `y → Y → y` ends with primary copy, not result copy. It is not
a third yank press and does not change Message-scope copy, Insert typing, `Ctrl+Y`
or dialog key ownership. Underlying arguments, results and transcript data are
never mutated by these projections.

In Select mode, `Ctrl-U` / `Ctrl-D` jump to previous / next user targets. Message
scope skips all targets in the current entry and finds the next entry holding a
user target. Block scope searches from the cursor, including same-entry targets,
then returns to Message scope. Native text/image blocks form one user target;
mixed-role ACP entries use displayed user-role groups, including read-only
prompts. Roleless diagnostics do not split groups or become targets. Jumps land
on the target group's first visible user block. `/ensemble-plan` and
`/ensemble-review` prompt rows are targets, but their workers are not.
Assistant/system content, tools/results, diagnostics, errors, plan
artifacts/handoffs, and compaction dividers are skipped. Jumps never wrap: without
a target, the cursor and viewport remain unchanged (Block scope still returns to
Message scope). Successful jumps request revelation with the existing oversized
selection rules and stay detached in Select mode. Full-page shortcuts are not
added to Select mode.

**Transcript folding.** Select mode uses Vim `za` / `zc` / `zo` to toggle / fold /
unfold the selected **message** in Message scope, or the selected **block/item**
in Block scope. Normal and both Select scopes support:

- `zR`: clear every Span, Message, Block, and Item key and transient preview fold;
- `zm`: reopen each display turn's final output, preview prompts, and summarize
  adjacent activity in one row;
- `zM`: reopen only the last display turn's final output and preview older final
  outputs alongside their activity counts. If the last turn has no final output,
  no answer is expanded. `zm` after `zM` restores older final outputs, not the
  rest of their turns.

Display turns start at native Prompt headers, including ensemble prompts, Plan
handoffs, and job continuations. Headerless entries join the current turn (a
leading headerless run is a turn of its own). Final output means a submitted or
published Plan artifact when it is the result, or a completed assistant answer.
The reducer distinguishes terminal replies from interim tool rounds and keeps
answer parts by stable block ID. An indexed Responses answer uses only the
final answer item's parts and citations, not earlier prose or hosted actions.
Restore uses committed response and turn evidence; headerless projections
without completion metadata use the last eligible answer group. Known
incomplete attempts, errors, and trailing notices are not final output.

The actions recompute Span keys around protected output, standalone prompt
Message folds, and compaction dividers. A shared entry stays open, with bulk
intent keyed to each visible non-answer block. Protecting an answer or Plan
clears only folds that would hide it. Rendering derives activity runs from
adjacent visible bulk-folded blocks. The run's first block owns the row, unless
it immediately follows a span and leads the next entry: then the span absorbs
that run. Hidden diagnostics do not split a run and are not counted.

Span keys sit above Message keys, which sit above inner block/item folds. `zo`
or `za` on a summary opens its whole group: a span and any absorbed blocks, or
all members of a standalone run. Nested manual folds inside a span or message
are preserved; `zc` is a no-op on a summary. A covered selection snaps to its
visible representative, entering Message scope if represented by a span or
folded message. Block navigation skips merged members. Prompt jumps use the
representative if the prompt itself is covered. Compaction dividers and hidden
diagnostics are not fold targets. Any intervening key disarms the `z` prefix;
in Insert, `z` is ordinary text.

Bulk intent applies to a snapshot, not to future content. An attempt that can
grow in place is folded only by block identity; a bulk-only preview fold on an
answer is released at commit. A message-only tail fold expires with its latest
snapshot, without hiding progress controls. New entries arrive expanded and
previously expanded final answers aren't folded on starting another turn.

Both clients use the same semantic counts, for example `2 thoughts · 3 searches
· 1 page ✓`. Counts describe work, not history entries or wrapped rows. A span
with an older final output stores the first answer block's stable identity (or
the Plan entry) and previews its first non-empty line without Markdown markers.
Final answer parts aren't counted as interim prose. The preview takes priority
over muted counts in a narrow pane. A span without a final output shows counts
and an aggregate status glyph when applicable. Numbered prompts keep their
header and first line.

The summary always takes one row; covered entries render no lines or gaps.
`ConversationCache::entries()` remains the rendered view, while a separate
covered-layout cache keeps the real layouts for reuse on expansion. A standalone
run's items share the lead's row range. `Enter` opens the selected summary; when
opening a span, it stays in Message scope on the span's first entry. `y` copies
all represented content with the usual visibility and primary-copy rules;
`Ctrl-E` recalls only the representative entry, not the whole span.

A message folded locally keeps its first visible block's role/native header
and at most **one preview row**: `▸ <first body line> · N blocks · M more rows`. The block
count is omitted when N is at most one. M counts the wrapped rows hidden at the
current width, honoring inner folds—exactly what unfolding the message would
reveal. All visible item indices map to the summary row, and only that row is
selected. ACP summaries retain the first block's card inset and decoration.
Plan artifacts, handoffs, and errors fold below their header; an ensemble folds
its prompt, confirmation summary, and workers together below its header. Inner
text block folds use `▸ <first line> · M more rows`. Tool/subtask block folds and
single-block message folds instead retain a typed logical header with resolved
status/outcomes in the layout cache: `▸ ◆ label… <status> · M more rows` when space
permits. No status is recovered by scanning strings or assuming the first body
line contains it: multiline commands keep their actual outcome even though expanded
rendering appends it to the last command line. Message folds leave a single-row
text body alone. Bulk activity rows use the worst available member status in the
shared web-status ordering and omit details like web queries and page cards.

Summaries use terminal display width and grapheme-safe truncation and stay within
one physical row. Status space is reserved first; optional row counts and labels
yield space. At widths too small for the standard prefix and outcome, a status-only
fallback is used for local tool folds; zero-width areas render nothing. Grouped
web outcomes in local folds retain the complete ordered counts when they fit. Otherwise they prioritize Failed, Denied,
Interrupted, Running, Pending, Updated, Dismissed, then Done, with an omission
indicator when possible—mixed outcomes never degrade to a misleading lone `✓`.
Expanded rendering and copying keep every outcome/count. Partial-launch folds stay
statusless and retain their missing/requested-count meaning. Normally hidden
command and successful ACP output stay hidden. Copy payloads, identities, fold
intent, selection ranges and wrapped-height accounting remain independent of the
summary's visual truncation.

Folds belong to each root, worker, or inspect pane independently: they are never
persisted, sent to the provider, or applied to conversation/model state, so the
provider's cacheable prompt prefix is unchanged. Stable identity aliases retain
block folds across ACP rewrites; Message keys survive while their entry has any
blocks. Span keys survive while their full range still exists and contains at
least one selectable item (including currently hidden diagnostics). Accepted
edits prune removed entries/items and spans truncated at either boundary;
restore or projection replacement clears folds. Fold mutations capture the top
visible conversation block and clamp its within-block offset to the new height.
Any block in a message-folded entry resolves to that entry's offset, clamped to
its rendered height; a new anchor inside the folded entry uses its first visible
block identity. An anchor anywhere inside a span resolves to the representative's
summary row; a new anchor on that row uses the representative's first covered
block identity at offset zero (or falls back to row clamping for a non-conversation
representative). The resolved semantic row is then separately clamped to the new
scrollable range's maximum viewport start. In-range anchors remain exact; anchors
near the new bottom use the nearest legal viewport start, keeping the first frame's
visible range and paragraph offset consistent without re-enabling follow for a
manually scrolled pane. Live-tail follow stays pinned to the bottom. Missing anchors, inter-entry gaps,
and entries without semantic anchors (plans, ensembles, errors) fall back to
ordinary row clamping. Selection revelation still applies afterward with the
existing oversized-selection rules. Full semantic content remains
available for copy/edit and, after entering Block scope, child inspection. The
uncommitted streamed tail is always expanded and exempt from folding.

Ordinary viewport reconciliation still clamps after resizing or content shrinkage.
The first Esc enters Normal, the second must arrive within 500 ms, and selection
exit, recall cancellation, menu dismissal, and copy/open actions retain their
existing semantics. Root, worker, and inspect panes use this shared `App` path.

Conversation reducers return `ConversationChange` with the earliest cache
invalidation boundary, selection/viewport reconciliation, and discarded
ensemble run IDs. `App::reduce` converts cross-runtime consequences into
explicit effects such as `PruneEnsembleRuns`; `SessionViews` consumes them
immediately and rebases pane navigation. There are no hidden drain queues or
one-frame replacement markers. Rendering consumes a derived conversation tail,
a semantic pane-owned status view, and action-only composer chrome. It computes
`FrameLayout` first, then renders status, borderless transcript, lower surface,
ordinary-composer hints, and any command menu without early returns that skip
shared chrome. Direct `App` rendering does not request global header space;
`SessionViews` requests it, paints the visible pane, paints the workspace
header, and then reuses the returned protected modal body for picker and
question placement. App rendering may mutate only `ViewState`;
modal rendering may mutate only viewport state owned by `SessionPicker` or
`QuestionDialog` plus the question dialog's measurement/reveal cache.
No render path mutates session, workflow, composer text, persisted state, or
question answers. Monotonic clock observations belong to input handling,
lifecycle reduction (`reduce_at`), and the runtime, never to rendering; the
renderer derives timing text and animation from already observed session time.

### Immutable selected theme and Zevria Dark fallback

The TUI owns the terminal canvas and targets 24-bit-color terminals. Every
frame begins with the process's selected semantic canvas and foreground.
Without a `[theme] name = "..."` selector, the unchanged Zevria Dark canvas
(`#282C34`) and primary foreground (`#E5ECF5`) remain the default. That built-in
canvas is anchored to
[Ghostty's static default](https://github.com/ghostty-org/ghostty/blob/main/src/config/Config.zig),
not queried from a user's terminal configuration. No production renderer emits
`Color::Reset`, named ANSI colors, or an ANSI fallback. Composer and Plan
controls use the panel surface (built-in `#30343D`), while command,
session-picker, and question modals use the overlay surface (built-in `#333842`).
Decorative and strong boundaries use separate semantic references. Any renderer that
clears cells immediately repaints its semantic surface, so
startup, session switches, compact layouts, gutters, status padding, and modal
teardown never expose the terminal's configured background. The composition
root uses the public `zevria_tui_widgets::render_startup_frame` entry point for the
Connecting and Resuming states instead of duplicating palette knowledge.

`zevria-theme` retains authored OKLCH coordinates beside the built-in references.
Its focused modules define the strict saved schema, deterministic Rust
OKLCH generator, and pure post-quantization contrast/CVD validation. One
centralized reference-to-semantic graph maps 27 concrete colors to 38 fields in
`surfaces`, `text`, `workflow`, `roles`, `feedback`, `content`, and `syntax`.
Frontend adapters consume the public read-only process-lifetime `zevria_theme::theme()` accessor rather than
fixed constants or raw RGB values. Build, Plan, Review, and Explore keep stable
workflow accents, speakers/tools use independent role accents, and feedback
retains recognizable meanings. Markdown, diffs, status, workspace metadata,
scrollbars, prompts, tasks, and the programmatic Syntect theme use that graph.
Syntect's grammar cache is independent; its one-time color cache is constructed
from the installed tokens.

The offline `zevria theme generate --name ocean --background '#1E1E2E'` command
saves a full versioned definition to `$HOME/.zevria/themes/ocean.toml` and selects
only its name in the configuration chosen by `ZEVRIA_CONFIG`. Storage is always
global, never workspace- or configuration-directory-relative. Theme publication
uses a stable store lock and no-clobber staging; selector updates use the shared
`.skills.lock` transaction after acquiring the store lock. Both files are
prepared first, then the theme is committed before the selector. A selector
failure leaves the file intact and reports “saved but not selected”; identical
file reuse makes retries safe. Reset removes only the selector and preserves
saved files. See [themes.md](themes.md) for commands, constraints, and recovery.

Normal configuration parsing validates only the name-only selector, never a
theme file. The interactive composition root loads and validates the selected
file and installs its tokens before terminal initialization, startup frames, or
highlighting. Explicitly selected broken themes fail instead of silently falling
back. ACP/headless startup does not load theme files. First use freezes the
built-in fallback for library callers; late or repeated installation is rejected.
There is no hot reload or cache invalidation: root/child/ACP panes, session
resume, and fresh Plan handoffs share the same palette until process restart.
Configuration changes in another process apply only on a subsequent launch.

Message and block selection patch only the background of the visible body
after paragraph and diff rendering. The same measured range drives reveal and
paint, including internal blank rows but excluding role headings and message
rules. No marker or synthetic padding enters the transcript. Nested Markdown,
diff and syntax foregrounds and modifiers survive. Character and visual text
selection instead use the theme's separate text selection pair.
Palette contract tests require normal
text pairs and every semantic foreground to meet WCAG AA 4.5:1 on all three
surfaces, selected text to remain at least 4.5:1, and strong borders, focus
indicators, and selection boundaries to reach 3:1 against adjacent surfaces.
Full-severity protanopia, deuteranopia, and tritanopia simulations additionally
enforce minimum pairwise OKLab separation for all workflow and feedback
accents. CVD simulation is a quality check, not a guarantee of identical
perception for everyone. Labels, icons, markers, and modifiers remain non-color
cues; color never carries lifecycle meaning alone.

The composition root seeds `App` with the five configured `ModelProfileRef`
assignments before restoration. `SessionViews` retains that immutable map behind
one `Arc` and shares it with every later live or restored child and ACP pane.
A configured profile is only a pre-event display fallback. `UsageUpdated` and
`ContextUsageUpdated` metadata is authoritative for its `ModelRole`; changing a
role's observed profile clears response/context companions tagged with the old
profile before accepting the new snapshot. Build, Plan, Review, Explore, and Builder
therefore never reuse another role's accounting, and stale turn IDs remain
inert. ACP panes share the map for construction consistency but deliberately do
not display it because the ACP protocol does not expose a worker model identity.

Sessions and maintenance operations have no model-call count ceiling. Provider
transport retries and timeouts, cancellation, and context-capacity admission remain
independent safeguards. The engine resolves the submitted mode through the
composition-supplied `SessionPolicies` once, then clones that immutable policy
into preparation of every `ModelRequest` in the model/tool loop. Each request
carries complete rendered `instructions`, ordered `input`, its provider-neutral
`model_role`, explicit ordered `tools`, `forbid_tool_calls`, and an optional
`allowed_tool_names` enforcement list. Providers render the supplied declarations,
not a live registry snapshot. Application, file
guidance, workflow policy, capability modules and the eligible catalog live in `instructions`; only
skill bodies/revocations, typed request directives, and additional tool declarations
remain ordered input. Root Build selects Build; Plan selects Plan. Child kinds select Explore
or Builder regardless of nominal Build session mode. Request-local orchestration
adds no model role, route, or assignment. UI changes cannot alter an in-flight policy or catalog.

`InstructionSet::render` purely joins modules in fixed order: engine protocol,
optional application, optional file guidance sorted by component key, workflow,
command conventions, hosted search, inspection/scratch policy, and eligible skills.
Only applicable capability modules are included. Each workflow begins with a
one-line JSON declaration in fixed field order: `scope`, `tools` (allow-list or
`"registered"`), `skills`, optional `subtasks`, optional conditional `orchestration`,
optional `workspace`, and optional
`inspection`. The renderer adds headings, not policy prose. Validation rejects
inconsistent capabilities and embedded capability modules. Custom `session.preamble`
replaces only identity and engineering practice; shell conventions remain engine-owned.
The set is included in capacity estimates and request fingerprints, never persisted. The
eligible catalog contains installed names/descriptions without activation flags
and ignores pins, preserving byte-identical instructions across activation and
tool continuation. Providers send `request.instructions` as the sole top-level
instructions. Raw system messages are rejected, not lifted.

A deterministic reducer validates typed directive content, full skill pins,
correlated tool continuations and checkpoint boundaries. Directives stay in the
live `Conversation.items` sequence and persist at the same positions as dedicated
`zevria_skill_directive` records. Each stores only version 1 and its semantic
payload; loading validates the version and re-renders the exact model-facing text.
Append, atomic rewrite and degraded-writer repair write every item. Required
updates validate the full sequence before commit. Completed tool results, embedded
full activation pins and directives remain one truthful live batch even if
persistence fails. Further generation waits for repair. Once a transcript is
materialized, disk equals all live items and indices match physical lines excluding
blanks. Pending new sessions retain pre-conversation state only in this same item
sequence; there is no separate writer or frontend buffer. Directives stay hidden
in TUI/ACP.

Resume restores workflow/model selections, full historical pins and directives
at their recorded positions. Replay validates each directive against its pin and
restores effective state before dispatch. Current captured application/file
guidance, workflow policy and catalog are rebuilt; reconciliation emits only
necessary changes. Unchanged bodies or revocations are not appended again. There
is no separate instruction-state file; skill directives are part of the JSONL.
Obsolete application/file guidance is not reconstructed.

Tools retain per-mode permission lists and stable registration order. Catalog
availability does not change skill-capable tool lists. Advertised declarations
are window-latched rather than rebuilt from each mode's permission list. Appended skill bodies/revocations
preserve exact input-prefix continuity. Mode/synthesis switches and catalog
mutations change instructions, requiring full replay even when tools are unchanged.
Standard → orchestrated → Standard Build requests instead append typed request
boundaries/corrections without changing fixed instructions, catalog, or tool order.
The existing session/profile
cache key is unchanged and never substitutes for exact continuation checks.
The prefix requirement applies to live and resumed sessions, including intentional
edit and compaction resets. With unchanged instructions, tools and policy, resume
retains the pre-shutdown input prefix. Changed guidance or catalog metadata can
still break cache reuse; no server-side retention or recomputation schedule is
promised. Only current-format histories are supported. If a crash interrupts a
current trailing directive append, the next prompt reconciles missing directives
from retained pins and current policy after valid lifecycle recovery.

The Responses router combines required provider/model/reasoning assignments in
`config.toml` with provider capabilities in its sibling `models.jsonc`. For example,
the catalog contains only providers and their models:

```jsonc
{
  "providers": {
    "openai": {
      "base_url": "https://api.openai.com/v1/responses",
      "api_key": "replace-with-api-key",
      "supports_websockets": true,
      "models": {
        "gpt-5.6-sol": {
          "context_window_tokens": 272000, "input_token_limit": 272000,
          "retained_user_tokens": 20000,
          "reasoning_levels": ["low", "medium", "high", "xhigh"],
          "reasoning_summary_level": "detailed"
        }
      }
    }
  }
}
```

Store the matching complete assignments in `config.toml`:

```toml
[modes]
plan = { provider = "openai", model = "gpt-5.6-sol", reasoning_level = "high" }
build = { provider = "openai", model = "gpt-5.6-sol", reasoning_level = "medium" }
review = { provider = "openai", model = "gpt-5.6-sol", reasoning_level = "high" }
explore = { provider = "openai", model = "gpt-5.6-sol", reasoning_level = "low" }
builder = { provider = "openai", model = "gpt-5.6-sol", reasoning_level = "high" }
```

`config.toml` also retains session/skills/theme/ACP/ensemble/command/log settings.
`ZEVRIA_CONFIG=/x/work.toml` also selects `/x/models.jsonc`; no extra environment
variable exists. First run creates missing files with `0600` permissions and stops.
`jsonc-parser` accepts comments and trailing commas, but no other loose syntax;
the catalog is never rewritten by model management. `toml_edit` preserves assignment
comments and value decoration in both inline and ordinary TOML tables.

Provider keys and model IDs are exact, case-sensitive durable identities. A
provider owns endpoint, literal-or-command credential source, transport capability,
compatibility flags, exact-count policy, additional request parameters, and a
model catalog. Responses can configure remote compaction. A model owns its physical
context window, optional hard input-cost ceiling, retained-user budget and supported
`reasoning_levels`. Responses models configure `reasoning_summary_level`; Messages
models configure required `max_output_tokens`, `thinking_display` and optional
`refusal_fallback`. Every mode requires an explicit supported
`reasoning_level`; there is no model-wide selected/default level. JSONC `modes`
and model-level `reasoning_level` are obsolete and rejected, without migration.
There is no built-in provider catalog, field-wise provider merge, model alias,
environment credential override, or legacy `[openai]` migration.

Provider `credential.rs` owns strict credential parsing, redacted handles, and a
single-flight `Arc`/async-mutex cache per loaded provider entry. App parsing binds
helpers to the absolute `models.jsonc` directory before routing clones are made.
Validation, routing, `/model` preparation, and revisions never execute helpers.
Keys are resolved only for authenticated HTTP exchanges and WebSocket handshakes,
not socket messages. One 401 refresh repeats the same prepared body within that
exchange, outside transport deadlines and recovery accounting. Nonzero exits,
helper timeouts, and post-start pipe/wait I/O failures enter completion recovery
as `credential_helper`, without affecting WebSocket fallback; other helper
failures are terminal. Each failure logs and surfaces the redacted diagnostic.
All models and root/child factories share the entry's cache. New/resumed sessions
reload empty caches, and ensemble subprocesses own independent caches. No
credential or refresh state changes the cacheable prompt prefix,
session/provider/model cache key, or healthy WebSocket continuation. See the
[credential contract](responses-compatible.md#command-provided-api-keys).

`ModelRouting` resolves all five required assignments (including `builder`, with
no Build/Explore fallback; existing configurations must migrate) and the complete selectable catalog
at each new/resumed session's construction, using the configuration path captured
at startup (including `ZEVRIA_CONFIG`). The root `ProviderRouter`
contains only Build, Plan, and Review routes, deduplicates exact
`(provider key, model ID)` matches, and lazily constructs each profile's
single-model runtime on first use. Every slot has independent retry and failure
state; Responses slots also own WebSocket/HTTP transport, continuation and sticky
HTTP fallback, while Messages slots use stateless HTTP/SSE. Build and
Plan use their matching roles; Ensemble Plan uses Plan; Ensemble Review keeps a
Build UI workflow mode but explicitly uses Review; Explore children use Explore
and Build children use the distinct Builder role. Neither child role is installed
in the root router merely because its profile is selectable.
A failure or HTTP fallback in one slot cannot poison another slot.

`providers.<name>.network` in `models.jsonc` follows `ProviderEndpoint` and
`ResolvedModelProfile` into every runtime, including model switches and internal
Build/Explore children. Its optional, field-defaulted settings are
`connect_timeout_seconds: 30`, `request_start_timeout_seconds: 30`,
`stall_warning_seconds: 30`, `response_idle_timeout_seconds: 180`,
`recovery_window_seconds: 300`, and `max_attempts: 30`. Durations must be positive
and representable, warning shorter than inactivity, and attempts positive.
Provider `recovery.rs` owns the shared Responses/Anthropic controller, runtime
policy, monotonic progress clock, and capped jittered backoff;
Responses protocol classification owns meaningful advancement and duplicate/
prior-response filtering.

Router initialization is local: its first completion's connection establishment
shares the same controller as dispatch and streaming. Recovery schedules retries
within a five-minute outage window measured from the later of the first attempt
or last meaningful progress across attempts. The window never interrupts running
attempts. Thirty attempts are an absolute cap; four failures after progress stop
recovery to bound repeated partial-generation cost. Backoff starts at 0.5 seconds,
caps at 15 seconds with 75–100% jitter, and resets its exponent on progress.
Server millisecond or numeric delta-second hints replace backoff; hints beyond
the remaining window stop immediately. HTTP headers initially have 30 seconds,
escalating after local header timeouts to 60/120/180 (the idle cap). Longer header
waits show quiet warnings. WebSocket write and connect defaults remain unchanged.

WebSocket gets two attempts before fallback, not counting helper failures. HTTP
426 selects sticky HTTP immediately; other fallback becomes sticky only if its
first HTTP outcome is a success, ignoring helper failures. If HTTP also fails
retryably, fallback remains provisional for that request. The next request
restores WebSocket with a fresh generation/full input, allowing one WebSocket
attempt before fallback. One progress
watchdog runs after request start, before the first event and throughout streaming:
warn at 30 seconds of silence, abandon/finalize at 180. Arbitrary reads, keepalives,
unknown metadata, duplicate statuses, and late prior-response events cannot keep
a response alive. Reasoning/function arguments/hosted-search advancement can;
there is no total wall-clock limit on useful work. The SSE read future survives
warnings, and timeouts finalize hosted-search records before retry. Timed-out or
cancelled WebSocket pumps are terminated and cannot be reused.

Recovery stays inside one provider completion and reuses its immutable
`PreparedRequest`; it never restarts the core tool loop or redispatches completed
local tools. Partial tool calls cannot execute or become completed records.
Remote work may repeat after disconnects. Instructions, tool order, input, routing
headers, and cache keys are unchanged; network metadata never enters provider
payloads or the cacheable prefix. Cancellation keeps the existing core select
and interrupts connect, request start, streaming, warnings, and backoff. Exhaustion
returns one actionable Display-complete failure with attempt count, elapsed time,
stop reason, category/full cause chain and category-specific advice (header
versus idle timeout, network/proxy or provider availability). Both adapters share
WARN logging with bounded URL-redacted causes and recovery state. Responses HTTP
408/429/5xx and in-stream transient codes retry; `insufficient_quota` and typed
input-size failures remain terminal. Server retry overrides/hints apply across
adapters; see `responses-compatible.md` for the classification table. Token counts and remote compaction retain their
own bounded request deadlines; summaries inherit the completion watchdog. Local
tools, approval waits, healthy parked sockets, and external ACP workers are not
replayed or given these timers; external Review deadlines and unbounded Plan
worker policy are unchanged.

Build, Plan, and Review project one shared root transcript through the active
profile. Each role's resolved context policy controls pre-commit capacity,
automatic/manual/edit/mid-turn compaction, retained-user selection, skill
capacity, and usage denominator. `context_window_tokens` describes physical
provider capacity; `input_token_limit` is the hard admission and paid-input
ceiling and defaults to the physical window when omitted. Prospective requests
above a target limit can trigger target-role pre-turn compaction when the retained
prefix contains a compaction prompt. Local summarization tries the full effective
source first, then successively shorter replay-safe prefixes if size admission
fails. An oversized full source does not by itself require a different model or
fresh session. The rebuilt request is measured again before the prompt is
committed; the preserved tail can still exceed capacity even after a successful
summary. If no nonempty replay-safe source prefix fits, the source stays unchanged
and recovery requires a larger compatible configured model or a fresh session.
If the prefix has no compaction prompt, compaction is reported as unavailable.

## Session model persistence and recovery

A root's authoritative sequence starts with model metadata:

```json
{"zevria_session_models":{"version":1,"build":{"profile":{"provider":"p","model":"a"},"reasoning_level":"medium"},"plan":{"profile":{"provider":"p","model":"b"},"reasoning_level":"high"}}}
```

New sessions allocate their ID and intended transcript path immediately but do
**not** create a `.jsonl` file until conversational input is accepted. Startup
model/mode selections, guidance refresh, commands, rejected/blank submissions and
standalone notices remain in memory. Exiting or replacing an unused session does
not save it, even while it is live. The first accepted text/image/orchestrated
prompt, direct skill invocation, typed Plan handoff, or ensemble start publishes
the **complete current ordered sequence**, including headers and required
directives, before acceptance events, generation or tool dispatch. Response/tool
evidence is also substantive; headers, directives and notices alone are not.
Publication stages and syncs the complete file and uses no-clobber semantics,
checking collisions again after allocation and retaining the staged file handle.
A failed initial publication rejects required input without installing it or
leaving a partial canonical transcript; the pending session can retry. Accepted
conversations remain resumable even if generation fails or is cancelled. Later
edits never delete a previously conversational transcript.

This is transcript suppression, not zero filesystem activity: leases and existing
auxiliary-directory behavior remain independent, and global settings retain their
configuration-persistence rules. Unsaved new sessions naturally do not enter
disk-based lists or `--continue`. Native worker recovery of an allocated but
never-prompted ID follows the existing explicit missing-session/interrupted path;
it does not silently recreate history. Agent-run evidence logs are separate artifacts.

This canonical snapshot records current selections, not creation provenance.
It contains no credentials, endpoints, supported-level catalogs, or frozen limits:
exact case-sensitive identities resolve through the **current** catalog. Both saved
selections include their required reasoning level. Resume overlays profile and
level together; an unavailable saved identity or unsupported level blocks resume
with guidance to restore the catalog entry/level or start a new session. It does
not substitute current defaults, rewrite history, or make provider calls. Only version-1
headers with complete selections are supported; no compatibility layer is provided.
Tail edits, Plan replacements, compaction, and persistence repair
preserve the current header; editing an old prompt never reverts a later selection.
It contributes no model input, retained-user content, prompt ordinal, TUI row, or
ACP replay update. Request-local orchestration uses the saved Build identity;
the header does not acquire another model role. The session-local selected workflow mode
is state separate from these model identities and from Plan artifacts; for new
sessions it becomes durable with the first saved conversation (see below).
**Existing historical files are unchanged:** empty files and valid models-only roots
(with optional trailing whitespace) without a saved mode are hidden from listings/`--continue` and removed
best-effort on clean shutdown. Any existing mode-bearing root, including a
canonical Build header or an explicit Plan → Build selection, is retained even
with no messages. Damaged, retired instruction-bearing, or substantive history is
never classified as safely empty. No historical purge or broader abandonment
classification is introduced. Fresh roots stage models plus mode in memory,
native ensemble workers stage models, and ordinary children may start without
metadata; each publishes only when its conversation begins.

Root and native-worker resume require saved Build and Plan identities. Missing,
duplicate, misplaced, malformed, or unsupported metadata rejects startup before
writable repair; there is no global-default or history-inference shortcut. The
`sessions recover-models` command and automatic metadata initialization are
removed. No migration backup is created and no original history bytes are changed.
Start a fresh session or use a matching older binary for older history. Missing
profiles can still be restored under their exact provider/model catalog keys.
Root metadata requirements do not apply to generic transcript readers or ordinary
Explore/Build children, but those readers also reject unsupported persisted formats.

Runtime and engine share an ownership lease on a separate `.jsonl.lock` file,
so atomic transcript replacement cannot bypass the nonblocking exclusive OS lock.
Per-session sidecars are **transient**: final lease release, after background
shutdown and abandoned-transcript cleanup, removes eligible regular, zero-byte
sidecars best-effort. Dropping a frontend or timing out an observer does not
release an engine's ownership. File presence alone does not mean a lock is held.

`workspace_state_root` resolves `<workspace>/.zevria/` on Windows, Linux, and
macOS. It only joins a path; each frontend still chooses its own workspace.
Root transcripts, child transcripts, plan projections, worker logs, and ensemble
transcripts use separate directories under that root. Project guidance and
`.zevria/skills` remain shared inputs, discovered independently of runtime state;
home configuration and logs are unchanged. Listing, continue/resume, lease
recovery, and cleanup use the unified locations. They do not scan, migrate, or
merge legacy state under `.zevria/windows/`. See the
[optional offline transfer](windows.md#optional-offline-transfer-of-legacy-windows-state).

The root and native-worker transcript namespaces (`.zevria/sessions` and
`.zevria/ensemble-sessions`) each retain one permanent `.leases.lock`
coordinator. Updated writers hold it for short sidecar open/lock and
close-before-delete operations, never for the session's lifetime, transcript IO,
or directory enumeration. This prevents contenders from
retaining an old locking identity across deletion. Startup scans only its own
namespace on a blocking worker and reclaims inactive sidecars, including existing
retained files and crash leftovers, with or without matching transcripts. Every
candidate is revalidated and must pass an actual exclusive OS lock probe; even
an active lease without a transcript is preserved. Symlinks, nonregular paths,
nonempty/customized files, unrelated names, and transcript bytes are untouched.

Coordinator waits are bounded at startup; final release makes one nonblocking
attempt, without sleeping in a destructor. Coordination, permission, or deletion
failures can leave sidecars behind for a later startup to retry. Their presence
does not prevent a new owner if the OS lock is free. Routine cleanup never removes
or replaces the permanent coordinator, and it is not session-history retention.

**Rollout requires stopping every pre-fix Zevria process and worker using the
workspace before starting the updated binary.** Older writers ignore the
coordinator, so mixed-version deletion cannot be made safe. Do not manually delete
lock files (especially `.leases.lock`) during use. Locks require working
cross-process filesystem advisory-lock semantics. The shared layout is not a
guarantee of simultaneous access across platforms or filesystems with incompatible
locking. Arbitrary external replacement and filesystems with broken locking are
unsupported. Explicit offline `zevria clean` remains a destructive
whole-directory purge, not this automatic cleanup mechanism, and still requires
all workspace sessions and workers to stop.
Neither kind of lease makes a concurrent purge safe. Configuration `.skills.lock`
files are unrelated and unchanged.

Downgrading is not a metadata-stripping path. Root, child, and existing referenced
worker histories are preflighted before any frontend restoration, writable repair,
provider use, or supervisor startup. An unsupported history never becomes a partial inspect-only
session, even when its model metadata is valid. A missing referenced worker log
remains a legitimate interruption rather than an unsupported format.

## Offline workspace cleanup

Run `zevria clean` from the workspace to irreversibly remove these six directories
and everything inside them, in this order, on Windows, Linux, and macOS:

- `.zevria/agent-runs`
- `.zevria/plans`
- `.zevria/sessions`
- `.zevria/subsessions`
- `.zevria/ensemble-sessions`
- `.zevria/side-chats`

**Stop every session and agent worker using the workspace and back up any state
you want to keep before invoking this command.** Deletion starts immediately
without a confirmation prompt and includes any state in these directories,
regardless of which operating system wrote it. The command does not acquire
workspace locks, detect active sessions, or terminate processes. Concurrent
cleanup is unsupported: running sessions can lose persistence or recreate files,
and per-session leases do not protect a whole-directory purge.

The workspace is the process's startup current working directory, resolved to its
existing canonical directory—not a discovered Git root, ancestor workspace, or
configuration-file location. The command accepts no additional arguments or
options and cannot be combined with other startup modes. It runs before provider
configuration, logging, and TUI/ACP initialization, needs neither providers nor
network access, and works with missing or malformed configuration and closed stdin.

This is a whole-directory purge, not transcript-aware recovery or archival. It
includes hidden files, stale or malformed histories, plan projections, nested
artifacts, `.jsonl.lock` leases, `.leases.lock` coordinators, customized files, and
`.gitignore` guards. It keeps `.zevria` itself and all other siblings, including
`skills`, `themes`, configuration files, the legacy `.zevria/windows/` subtree,
and unknown user files. It does not separately clean home directory state,
ancestor workspaces, or legacy `.cazean` storage. The retired
`.zevria/implementations/` directory is neither inspected nor removed. Older
sensitive records there require manual deletion.

Missing directories are successful no-ops; repeated invocations succeed without
creating configuration, logs, storage directories, or replacement ignore guards.
Normal session startup can recreate the storage it needs later. Before deleting
anything, cleanup uses `symlink_metadata` to validate the resolved `.zevria` root
and all six targets. Symlinks (including dangling links), Windows reparse points,
non-directory roots, and inspection failures other than `NotFound` reject the
operation without deleting any target. Recursive removal of valid directories
removes nested symlinks without following them or modifying their referents. These static checks do not claim protection against
hostile concurrent filesystem replacement or arbitrary external writers.

Output identifies the canonical workspace and each removed or already-absent
directory. The six removals are not atomic: on the first genuine removal error,
the command stops with a nonzero exit, the failing path, and progress counts.
Earlier removals are not rolled back, the failing directory may be partly removed,
and later targets are not attempted. Interruption can likewise leave partial
cleanup; resolve the error before retrying offline.

## Runtime model selection

Bare `/model` and `/model-session` open the same configured-profile picker in the
writable interactive root in both frontends, either idle or in an accepted
ordinary Build/Plan turn. Exact-version Plan revision feedback qualifies after
its acceptance commit moves the Plan out of Ready. Terminal `Alt+M`, desktop
`Ctrl+Cmd+M`, the desktop Session-menu item and the compact-visible status control
open it with session-only scope, without submitting a slash command or touching
the draft. Capturing-owner routing precedes the terminal shortcut. Desktop has a
dedicated management slash route: accepted opens consume just the command text,
rejected opens retain it, and neither acquires submitted-turn bookkeeping.
The picker captures the current Build or Plan mode and persistence scope;
request-local orchestration uses the existing Build role. It supports filtering
and bounded scrolling; Apply submits the entire profile, effort and optional tier.
Both commands are argument-free; a leading space sends literal text instead.
Pending submission, transcript recall/edit, inspect-only panes, an unanswered
question, ensembles, independent maintenance, manual compaction and Ready Plan
(including hidden approval) retain their admission guards.

While an eligible turn owns the provider, the command router serves `List` from
its immutable model catalog/selection/revision projection. `SelectAfterTurn`
binds one in-memory intent to the exact accepted turn and session generation;
`Registered` is not `Changed`. A matching `Cancel` can withdraw it before
application without affecting the active turn. There is no model call, capacity
check, history copy, config write or route change at registration. The active
provider remains in place for the entire turn, including retries, tools and
compaction. If an unanswered question races Apply, a refusal for the exact
runtime and turn still holds the FIFO, but does not register an automatic change.
Answering the question or closing the error does not release the hold. A stale
or foreign binding cannot hold the engine's FIFO; its originating frontend still
requires explicit recovery for the submitted choice. A failed catalog query alone
never holds the queue after the picker closes.

After `exit_turn`, before dequeuing another turn, the dispatcher takes the intent
into the same supervised maintenance path as idle selection. Late requests can
bind to the just-finished turn only until newer work starts. Maintenance checks
current permissions, Plan, persistence, config revision, capability, replay and
capacity against the settled history. Confirmation or failure leaves a dispatch
barrier while control traffic remains live. A successful `Changed` or explicit
`ContinuedWithCurrent` releases only this barrier; declining conversion does not.
Idle notifications still describe turn/FIFO boundaries, not management. Each
frontend keeps its own submission/continuation admission closed until settlement,
including when its sheet is hidden. Drafts already queued by either layer stay
in their original FIFO; the switch does not enqueue copies. The pending selection
is not persisted or inherited by `/new`, resume or handoff. Skill queries remain
available from the projection captured at maintenance start; skill mutations remain
idle-only.

| Command | Active session and saved Build/Plan header | Global config |
| --- | --- | --- |
| `/model-session` | Save the captured role's complete model/reasoning selection | Neither file is written |
| `/model` | Save the captured role's complete model/reasoning selection | Save that mode's provider, model, and reasoning level in `config.toml` |

The local picker explicitly explains **this session only; kept on /new, fresh handoff and resume; config unchanged**;
`/model` is explicitly labeled as changing the global default too. In Build,
`/model-session` updates the session's saved Build selection and `/model` also
updates `modes.build.provider/model/reasoning_level`. Orchestrated requests use
that same selection; there is no `modes.orchestrate` assignment or extra picker.
The other mutable role's selection, Review, Explore, Builder, external workers,
tool permissions, and other running sessions are unchanged. Independent fresh roots,
including separate CLI/ACP launches and native workers, use current globals from the
startup-captured configuration path. TUI and desktop replacement roots (`/new`, `/implement`,
and the fresh-approval dialog action) instead inherit **both current selections**:
provider, model, and reasoning level for Build and Plan independently. This includes
choices originally resolved from configuration, not just `/model-session` overrides.
Configuration-default changes do not retarget either inherited mode; fresh Plan
implementation uses the saved Build selection, never the Plan model.
CLI `--continue`, frontend `/resume`, and ACP load/resume restore the **last successfully
selected Build and Plan identities and reasoning levels** from the version-1 header, including
changes acknowledged immediately before closing, with no later assistant response,
**once a conversation has been saved**. Model/mode-only new sessions remain unsaved;
live `/new` inheritance still preserves their current choices.
Review, Explore, and Builder still use session-opening globals. Ordinary resume never rewrites
globals. The header stores complete selections, not credentials or a historical config
snapshot; removing a selected catalog entry or supported reasoning level blocks
resume or inherited replacement explicitly, with no default fallback. Restore the
entry/level or independently launch a new session with available defaults; an
inheriting `/new` cannot repair an unavailable selection. Roots with a saved workflow selection remain resumable
even without conversation messages; only empty files and legacy metadata-only
roots without a mode record qualify as abandoned.

Global configuration revisions remain separate from effective session routing:
`/model-session` does not advance the config revision. A compatible already-active
local selection is a no-op, with no transcript rewrite or route/continuation reset.
For the exact same profile and unchanged `ModelContextPolicy`, validation is
classified before conversion preparation: no history preflight, remote count,
preview, summary, checkpoint or history-replacement reset runs, even for an
over-limit history or a shared foreign opaque checkpoint. Ordinary next-turn
admission still enforces capacity and replay compatibility. A different exact
profile/alias or context policy retains preflight and explicit conversion when
needed. `/model` can promote an already-active session-local choice to the global default. The frontend waits for
a request-, mode-, scope-, role- and target-correlated authoritative success before
installing metadata. Effort-only results carry `snapshot: None` and retain all
existing response/context telemetry; profile/context replacements install their
new snapshot. Management is not a
prompt, assistant response, or synthetic turn.

Both frontends snapshot complete selections from committed root profiles and reasoning
state installed by restoration and correlated successful management results, not
usage telemetry, picker drafts, the active mode, or a stale startup snapshot.
TUI `UiOutcome::New` and `UiOutcome::Fresh` carry that pair separately from the unchanged
`PlanHandoff`, including handoffs received while draining an event burst. Desktop
`SessionController` snapshots the same committed pair for new/fresh replacement. After
normal outgoing shutdown, `SessionStart::New` or `SessionStart::FromPlan` receives
explicit inherited selections. Resume has no inherited override. Fresh startup
reloads catalogs, capabilities, limits, and other-role defaults, validates the
complete pair, builds routing and compaction policies from it, and stages the
existing version-1 `SessionModels` header in memory. Acceptance of an opening
handoff durably publishes the header together with that handoff before it executes.
Missing or inconsistent frontend state and unavailable selections are errors, not
reasons to infer defaults. No process-global preference or new schema is involved.
These selections remain typed startup state and transcript metadata, excluded from
Plan Markdown, instructions, messages, and provider input. Replacement still has a
new session/cache identity; cacheable prompt-prefix construction is unchanged.

`provider::replay` is the shared side-effect-free destination projection for
preflight, HTTP, full WebSocket input, exact counting, and compaction. Original
replay v1 records and source identities remain intact. Untagged assistants
are portable, not evidence of native provenance. Tool ownership follows preceding
call occurrences and both logical/provider handles; ambiguous or duplicate
correlation fails explicitly. Results of deliberately omitted unsupported native
tools are distinguished from supported function results. Historical tools are
never re-executed by projection.

Ordinary compatible selections need no inference. Near the target capacity
boundary the existing exact-count/fallback policy applies. A foreign opaque
checkpoint or over-capacity destination requires explicit confirmation before a
bounded, cancellable source-profile completion produces a portable text summary.
The dialog explains the token cost, possible detail loss, shared root-context
change affecting both root modes, and selected persistence scope. The source must be configured, must read the entire
effective checkpoint-aware conversation, and must fit its own admission policy.
The source completion reuses the active policy's rendered instructions, window
function declarations, role, permissions, reasoning level and full ordered input,
including directives and tool additions, then appends the summary instruction.
Remote opaque compaction is bypassed. Empty/oversized summaries and unavailable/multiple opaque sources
fail without switching. Stay with the source or start a fresh session to recover.
Startup never spends tokens to convert a foreign model checkpoint.

Preview/confirmation binds the request ID, runtime/history generation, captured
mode, persistence scope, complete source and target selections (including reasoning),
and relevant configuration revision. Altering a
session-only preview cannot authorize a global save. Both scopes validate the
configured catalog; relevant external edits may require reopening the session.
There is no automatic model-catalog reload, CLI flag, or ACP model-selection API.

Persistence is checkpoint-first, **not** a two-file atomic transaction:

1. Prepare and validate conversion plus route/context changes.
2. Revalidate configuration after asynchronous counting/conversion and immediately
   before persistence; session-only selection cannot rely on a config writer here.
3. Durably append/install a validated portable checkpoint if required.
4. **Only for `/model`:** atomically save the selected global assignment.
5. Replace only the selected role in the root's Build/Plan header: atomically on
   disk for an existing transcript, or in memory for a pending new session.
6. Infallibly install the prepared route/limits and publish success.

`/model-session` never calls the settings save service or enters a config-writing
transaction, including on retry, cancellation, and failure. Read-only validation
is allowed: a readable config need not be writable. A header failure leaves active
and durable selections unchanged and explicitly reports **config was not modified**,
with no newly committed global revision. If conversion already saved a portable
checkpoint, the error says so; retry can reuse it without another summary call.

For `/model`, settings writers retain the stable `.skills.lock` inode and
comment-preserving `toml_edit` transaction targeting `config.toml`; only the captured
mode's `provider`, `model`, and `reasoning_level` values change. Inline assignments
and ordinary `[modes.build]`/`[modes.plan]` tables are supported. The sibling
`models.jsonc` is validated and checked for external edits, but never written or
required to be writable. Complete-assignment no-ops preserve modification times. The lock remains anchored to `config.toml` (or `$ZEVRIA_CONFIG`), shared
with ordinary TOML skill/theme writers. Existing permissions, symlink protections,
and external-edit checks are retained. No configuration lock crosses inference.
If the global save fails, active and saved session selections and the default
remain unchanged, but a successful checkpoint remains. If the later header save
fails, the **global default was saved**, but active and durable session selections
remain unchanged; the rejection carries the committed global revision for retry.
The UI explicitly reports either partial outcome and any saved checkpoint.
For a materialized transcript, a crash after header commit restores the selection
even if the acknowledgement never reached the frontend. Pending new-session local
choices survive live replacement but not process exit unless conversation is saved. Cancellation before persistence installs neither. Every synthetic source request resets continuation state,
on success and failure. Accepted genuine profile switches also reset every initialized
continuation, exact-count cache, usage baseline, and context snapshot, and re-arm
the selected role's capacity assessment. Ordinary Build/Plan mode changes retain
existing safe per-profile continuation behavior, subject to replay requirements
for changed policy or tools. Request-local orchestration keeps Build's fixed prefix.

### Per-role reasoning and cache stability

There is no standalone reasoning management request, result, or picker. `/model`
and `/model-session` are the only interactive model/reasoning configuration
commands; `/reasoning` and `/reasoning-session` are removed, with no aliases.
Review/Explore/Builder assignments remain config-only opening/resume snapshots.
All Build requests use Build; Plan remains independent even on the same slot.

Each router route stores `{slot, reasoning_level}`; the catalog has capabilities,
not selected/default levels. Before completion, compaction, or counting, the
router applies the role's explicit level to the shared runtime. Destination
counting uses the requested level; source conversion uses the captured pre-switch
role's level, validated against the source profile. If an opaque source cannot
support that level, select the source with a supported level before conversion.
No model-wide fallback is invented.

A same-profile, unchanged-context reasoning change follows the unified persistence
transaction, then updates only the selected role's route in place. Capability,
replay/read-only/Plan/persistence admission, revision and cancellation checks
remain; global save precedes header commit, which precedes live route installation.
Every non-header transcript record, native replay payload and model-input identity
survives header replacement/reopen. Reasoning-dependent request plans are invalidated,
not history, telemetry or projection epochs. It does not reset/reconnect a socket,
rewrite instructions, tools, or input, or change the prompt-cache key. Reasoning
never belongs in instructions or cache identity. Request-property comparison
invalidates only continuation: one full-input resend keeps the identical prefix,
and normal incremental continuation resumes afterward. The status displays the
selected level beside the model. Genuine profile changes keep the existing reset
behavior, and root selections never retarget child routes.

## Incremental tool declarations

`[session] incremental_tools = true` is the default for roots, ensemble workers
and children. A window is all records after the latest `Compaction`, or the whole
transcript before the first checkpoint. `zevria_tool_declarations` version 1 records
persist provider-neutral `{name, description, parameters}` definitions without
host-only annotations. Each window has at most one `Initial` (possibly empty),
followed by nonempty `Additional` records. Records cannot split a pending tool
call/result batch and are hidden from frontend history.

Before directives are reconciled for dispatch, the engine snapshots definitions in
registry order and filters them by the active policy. The first dispatch records
`Initial`; it becomes the request's top-level function tools and is not an input
item. New or changed definitions are appended once as `Additional`, in desired
registry order, at their durable input positions. Earlier declarations never move
or get rewritten. Removed permissions do not remove declarations: the engine's
existing mode denial remains authoritative, and the rendered workflow policy lists
permitted tools. Optional `web_search` is a static local function and follows the
same declaration and permission rules. Its executor uses an isolated Responses
request; only the bounded answer enters the conversation input.

An `Initial` latches the layout for that entire window, even if incremental tools
are later disabled. Without one, disabled windows render the current desired tools
per request and write no records. Old logs need no migration and receive an
`Initial` at their next enabled dispatch. A checkpoint starts a fresh window, whose
next dispatch declares the current desired set anew.

Responses renders additions as developer-role `additional_tools` items; Messages
uses `tool_addition` blocks in its pending mid-conversation system message under
`inline-tools-2026-09-15`. Compatibility switches can fold additions into top-level
tools, replacing same-name entries in place and appending new names. Folding is
correct but invalidates the cached tool prefix at that point. Active-policy B is
still mode-specific: Plan/Build switches can change instructions independently of
the append-only function tool layout.

Top-level tool bytes alone participate in request-shape/usage-baseline identity.
Recorded additions count as input items; prospective additions count toward fixed
capacity until recorded. Admission and dispatch share the same declarations, and
an exact count is reused only when the committed request identity matches.
The irreducible-state guard uses a fresh desired set: old or prospective window
declarations still affect ordinary admission, but compaction can discard them.

## Context measurement and capacity

All full-request gates assess the destination's prepared projection and rendered
instruction/tool declarations through `ModelProvider::assess_request`: prospective
prompts/edits, dispatch, model views, ensemble synthesis, summary fitting, and
checkpoint/restoration reassessment. Canonical item estimates are retained only
for compatible semantic suffix deltas. Local accounting does not call completion,
fetch URLs, change request bytes, or mutate continuation ownership.

`ContextTokenEstimate` separates approximate semantic text, envelope estimates,
resolved media tokens, occurrence counts, and typed unresolved-media reasons.
`complete_tokens()` returns `None` when any processing cost is unknown; neither
zero nor a sentinel represents an unknown total. Borrowed structural visitors
substitute real encoded media before counting bytes, without sanitized payload
clones. Responses and Messages use their own explicit structural rules; arbitrary
tool JSON and image-looking text are not recursively guessed/scrubbed. Provider
reasoning opacity never sanitizes matching user-owned keys.

Policy-independent image facts are indexed by immutable content identity;
validated attachment geometry is reused and imported headers are parsed with
bounded work. No URLs are fetched. Versioned destination policies implement a
small verified model allowlist or explicit parameter/preset overrides. Compatible
gateway labels and model-name resemblance do not select a tokenizer. Accounting
policy/version invalidates numeric caches and local shape compatibility, never
transport projections, request prefix bytes, cache keys, or continuation identity.

An authoritative snapshot exposes an optional projected total and its known
estimated portion/missing media. Priority is a matching provider count, compatible
completed usage plus estimated suffix, then complete/incomplete local estimates.
Claude count endpoints retain their own estimate qualification. Usage-plus-delta
is visibly estimated; cached usage is already included in input and historical
response totals are never accumulated as context. Same-mode persisted appends
preserve the baseline; edited history, true mode/header replacement, compaction,
and incompatible policy/request/profile changes invalidate it. Resume without
in-memory measurements uses local accounting rather than fabricating a baseline.

New unmeasured media and near/disagreeing capacity boundaries prefer provider
counting. Unsupported endpoints (404/405/501) and temporary per-turn failure
suppression are different states. If media remains unmeasured, approved best
effort shows the known portion and missing items, without a total/gauge, and may
exceed the local input budget. Unknown media alone neither rejects admission nor
prunes the full replay-safe summary source. A large known portion can trigger one
compaction; complete over-limit input still fails the normal hard gate.

One pending model round has one shared automatic compaction/retry allowance,
including admission, predictive dispatch compaction, and recovery from confirmed
pre-execution token rejection. Settlement retains failed attempt evidence before
recovery and never exposes partial calls to tools. Recovery checks replay,
persistence and cancellation, installs one checkpoint, resets continuation,
reassesses, and retries only the pending completion. A second size rejection,
body-size 413, exhausted/disarmed allowance, unsafe upstream outcome, or failed
compaction stops. Synthetic summaries and transport retries have separate finite limits.

Automatic compaction eligibility is separate from that per-round allowance.
It starts armed. A committed checkpoint (manual or automatic) disarms it, even
if the checkpoint retains earlier replies. One subsequent committed assistant
reply (plain or provider-native), tool result, or background job `Update`
rearms it for all roles. User and skill prompts, job `Continuation` inputs,
Plan tasks, ensemble synthesis inputs, directives, declarations, failed attempts
and display or workflow metadata do not change eligibility. Plan and ensemble
replies count through their actual assistant and tool records, not lifecycle
markers. No record can refund a pending round's spent allowance.

Both commit paths apply this rule to the installed suffix only. Resume and
history replacement apply it to the installed history; edit admission uses the
retained prefix, never discarded work. A model or accounting policy change
still rearms only the affected role. No eligibility flag is persisted. See
[image accounting](image-input.md#model-aware-context-accounting) for policies,
best-effort tradeoffs, and provider limitations.

Compaction anchors are independent of editable prompt rows. Ordinary and
direct-skill prompts, typed Plan `Handoff` and `ImplementationReviewStarted`
records, and ensemble `ReportsReady` evidence can anchor automatic or manual
compaction. A fresh `StartFromPlan` session needs no ordinary `Submit` to become
compactable. Neither typed Plan prompt consumes an editable frontend prompt
ordinal. Other Plan lifecycle records are not compaction anchors.

The handoff's model-visible prompt joins ordinary/direct-skill instruction text
in bounded retained-user selection. Selection carries forward the latest
checkpoint's retained text, excludes generated summaries, and selects recent
instructions in chronological order under the active profile's
`retained_user_tokens` budget, using the existing middle-truncation policy.
This bounded metadata remains available to explicit `/model` or `/model-session` conversion, which
retains its existing retained-prompts-then-summary layout. Ordinary automatic/manual local compaction does **not** reinject
those copies. Implementation review prompts, ensemble evidence, and user-role
tool-result batches are not retained user instructions. Truncating metadata never changes the complete approved
artifact's durable authority in its original typed handoff record.

### Adaptive local summaries and verbatim tails

The immutable source captures the normal request's instructions, top-level tools,
and full ordered model input, not physical JSONL lifecycle records. A separate
summarizable history omits directives and declarations and records each remaining
item's position in that full input. It includes earlier checkpoint replacements
and their complete tails. Starting with all `n` history items, local summarization
considers exclusive prefix boundaries `n`, `n-1`, …, `1`, without halving, text
fragmentation, or a separate retry cap. A call/result exchange may not straddle a
cut: occurrence-based canonical/provider/native handles determine safe boundaries,
including batched calls/results and indivisible native replay envelopes.
Self-contained native outputs do not require external results merely because their
type ends in `_call`. Malformed original input is an error, not a reason to drop
newer items; provider preflight validates source and replacement projections.

At history boundary `k`, the candidate is the full input up to the position of
`history[k]` (or its entire length for `k = n`), plus one user message containing
`docs/instructions/compact-request.md` and the configured summary prompt. Every
candidate keeps the normal request's instructions, declarations, role, allow-list,
reasoning level and cache key. Directives and additions stay at their original
positions: shorter attempts are still exact prefixes, not filtered/rebuilt input.
Ordinary user/tool text is never removed based on marker-like strings.
Catalog-backed adapters count the real candidate request or conservatively estimate
it including fixed instruction and tool tokens; adapters without a catalog retain
provider-owned admission. Negative local admission or the typed
`ModelInputTooLarge` provider error advances one item backward. Other errors and
cancellation stop the operation. Attempts are bounded structurally by descending
nonempty replay-safe source prefixes, not by a call counter. Local rejects and
boundary checks make no model calls; a long descent can incur substantial counting
latency and paid attempts. Continuation state is reset after synthetic completions,
not before: a full-history summary can extend a valid WebSocket chain with only
the trailing instruction. Exact-prefix checks fall back to full replay when needed.
Synthetic streams and usage are not published as ordinary turn output. A tool-call
reply is never executed; that boundary is retried once with `forbid_tool_calls`
(`tool_choice: none`), logging the potential cache miss. Repeated calls fail.

On success at boundary `k`, the replacement is **summary first, then exact
`history[k..n]`** (directives and declarations removed). Full-history success has an empty source tail. Tail items retain
value, variant, content, identifiers, replay envelopes, and order; they are not
selected, truncated, or bounded by `retained_user_tokens` (including zero). The
engine's task snapshot remains a separate suffix, followed by the exact current Plan text (the working copy in Planning, or the artifact in Ready/Published) with a fixed draft/revision label. Live, edited-prefix and manual compaction and portable `/model` conversion preserve this suffix; Idle and Resolved add nothing. Existing checkpoints are unchanged. Version-1 checkpoints contain
no instruction snapshot. Live and resumed projection borrow and fold preceding
directives with the reducer's skill keys/order: revocations remove effective bodies.
Projection places the effective boundary directives after replacement history
and before subsequent input; an uncommitted prospective activation cannot enter
it. Destination-fit checks include this live state, not just summary text.
Loaded histories retain ordered directives and their effective state; current
guidance is rebuilt before dispatch. Live, resumed and edited-prefix compaction
share the normal-request builder; summary prose never supplies authority. Checkpoint
replacement history excludes directives and tool declarations. A new tool window
begins after every checkpoint.
A local-summary checkpoint with a replay-only tail remains profile-bound:
Both commands' preflight and explicit conversion still enforce opaque provenance.

Successful partial checkpoints are persisted append-first for live automatic
pre-turn, mid-turn, and manual compaction, even if the rebuilt normal request is
still too large. That request is blocked with a capacity diagnostic, not dispatched
or recursively compacted; a new prompt remains uncommitted. Manual `/compact`
saves and refreshes telemetry without normal dispatch. Edited-prefix preparation
is the exception: its checkpoint is committed only together with an accepted edit,
so a rejected/cancelled edit cannot hide the still-authoritative old tail. If no
nonempty replay-safe prefix fits, there is no checkpoint or empty-source summary.
Native remote compaction and explicit model conversion remain separate paths
with their existing contracts; neither migrates unsupported persisted formats.

The adapter always sends Responses request bodies and accepts only Responses
HTTP/SSE or WebSocket events. Direct Chat Completions endpoints are not a
second adapter and are not translated. HTTP-only providers set
`"supports_websockets": false`; optional Responses request properties can be
disabled independently under `providers.<key>.compatibility` in `models.jsonc`. See
[Responses-compatible gateways](responses-compatible.md).

Production allow-lists for ordinary turns are explicit and govern permitted calls,
not removal of already advertised declarations. Build permits `web_search`, `command`, `task`, `edit`,
`write`, `delete`, `read_image`, `launch_subtasks`, and eligible `skill` and `skill_read`
tools. The two skill registrations are statically registered
in root runtimes even when not initially advertised. Plan permits `command`, `web_search`, `read_image`, optional
`launch_subtasks`, mode-enabled skill tools, `question`, `create_plan`, `update_plan`, `read_plan`, and `submit_plan`. The authoring registrations have this fixed order after `question`; they are absent from Build's allow-list. Previously declared Plan tools may remain visible in Build, but the engine denies calls to them. Explore children
receive only `command` plus an empty skill catalog. Build children receive exactly
`command`, `task`, `edit`, `write`, and `delete`, rooted at their reserved directory.
Both child registries omit interaction, skill, planning, reconciliation, image-read, and nested
launch tools physically, with skills disabled in both nominal mode policies.
`read_image` follows the Plan authoring tools, and optional `web_search` follows
`read_image`. Resumed sessions keep their pinned declarations and append newly
available or changed definitions as `Additional`. Ensemble workers do not
register `read_image`.

Ensemble root synthesis applies a narrower policy override without changing
the underlying Plan and Review model roles: Ensemble Plan receives
`command`, `reconcile_reports`, `question`, `create_plan`, `update_plan`,
`read_plan`, and `submit_plan`, while Ensemble Review receives `command`. Both
also permit local `web_search` when enabled. Ordinary Plan does not allow
`reconcile_reports`, even though the production registry contains it. Explore
children register `command` and the same optional `web_search`, and ACP
projection classifies reconciliation as a thinking tool.

The external ACP workers are separate processes and never use this root tool
policy. `SessionEngine` first collects every terminal worker outcome and
publishes each `AgentRunFinished`, then persists and publishes `ReportsReady`.
That record contains the exact bounded synthesis message plus typed worker
summaries carrying the decision-ID catalog and accepted-but-unavailable
markers. Only beyond that durable boundary does the root model/tool loop begin.

Ensemble Plan replaces the inert ordinary Plan candidate lock with a
`PlanSubmissionGate`. Its durable stages are: at least one terminal `command`
inspection attempt; the latest accepted `reconcile_reports` declaration; a
terminal standalone root question when that declaration requires one; and an
accepted Plan candidate. A later accepted reconciliation supersedes the prior
declaration and resets its question state. Repository evidence may resolve
facts, objective equivalence, infeasibility, and incorrectness, but cannot pick
a user preference from the status quo, tests, diff size, worker consensus, or
model preference. Captured worker decisions are applied without duplicate
questions; unresolved viable preferences, conflicting captured decisions, and
accepted-but-unavailable choices require one root question.

Root calls and results use the normal durable transcript. A post-`ReportsReady`
tail reducer correlates assistant calls with tool-result metadata and
reconstructs all four gate stages after restart without rereading child logs. It replays Plan records through the tail and derives an accepted no-argument submission's candidate from the final working copy, never from `submit_plan` arguments. The candidate lock prevents later draft changes. Pre-upgrade unfinished synthesis with a one-shot accepted submission cannot recover that candidate.
This preserves the exact durable synthesis input and retains completed
inspection, reconciliation, question, and submission work. Existing historical
`ReportsReady` records are not rewritten.

Ordinary Plan (including ACP), Explore, native worker Plan/Review, and both
ensemble synthesis workflows use the static [inspection policy](instructions/inspection-policy.md):
**source-read-only with temporary investigative execution**. Canonical Plan,
Explore and worker constants compose it at compile time. Plan synthesis inherits
it from ordinary Plan; Review synthesis explicitly includes it once. The
startup workspace remains the command's default cwd on every invocation, not a
read-access boundary. Task-relevant absolute/home paths (including
`~/.zevria/logs/zevria.log`), parent-relative paths and external symlinks are
readable under existing OS permissions. Such evidence may enter model requests
and persisted logs; keep reads task-scoped.

Analysis agents may create unique, private, agent-owned directories in the actual
OS temporary location through `command`, recording the absolute path in ordinary
command/result history. Shared temp roots, other workers' scratch, project `tmp`
directories and source worktrees beneath OS temp are not authorized write targets.
Task-related downloads, source copies, transformations and archive extraction
need explicit destinations and protection against traversal and symlink/hard-link
escapes. Scripts, builds, tests and package installation require prior inspection
of scripts/configuration and scratch-local outputs, dependencies, caches, logs
and subprocess temporary files. Writable source trees must be independent copies,
not the original repository or hard-linked copies. Global state, ordinary home
configuration, non-scratch files, remote state and the original project remain
protected. Skip execution when relevant write locations or side effects cannot
be established sufficiently. Required repository inspection before synthesis
remains independent of scratch creation or validation work.

This is behavioral containment, **not an OS sandbox**: the shell has ambient
application permissions, and neither cwd nor environment variables technically
confine arbitrary programs. The analysis allow-lists still remove structured
mutation tools; scratch uses the existing command tool. Builder workspace rules,
skill resource containment, ACP permissions and native handoff exceptions remain
separate. Scratch prototypes are not implementation or Plan publication/approval.
Clean up only owned scratch before completion gates when practical, with no
hard-termination cleanup guarantee or assumption of survival across resume.

No scratch registry, permission migration or dynamic path-bearing instruction is
introduced. The provider's immutable bootstrap, instruction version/identity and
cache-key derivation are unchanged. Workflow changes replace the rendered
instruction set; any resulting skill revocations or restorations append durable
ordered directive records. The workflow instruction set itself is not persisted.
Resume reconstructs native policies from the running binary, and compaction keeps
instruction authority separate from summaries and historical refusal prose.
Restart/reopen workers to pick up compiled policy changes. Native current policy
clarifies that generic older no-mutation boilerplate does not negate its scratch
exception; specific user restrictions still apply. A fresh ensemble receives the
full revised launch envelope. External ACP agents retain their own policies and
sandboxes, so support for these operations is not guaranteed.

The provider filters advertised definitions to the request allow-list. The
engine independently checks the same snapshot before execution; a forbidden
call is not invoked and instead becomes a correlated, model-visible tool result
with `ToolCallOutcome::Denied` and no file changes. Within one assistant batch,
every `launch_subtasks` call is started first and awaited concurrently, so
children run while the remaining calls execute; ordinary calls remain
sequential. Result slots keep the original assistant-call order, and all
completed work is recorded before continuing.

Every batch containing any Plan-authoring tool is serialized in assistant order. Plan-mode turns seed a prospective Planning state, inject a read-only per-call `PlanDraftScope`, and reduce each returned full draft before acknowledging success. Later calls see that state; a failed create/update denies a subsequent same-response submission. Submitted candidates must equal the working copy byte for byte. Without a Planning scope the tools fail cleanly, even if a custom Build policy permits every registered tool. The first valid candidate is retained by the inert submission gate; all
later calls in that turn are denied, and the model receives one continuation
for a short confirmation. The candidate is committed only after the entire
provider turn succeeds.

For Ensemble Plan, stage-specific denial slots keep the same model turn alive.
They deny reconciliation before inspection, a question before reconciliation,
a duplicate or unnecessary question, submission before reconciliation, and
submission before a required question settles. A `question` must be the only
call in its assistant response, and a batch containing both `question` and
`submit_plan` is rejected so the Plan cannot claim to incorporate an answer it
had not received. Reconciliation and submission likewise require separate
rounds. Denials are correlated ordinary tool results and therefore remain
model-visible and durable. If synthesis still ends without a required stage,
the engine records a hard workflow failure with a stage-specific diagnostic;
missing `submit_plan` remains the final hard failure.

The session-local question broker is shared by the Plan-only native `question`
tool—including post-`ReportsReady` Ensemble Plan root synthesis—and ACP form
elicitations from ensemble Plan or Review workers. It registers one pending
typed request, publishes `QuestionAsked`, and waits on a correlated oneshot.
ACP workers serialize access through a fair async gate, so only one global
modal is visible while unrelated worker traffic remains parallel. Root
synthesis starts only after all workers are terminal, so its unresolved
disagreement question cannot contend with a live worker form. Each terminal
path publishes an ID-matched `QuestionClosed`; the TUI ignores stale closes
that target an older modal.

Native `question` option labels must be nonblank after trimming and unique
within the question (case-insensitive). Prefer 1–5 words for readability; the
range is advisory. The full trimmed label is preserved. With `multi_select`
set to true, a native prompt needs at least one predefined option and a nonempty
answer array, for example `"answer": ["Core", "TUI"]`. Select prompts add Other
automatically; an Other value is returned as text in the same string or array
shape. Keep option descriptions short and use optional Markdown `detail` for
long rationale, code, diffs, or mockups. Give code fences a language tag to
highlight syntax. A note is enabled per single-select prompt (`allow_note`),
for native questions and [ACP fields with a note-capable companion](ensemble.md#structured-questions-and-synthesis-evidence).
In the terminal, `n` opens the inline note editor (`n add
note` or `n edit note`); Enter answers with that option and its note, and Esc
returns to the choices without answering. Enter from the list also includes an
existing draft for the highlighted option. In Desktop, `Add note` / `Edit note`
appears under the selected radio option and uses the existing `Send answer`
action. Drafts belong to an option within a prompt and survive moving the
selection or revisiting a terminal question. Multi-select, Other, text, Skip,
and ACP choices without a note-capable companion do not attach notes.

The question popup measures prompts, answer labels/descriptions, editors, and
validation with the exact width and wrapping configuration used to render.
When space permits, the wrapped prompt and validation remain pinned around an
independently scrollable answer viewport. A prompt with option details gives
the focused option a separate Markdown preview, beside the choices at an inner
width of 84 columns or more and below them otherwise. Focus changes reset
preview scroll, and only the choice list gets the selection band. Popup sizing
uses the tallest detail so changing focus does not resize it. When the pinned
regions cannot fit, one whole-body viewport includes the focused detail.
Selection is bounded. Text, Other, and choice notes share editor-first key routing: Left/Right move by
extended grapheme, Ctrl+Left/Right use the composer's alphanumeric/underscore
word boundaries (punctuation and whitespace separate words), Backspace/Delete
remove the preceding/following grapheme, and typing inserts at the caret.
Home/End move to the start/end of a focused draft; outside an editor, including
Text's optional Skip row, they choose the first/last selectable row. Other's
Esc returns to choices without losing its draft or caret. Unmodified Left in
Text returns to the previous question only when already at text start;
Ctrl+Left never leaves a focused editor. Text's Up/Down still navigate the
editor/Skip rows, and typing or Backspace from Skip refocuses the editor.
PageUp/PageDown pan the preview when it overflows, or the answer list / whole
body otherwise, without changing the selection, draft, caret, or answer. On a
multi-select step, Space toggles choices and Enter confirms and advances. The
next selection change, caret movement,
or text mutation reveals the active item or inline `▌` again; unchanged editor
boundary keys preserve manual panning. Renderer-backed caret measurements use
the complete wrapped editor, bounded scratch buffers, and a revision/caret/width
cache. The caret's one-row reveal anchor is independent of the full selected
segment, so selection painting also covers rows after the caret. Draft carets
and measurements remain local UI state, not typed or persisted answers.

The frontend answers or explicitly dismisses through
`SessionCommand::Control(ControlCommand::AnswerQuestion { .. })`; the engine resolves that command immediately
inside the active-turn select loop, so ordinary and Ensemble Plan root answers
become the existing tool call's result, while ACP answers resume the suspended
worker request rather than creating a root user prompt. A drop-safe
registration guard releases the single-pending slot on cancellation, frontend
loss, or waiter teardown. Native question JSON retains its historical
string-answer shape, with an optional `note` alongside the exact label and
question ID in the same correlated tool result. A blank draft is omitted.
Expanded history shows the note under its answer; the raw output, transcript
envelope, and provider prefix before the result are unchanged. Tool-result
metadata adds a typed terminal disposition:
`answered`, `dismissed`, `unavailable`, or `invalid_frontend_response`. All four
settle an Ensemble Plan question attempt according to conservative disclosure
policy. Invalid model arguments carry no disposition and do not release the
gate; parent-turn cancellation still terminates the turn.

ACP prompts add text/single/multi kinds, bounds, defaults, optional Skip, and
private display-to-wire mappings for enum constants and booleans. Before an ACP
`accept` response is queued, the exact non-secret display values are normalized
and synchronously appended to the worker log. These decisions flow through the
worker projection and outcome into bounded synthesis; raw provider constants,
unselected options, descriptions, and metadata are excluded. Oversized exact
batches become accepted-but-unavailable markers rather than truncated values.
The pane renders only the compact field-count/outcome diagnostic, while the
normalized worker JSONL and root synthesis expose accepted non-secret values.
Secret-marked forms remain declined.

`task` is a Build-only progress tool. Every call supplies a complete 1–20 item
replacement snapshot with concise `pending`, `in_progress`, or `completed`
steps and at most one active item. Validation normalizes Unicode and visible
whitespace, rejects duplicate or multiline steps plus unsafe control/invisible
formatting characters, and returns model-fixable argument errors. The
assistant call and correlated acknowledgement use the ordinary model/tool
loop and transcript format. Before lossy context compaction, the engine
replays those records to find the latest call with a correlated successful
result and appends its exact compact JSON snapshot to the checkpoint's model
history. Failed, denied, or interrupted calls cannot replace that state. The
latest successful call is the current checklist, while earlier snapshots
remain chronological history. The TUI renders both live and restored calls as
compact checklists instead of raw arguments, hides successful acknowledgement
text, and preserves explicit interrupted (`◼`) or unknown (`?`) state rather than
inferring success from a terminal turn event. Confirmed updates use `•`; item rows use
`○`/`⠏`/`✓`. Raw `y`/`yy` payloads remain distinct from Block-scope `Y` readable lists.

The root Build registry binds `edit`, `write`, and `delete` to the process
filesystem under ordinary OS permissions. Absolute paths and paths relative to
the startup workspace (including `..`) can reach outside it. Isolated Build
children keep a separate, workspace-confined registry that checks canonical
parents and final symlink referents. Plan, Explore, workers, and synthesis
retain their existing read-only rules; an earlier advertised tool does not
override the active policy. The shell still starts in the same directory and
is not sandboxed. See [file path rules](edit-tool.md#file_path) for symlinks and
rename behavior.

New root Build request boundaries record an optional file-mutation scope and
render its notice as ordered input, including for skill invocations, approved
Plan handoffs, and Build job continuations. This reconciles the older workspace
wording in the stable file-tool descriptions without rewriting those definitions,
the fixed instructions, or prior request boundaries. The host registry and
active tool allowlist enforce access; the notice grants no authority. The notice
replays from its typed boundary, including when compaction reprojects the active
request contract.

Structured file-tool metadata remains separate from the ordinary model-facing
result. File changes keep their absolute paths (including external sources and
move destinations), with a resolved parent and the original final entry. `edit` keeps default-context unified patches, a 512 KiB metadata bound,
and a 1,000 wrapped-row TUI bound with one truncation notice. Readable UTF-8
`write` and `delete` changes instead preserve complete content: additions and
deletions store the exact file text, while an overwrite stores one full-context
unified patch. A byte-identical overwrite stores an empty patch. Successful
`write`/`delete` calls with one correlated change render only one compact
`◆ <tool> <argument path> ✓ (+A -R)` summary row, without a readable diff
body or truncation notice. Unavailable-content diagnostics retain their reason
and byte count. The ordinary result remains available to secondary copy but is
not rendered redundantly. Defensive multi-change records render every file's
summary and any omission notices, never readable diff bodies. Live and restored
calls use the same presentation. Partial outcomes retain surviving file changes;
denial does not fabricate mutation details. Typed outcome/diagnostic sidecars decide
status and visible failure detail, not result-text prefixes. Legacy/missing outcome
evidence stays unknown, with raw output still copyable. Model-facing result bytes
and ACP diff content are unchanged; optional display metadata is persisted and
forwarded separately.

`reconcile_reports` uses the same transcript-backed native-tool lifecycle but
renders a compact header with disagreement and accounted-decision counts,
followed by one metadata-only row per disagreement, recorded decision, and
unavailable decision. Large summaries, positions, evidence, requirements,
explanations, and reasons stay out of expanded transcript rows. The successful
acknowledgement is hidden; `y` copies the complete original declaration, `yy`
copies the result, and `Y` copies a readable header/list with full identifiers and
supporting text. Typed unsuccessful outcomes and display diagnostics remain visible
without deriving status from prose. Live and restored calls use the same renderer,
with `✓` reserved for correlated successful completion.

## Cancellation, bounds, and durability

One `TurnContext` carries the turn ID, immutable mode, and a cancellation token
through the provider, every tool call, and every child launch. When the focused
root surface permits operation cancellation, `Ctrl+C` sends a turn-ID-aware
request; only an idle root may quit. A focused composer clears its nonempty draft
first, workers cancel only their bound input, and global dialogs act locally as
described in [TUI interaction](tui-interaction.md). Root operation cancellation
drops the active provider future and therefore its HTTP stream, terminates an
active WebSocket generation, stops command process groups, cancels
queued/running children, records completed work already observed locally, and
emits exactly one `TurnCancelled` outcome. Completion networking defaults to a
30-second quiet warning and a 180-second response-progress inactivity deadline,
including mid-stream silence. One controller spans WebSocket and HTTP: a
300-second outage window, 30-attempt absolute cap, and four-interrupted-response
cap. Header timeouts escalate the next deadline up to the idle cap; the recovery
window never interrupts an attempt already running. Cancellation interrupts connection, request start, streaming,
warning, and backoff; a progressing stream still has no total duration limit.
These timers never restart completed local tools or impose deadlines on approval
waits or external ACP worker processes.

Unix sessions prepare their command environment before tool construction.
`command.shell_environment = "captured"` (default) runs the login shell once and
uses the current binary's private `--__print-env` entry point to export native
NUL-delimited variables after a random marker. An eight-second deadline and 1 MiB
per-stream bounds cover capture. Profile stdout before the marker is discarded;
`PWD`, `OLDPWD`, `SHLVL` and `_` are excluded. Later commands use `-c`, clear the
inherited environment and apply the captured exports. Root, Explore and Build
share that process-frozen selection. Capture failure logs one warning and retains
the per-call login shell. `shell_environment = "login"` explicitly restores that
old behavior. Login profile changes and non-exported profile functions are not
carried into the captured environment; restart after changing profiles or choose
`login`. Shell-specific non-login startup files may still execute. Native Windows
keeps its existing Git Bash selection and environment behavior.

Foreground shell commands default to a five-minute wall-clock timeout and 1 MiB
combined stdout/stderr capture. The foreground limits apply identically to root
sessions and both child kinds. Both streams are drained concurrently into
bounded head/tail buffers, preventing pipe deadlocks without retaining
unbounded output. On Unix each command owns a process group; timeout,
cancellation, or worker abort terminates descendants in that group as well as the shell.
Native Windows freezes a Git Bash shell/child environment for root and both child
kinds and checks RTK before model-driven tools. It starts workloads suspended,
assigns an owned kill-on-close Job Object, then resumes. Leader exit status is
waited separately from job lifetime; remaining descendants are killed before
capture drains, including on ordinary shell exit. Configured ACP agents use a
private native job helper around the pinned SDK's direct-child cleanup. The
Windows executable runs locally, with Git Bash as the only command backend.
See [Windows setup](windows.md).

Root Build and Plan (including ACP roots) share a session-owned `CommandJobs`
registry. Every root command is a job: foreground calls wait as before, while
`command { command, background: true }` returns a short random `job-xxxxxx` ID.
`command_status` lists model-owned jobs or reads incremental stdout/stderr for
one ID, optionally waiting without stopping it. `command_terminate` stops just
that process tree. Desktop and TUI share the presentation-only `JobsInspector`
for correlated controls and non-consuming tail inspection. Only background jobs
appear in the status bar and the Jobs surface opened by `/jobs`. The inspector
keeps running foreground snapshots separately and forwards updates to transcript
blocks, where users can stop a foreground command without cancelling the turn
or move it to the background and release the blocked tool call. The Jobs surface
can stop running background jobs. Turn cancellation terminates only the
foreground command it is waiting on; background jobs survive turn completion and
Ctrl+C. Listing acknowledges only listed runtime jobs that finished with no unread
output. A finished job with unread stdout/stderr remains pending (or keeps its
promised-unread pin after a status-only notice), so listing cannot suppress its
later automatic output delivery.

The optional `[command].status_wait_timeout_seconds` is a positive integer
loaded at application startup. If omitted, the wait cap inherits
`[command].timeout_seconds` (300 seconds by default); an explicit cap can be
shorter or longer. When querying a job by ID, the tool waits at most the smaller
of `wait_seconds` and the cap. An omitted, `null`, or zero wait queries
immediately. Expiring or cancelling the wait does not stop the job, and the cap
does not change foreground execution timeouts or background job deadlines.

When the leader exits, the supervisor kills the remaining owned process group or
Job. Processes that left it, for example via `setsid`, cannot be killed reliably.
Their inherited stdout/stderr readers get a two-second drain grace, then capture
stops and the job finishes with the leader's real status. Results and completion
notices include a `note:` explaining that a detached process held the pipes and
may receive EPIPE/SIGPIPE on later writes; daemon output should be redirected to
a file. This is a runtime-only flag, not a serialized snapshot field. Detached
pipe holders therefore cannot pin termination, timeout, or turn cancellation:
the cleanup budget is the two-second SIGTERM grace plus the two-second output
drain grace (about four seconds, within the termination tool's five-second wait).
Normal commands finish draining at EOF without waiting for that grace.

Background jobs have no default deadline. `command.background_timeout_seconds`,
when set, must be at least `command.timeout_seconds`; the total wall-clock
budget is re-armed when a foreground job is moved to the background.
`command.max_background_jobs` caps running background jobs (default 8); zero
restores the foreground-only root registry and policies. Eight finished background
jobs are normally retained, using the shared foundation
`RETAINED_FINISHED_COMMAND_JOBS` constant in the host and both frontend job states;
the window is not an output queue. Admission and foreground conversion reserve
one whole capture under the registry lock. For M running slots and H recent
slots the registry holds at most M+H background records (running **and**
terminal), each capped at C = `command.capture_bytes`. The default is 16 ×
1 MiB = 16 MiB of logical capture per root, not an RSS bound. Foreground jobs,
restored fragments and transient rendering copies are separate. Invalid sizes
and overflowing sums/products are rejected. Failed admission never demotes a
background request or changes a foreground timeout.

Completion replaces supervision with a terminal record. A finish-order index
points to records pending notification, owing output after status delivery, or
settled. Only settled records outside the recent window can be evicted. At
capacity the tool error identifies the oldest protected off-list ID: a retained
`command_status` result for that ID frees the slot. No user acknowledgement is
needed. A non-cloneable receipt reserves a specific terminal cursor range;
tool results and passive updates commit receipts after in-memory retention
(including degraded persistence). Continuations commit only after forced
acceptance. Dropping a batch releases its reservations. Live reads remain
incremental. Completed foreground jobs are removed immediately.

Display-only delivery kinds travel with the lifecycle event, not transcript
records, provider input or tool declarations. A notice describes that delivery,
not whether the model understood the result. Only an accepted continuation
indicates automatic resumption.
Each job keeps bounded head/tail capture, with 16 KiB per-stream model elision
and independent, non-consuming 8 KiB frontend tails, bounded by foundation's
`COMMAND_JOB_FRONTEND_TAIL_BYTES`. UTF-8 fragments at the
running model cursor are held until complete. Capture returns structured head,
discarded-byte count, and tail segments; only the shared shell-result renderer
turns those segments into model text. Each elided stream has exactly one marker:
`[... N bytes omitted; narrow the command or redirect its output to a file to see them ...]`.
Its count includes both capture-discarded bytes and model-time cuts. The renderer
keeps at most 8 KiB each of head and tail at UTF-8 character boundaries, including
when a small capture limit retains less than either half-budget.

The shell tool family (`command`, `command_status`, `command_terminate`, and
completion notices) uses one compact model-facing renderer. Headers are
`key: value` lines ordered as applicable: `id`, `status`, `exit_code` or `signal`,
`duration`, then `note`. A foreground exit reports only its exit code (or Unix
signal number and known name) and duration, not a redundant success/failure
status. Single-job reads and termination reports instead include the ID, human
status phrase, and duration, without duplicating the exit facts. Duration is
start-to-finish time, or elapsed time for a live job, in seconds to one decimal
place. An immediate background acknowledgement includes ID, running status, and
a usage note; a user-backgrounded foreground call also includes elapsed duration
and output so far.

Only non-empty streams appear, stdout first, as raw lossy UTF-8 inside
`<stdout>…</stdout>` and `<stderr>…</stderr>` blocks. A newline is added before a
closing tag if the content does not already end with one. With no output the
header stands alone: no empty blocks or placeholders. Content is not escaped;
a literal closing tag in command output can therefore resemble a block boundary.
Timeout, user termination, and turn cancellation retain the core
`status: error\nerror:` envelope; their command body adds only duration, an optional
detached-output note, and streams, never a second status or an unavailable exit code. Tool success/error
classification and the command-job sidecar are independent of this text.

Job lists and completion notices use the same line shape:
`{id} · {status phrase} · {duration} · {command preview}`. Previews collapse
whitespace and are capped at 120 characters including a trailing `…` when cut.
Status phrases are shared with the TUI jobs overlay and command badge, including
`exited 0`, `killed by signal 9 (SIGKILL)`, `terminated by the agent`,
`terminated by the user`, and `cancelled with the turn`; internal enum Debug
names never enter these displays.

Before each eligible root model dispatch, finished model-owned jobs are delivered
once in a typed `TranscriptItem::CommandJobNotice` under the standalone
`zevria_command_job_notice` key. It stores version 1, Update/Continuation kind,
structured completed/running snapshots for display, and exact model-visible text.
That text projects as an ordinary **user-role** message: command output is data,
not system/developer authority. Updates append after a complete tool-result batch,
or after the first prompt and its request boundary. Delivery is disabled for
children, maintenance and ensemble synthesis, and after `submit_plan` has been
accepted; a Ready Plan keeps completions pending until an explicit handoff.

Each job records its origin turn. A monotonic follow floor excludes origins from
cancelled or failed turns, rejected continuations, and history discarded by an
accepted edit. Only model-owned Exited/TimedOut/Failed jobs at or above that floor
are followed. User/model/shutdown terminations, launch failures, and already
reported jobs never restart work. Unfollowed completions arrive with the next
eligible request as status-only notices and keep output unread for `command_status`.
Followed completions include unread output in finish order using the shared
16 KiB-per-stream renderer. A notice budgets 32 KiB of stream text (always
including the first followed job); other jobs get a status line and
`note: output not included; use command_status to read it`. Peek-then-acknowledge
means failed required commits or rejected continuations consume nothing.

Idle completion is engine-decided and frontend-dispatched, never an engine-created
turn racing a pending user submission. An offer requires an idle root with no
queued work, a writable transcript, no Plan transition for the selected mode, a
followed pending completion, and remaining continuation allowance.
`command.max_automatic_continuations` defaults to 3 between user turns; 0 disables
idle continuations but not passive delivery. Any non-continuation turn resets it.
TUI and desktop wait for EngineIdle quiescence, matching selected mode, no Ready
Plan/review/edit or pending acceptance, an empty root composer, and (in the TUI)
an empty follow-up queue. ACP ignores offers, so editors never receive unsolicited
turns.

At `ContinueAfterJobs` dispatch, queued turns take precedence. Otherwise the
engine looks only at commands already buffered, stopping at the first command
other than a job `Inspect`, a non-mutating skill query, or an MCP query. It
routes these commands once in FIFO order, not during lookahead. For example,
`ContinueAfterJobs → Inspect` lets the model process job A's result and still
allows another offer when job B from the same turn finishes. In contrast,
`ContinueAfterJobs → Inspect → Submit` yields to the user: both jobs deliver
status only and keep their output unread. Cancellation, shutdown, and mode or
model changes also take precedence.

Acceptance revalidates eligibility and durably commits a Continuation notice,
its Standard request boundary when enabled, and ordinary instruction updates before
acknowledging output. Continuations use the selected mode's unchanged policy and
never inherit orchestration authorization or change Plan workflow state.

Closing a root terminates its process trees. Neither handles nor pending
completions, unread cursors, quota usage or continuation offers are restored.
Switching between still-open desktop sessions is not a shutdown. On reopen,
`zevria-transcript` projects read-only history from validated original records,
not the compacted input. Correlated call/result pairs with `ToolResultDetail::CommandJob`
and structured notices identify jobs. The first confirmed terminal observation
orders a job (otherwise its first observation); snapshots take precedence over
standard live status reports. Missing final status and missing output are
explicit. Only selected jobs get bounded output fragments. All evidenced IDs,
even those outside the window, are reserved against reuse.

`command_status` and both Jobs panels list every running background command
first. Up to eight other IDs follow: newest runtime completions first, then
restored records filling the remaining slots. Pinned runtime deliveries beyond
this window remain readable by ID. Older restored IDs remain in the transcript
but are no longer queryable. Accepted edits reproject the retained prefix.
Historical inspection is local and non-consuming; explicit `command_status`
queries return distinct `history:` lines in the normal request suffix without
waiting. No replay events, synthetic notifications or shutdown writes are needed.
`CommandJobUpdated` and `CommandControlResult` are frontend-only, non-fencing
metadata. No live job IDs, counts, status, or output enter instructions or tool
definitions: provider cacheable prefixes stay static and history remains
append-only. Persisted notice text is replayed byte-for-byte, never re-rendered
from snapshots. Historical tool-result footers are left untouched, not migrated.

Session shutdown (`/new`, `/resume`, `/implement`, quit, or ACP close)
signals and joins the engine before closing job registration, joins the child
supervisor, then terminates/drains command jobs before abandoned-history cleanup.
Shutdown terminations therefore cannot trigger another model turn.
Unix termination sends SIGTERM to the owned process group, waits up to two
seconds, then sends SIGKILL; Windows kills the owned Job Object. Supervisor abort
and registry drop also kill the process tree. Unix groups can outlive a hard
SIGKILL of Zevria itself; explicit cleanup is not crash recovery. Programs that
open `/dev/tty` can still interact with or be stopped by the terminal session;
affected commands remain visible and killable through `/jobs`.

New-session metadata alone is intentionally pending, not degraded persistence;
shutdown/`ensure_durable` never flushes it into a file. Once materialized,
transcript appends use complete writes, flush, and `sync_data`. Rewrites and
edited-turn replacement are staged, synced, and atomically renamed. If a
completed external action cannot be appended, it remains in the authoritative
in-memory conversation and the session becomes persistence-degraded; new work
first attempts a full atomic repair and is rejected if repair still fails.
Resuming a transcript removes malformed records through the same atomic
rewrite and displays a recovery notice. Content-only `write`/`edit` operations
also use atomic sibling replacement. A combined edit-and-move attempts rollback
if final installation fails and reports any surviving mutation as a typed
`Partial` tool outcome.

### Command-job backlog (priority order)

The following larger features remain deliberately unimplemented:

1. **ACP lifecycle/control parity:** surface `CommandJobUpdated` and
   `CommandControlResult` and let editor clients stop runaway jobs.
2. **Child command visibility and background work:** expose child foreground
   commands to `/jobs` and support long-lived jobs in Build children instead of
   private foreground-only registries capped by the foreground timeout.
3. **Recoverable large logs:** consider opt-in per-job log spills for the
   irrecoverable middle of head/tail capture, with explicit disk/privacy limits.
4. **Status ergonomics:** wait for any job, re-read retained output, and offer
   line-tail limits in addition to the current per-job unread cursor.
5. **Restart awareness:** provide a one-time notice about unreported jobs from
   the previous process, without restoring or implying that they still run.

## Subtasks: independent Explore and Build subsessions

`launch_subtasks { tasks: [{ title, prompt, type, workspace? }, ...] }` is one blocking
call launching a nonempty batch of independent inspection-intent `explore` or mutating
`build` child agents. A single entry delegates one child. Concurrency does not depend
on the provider emitting multiple native calls or enabling `parallel_tool_calls`.
Foundation owns the provider-neutral identity/descriptor/result values;
`zevria-session-api` owns reservations, launch channels and lifecycle machinery.
The tool lives in `zevria-tools`; the Responses-backed runner lives in app:

```text
launch_subtasks tool (zevria-tools)
│ whole-batch preflight, then concurrent bounded sends over a SubtaskLauncher channel
▼
session-api registry + channels (SubtaskLauncher / SubtaskLaunchRequest)
│
▼
supervisor (zevria-host, subtasks.rs)
├── fresh single-profile Explore or Builder router/transport per child (ProviderRouterFactory)
├── independent SessionEngine/history and kind-specific instruction set
├── Explore: shared command-only registry
├── Build: private command/task/edit/write/delete registry rooted at its reserved directory
├── child transcript under .zevria/subsessions/<root-id>/<child-id>.jsonl
├── child SessionUpdates consumed through the ordered receiver
│   ├── lifecycle forwarded to the frontend tagged as SubtaskSession
│   └── stream batches republished under the child id on the parent channel
└── exactly one SubtaskOutcome per launch, even on cancellation/connect failure
```

Explore/Build children and ensemble workers keep foreground-only commands, with
private event-less registries and unchanged tool definitions. They cannot access
the root job registry or leave session-owned background jobs running.

The tool requires a nonblank title and prompt; violations return model-fixable
invalid-argument failures before any request is queued or child metadata is
attached. A concise 3–5 word title is advisory, not a launch requirement: the
title's wording is preserved after outer-whitespace trimming, without automatic
shortening. Outer and entry arguments reject unknown fields; `tasks` is required
and nonempty, and each entry requires title/prompt/type.
Explore accepts omitted/null workspace, but rejects a supplied path. Native Build
children require the effective turn's `build_subtasks` capability and a non-null
workspace. Root Build's immutable policy declares conditional `orchestration`
eligibility, but ordinary `subtask_kinds()` advertises only Explore. The model
loop derives the effective copied turn capability solely from the accepted typed
request; both launch gates read it, not the `SessionMode` enum or tool arguments.
Standard Build and Plan reject `type: "build"` before filesystem preparation.
Build still permits Explore, and Plan permits Explore when configured. An explicit
`/orchestrate <prompt>` retains all ordinary Build tools and authorizes Builders
for that request only. Root prompts are embedded from
`docs/instructions/build-mode.md` and `docs/instructions/plan-mode.md`; activation,
Standard reset, and correction are separate ordered request directives.
Native ensemble workers retain their separate Plan/Review restrictions and never
gain builder access merely because a turn is nominally Build.
Every entry is authorized and every Build path resolved before any mutation or
launch. All workspace keys are reserved atomically, rejecting pairwise overlaps,
symlink aliases, and conflicts with other active batches before directory creation.
Keys are resolved before taking the reservation mutex; no I/O or await holds it.
Preparation failure drops all untransferred guards. Filesystem creation is not
transactional: newly created empty directories may remain after later failure.

Enqueue futures are polled concurrently before awaiting reports, reusing the shared
supervisor rather than creating a second scheduler. Each accepted child announces
`SubtaskLaunched` with the real outer call ID, input entry index, and distinct child
UUID. Reports are collected without failing fast and returned in deterministic input
order with requested/launched counts and per-entry status, report or error. Success
requires every entry to complete; parent-turn cancellation yields Cancelled, and
other unsuccessful batches yield Error. Completed sibling reports survive both.
`ToolResultDetail::Subtasks(Vec<SubtaskEntryMetadata>)` records each input index and
terminal child status, plus optional accepted launch identity. Unaccepted slots never
invent IDs. Reports remain only in the model-visible result, not sidecar metadata.

The model-facing contract says to include **all ready independent tasks in one array**.
Separate blocking calls cannot overlap across assistant responses; later calls are
appropriate for dependencies or explicitly serial work. Both single-call internal
fan-out and multiple native batch calls obey the same supervisor limit, including a
limit of one. The internal fan-out also works when submission gates serialize the
outer calls. Keep launch-only assistant responses as behavioral guidance; the
existing mixed-call, permission, submission, and skill boundaries remain enforced.
The parent resumes only after every call resolves, with exactly one provider-correlated
result per outer call. Task lists, counts, queue state and IDs live exclusively in
arguments/results/events, never in instructions or generated tool definitions.
The static schema revision does not cause per-batch cache-prefix churn.

### Request-local orchestration contract

Admission binds `RequestBehavior::{Standard, Orchestrate}` to a fresh versioned
`RequestMetadata` identity on the accepted turn. Root Build must explicitly be
eligible, `launch_subtasks` must be registered/permitted, no Planning/Ready Plan
may be pending, and the captured supervisor capacity must be at least two. These
checks precede persistence repair or history mutation. The app supplies the same
`session.max_concurrent_subtasks` value to admission and the existing scheduler.
Standard Build, Plan, workers, children, direct skills, Plan handoffs, and ensemble
synthesis do not acquire Builder permission through prose or nominal Build mode.

An explicit prompt persists as the ordinary user message plus a `zevria_request`
sidecar. Its matching `zevria_request_directive` boundary immediately follows it,
without adding another editable prompt ordinal or prefixing model-visible user
content. Boundaries after skills, handoffs, and ensemble ReportsReady are Standard.
Request records validate versions, ownership, unique identity, and placement
independently of the skill ledger; they cannot split a tool call/result batch.
A correction must match the current accepted request and follow a no-tool assistant
response, at most once. Text lookalikes and tool arguments do not supply authority.

The in-flight gate starts empty for every accepted request. Only committed,
replay-valid `ToolResultDetail::Subtasks` metadata can qualify: one result must
match the real `launch_subtasks` call by logical ID, provider call ID, and tool
name, and contain at least two distinct accepted child IDs. Two single-child
calls, rejected entries, duplicate IDs, old history, counters, summaries, or prose
do not qualify. Child failure/cancellation does not erase its accepted identity;
parent cancellation, persistence failure, or replay failure still prevents success.
Qualifying submission is not a guarantee of simultaneous wall-clock execution.

A premature completed assistant response is preserved natively with usage and
its event-only attempt identity, but emitted as Intermediate rather than successful
completion. The engine may durably append one corrective directive. A second
premature final fails the request; the one-correction rule is independent of call
count. The parent must perform meaningful independent work, integrate
reports/artifacts, handle failures, and
validate, not invent padding tasks to satisfy the gate.

Compaction separately reprojects the active typed boundary and correction, with
normal capacity accounting; maintenance summaries cannot invent or retire them.
The live gate retains committed evidence across that request's compaction, while
resume/new prompts and transcript replacements start fresh authorization and
obligations. Fixed Build instructions, eligible catalog, tool schemas/order, model
role, reasoning, and provider cache identity are unchanged across Standard →
orchestrated → Standard requests. Ordered request directives extend the input
suffix without rewriting earlier native output or skill directives.

Both child factories capture their configured Explore/Builder assignment at session
opening, independent of root Build/Plan switching and durable selections. They use
`ProviderRouterFactory::new(role, profile, reasoning_level, preamble)` and `create(session_id)`;
the engine alone owns the tool handle and supplies explicit request declarations. Children inherit the root's
opening/resume guidance, not active skills or child-local guidance. Like root
sessions, children have no model-call count ceiling. Explore retains its
inspection-only directive and shared command tool.
Build uses `docs/instructions/build-subtask.md`, a JSON `workspace` object containing both absolute roots, and a private
five-tool registry. Both kinds run nominal Build turns but use their dedicated
Explore or Builder role and immutable child policy, never root orchestration
eligibility or an inherited request obligation. A parent's mode or model selection does not expand them.

Build workspace syntax must be a nonblank relative strict subdirectory, with no
explicit dot/parent segments, root/prefix, or first `.zevria` component. Read-only
resolution canonicalizes existing ancestors (including symlinks), rejects dangling
links, non-directories, escaping aliases and aliases to startup/protected storage,
then appends any missing normal suffix. Reservations are per parent: launcher clones
share a short mutex-protected component-aware table, but different root sessions do
not. Equal, ancestor and descendant targets conflict; siblings and `book` versus
`book-extra` do not. Canonical safe aliases contend for the same target.

Reservation precedes `create_dir_all`; existing content is preserved. Final canonical
identity must match the reserved key and pass containment/protected-storage checks
again, or preparation fails with a retry diagnostic. Ownership lasts through
preparation, queue backpressure, semaphore waits and execution. The non-cloneable
RAII guard releases only ownership, never directories or artifacts. Failed preparation,
failure and cancellation may leave partial content: no rollback, scratch `.zevria`
artifact tree, Git worktree, automatic cleanup, or cross-process lock is provided.

Both kinds share `session.max_concurrent_subtasks`, default **10**, with positive
configured lower limits preserved. Cancellation-aware bounded sends wait for queue
capacity instead of rejecting bursts. Already-cancelled/pre-enqueue rejected calls
announce no child and retain unlaunched terminal slots (validation rejection has no
sidecar). Accepted children can wait as Starting:
the execution semaphore is not a cap on all pending JoinSet workers/reservations.
The executor keeps original result-slot order and homogeneous batches remain guidance.

Parent cancellation reaches queued permit waits, provider handshakes, model turns
and commands. Cleanup owns execution, its permit and workspace even after supervisor
abort; abort drops the unresolved outcome sender but cancels rather than aborts the
cleanup task, which awaits command termination before releasing ownership. Normal
child event forwarding retains its existing backpressure; abandoned workers bypass
UI delivery to finish cleanup. Ownership is explicitly dropped before terminal
oneshot/status publication, never retained just because final status delivery blocks.

Task-relative input paths default to startup; child tool-relative paths and shell cwd
refer to its directory. Build may read startup inputs, but writes (including shell
redirection, caches, temporary and generated files) must stay inside the child root.
Git, installation, parent-project builds, and network use require explicit task
authorization, never permission to write elsewhere. Structured mutations reuse
`resolve_path_for_write` unchanged. The shell is unsandboxed, so confinement and
parent non-interference are behavioral: parent tools, other sessions, external
processes or disobedient commands can violate ownership. Filesystem races and
unsupported case/filesystem equivalences are not solved. Keep directory identities
stable; this is not a security sandbox or filesystem transaction.

`zevria-presentation::subtasks` owns the lifecycle shared by the desktop workspace
and TUI `SessionViews`. Each pane embeds one `SubtaskState`, keyed by `SubtaskId`,
not title or batch position. Live streams can create an active placeholder before
launch. Descriptors and result metadata supply the title, role and workspace;
Starting cannot replace Running, and late progress cannot reopen a terminal child.
The switcher and status bar count the same pane states. The root uses its existing
conversation index to update descriptors and selectable rows in place.

Restore merges root launch results in transcript order with the entire batch of
child histories before settling unfinished children as Cancelled. A file without
launch metadata remains inspectable and historical, without inventing a root row.
Each child's own terminal result wins over the aggregate tool outcome. Live routing
checks `accepted_terminal_turn` before reducing the root and settles children only
after an accepted terminal event, or on disconnect. This also stops any still-busy
child projection whose result is already terminal, without changing that result.
Settlement is local and idempotent: no engine command, transcript write, directory
creation, reservation or worker restart.

The Ratatui frontend has no batch summary row: an ordered collection of
separately selectable `◆ <kind> · <title>[ · <workspace>] <icon>` child rows
alone represents the batch (no prompt, raw arguments/tool name, result text, or
child output), correlated through the immediate `SubtaskLaunched` event or
restored result metadata. Nothing renders while executing until children are
accepted, and the batch block stays hidden while executing and whenever all
requested children have launched. Terminal child lifecycle states remain
authoritative over generic tool outcomes. After execution stops, the batch block
shows only what child rows cannot convey: `◆ N of M subtasks not launched`
above accepted children for a partial launch, with an error-colored count label
but deliberately no aggregate failure icon. Descriptor-less failure/denial rows
are `◆ subtask launch ✗ · <reason>` / `◆ subtask launch ⊘ · <reason>`, with
error-colored icons and reasons. Descriptor-less interruption/cancellation uses
`◆ subtask launch ◼` (warning icon); completion uses `◆ subtask launch ✓`
(success icon). Prefixes and ordinary labels use `roles.tools`. Child Starting
uses muted `○`, Running info `⠏`, Completed success `✓`, Failed error `✗`, and
Cancelled warning `◼`; selected-row foregrounds override these semantic colors.
Hidden batch blocks take no
space or role header and cannot be selected; visible ones still copy their raw
arguments. A descriptor-less row cannot open a child pane.

The narrow exception to result hiding is the failed or denied launch reason,
extracted only from the correlated result's error/reason envelope, never from
raw arguments. Reasons are single-line, stripped of unsafe terminal/bidi
controls, and capped at 240 graphemes plus an ellipsis, with the bare label for
missing or unusable reasons. This works live and on restore, including
metadata-free historical `status: error` results, without inventing a child
identity or rerunning a rejected call. Successful reports and launched-child
result bodies stay hidden.
Each tagged `SubtaskStatus` transition updates its matching root row and child-pane footer
identity/lifecycle independently and immediately; model-visible tool results
still arrive as one correlated batch only after every call in the launch batch
resolves. Child pane labels are `<kind> · <title>[ · <workspace>][ · <status>][ · historical]`.
Panes select Explore or Builder before replay. Late authoritative descriptors correct
placeholder activity/compaction roles without merging role-keyed usage or regressing
Running/terminal status. Duplicate titles are harmless: rows use stable presentation
identities and children use UUIDs. Result metadata creates missing rows and panes
when launch events were missed. Builder uses the Build accent where applicable;
Inspect panes retain the Inspect accent. ACP projects distinct display IDs per child,
associated with the outer call ID and input index, both live and on replay. Child
completion never completes the outer call or overwrites a sibling; only the outer
batch result completes the actual provider-correlated tool lifecycle. A session-view manager owns the root pane plus
one inspect-only pane per child:
`Enter` on a selected launch row opens the live child, `Ctrl-O` returns to the
parent without cancelling anything, and `Ctrl-I` (or `Tab`, its legacy
encoding) reopens the most recently entered child — intercepted ahead of
approval/select/insert handling so navigation works while busy. Tagged
`SubtaskSession` events reduce into hidden child panes continuously. A current
child's final report returns within the single correlated `launch_subtasks` batch
result; restoration never relaunches children.

## Skills: definitions, catalog, historical pins, and context

Skill lifecycle state is explicit and engine-owned (see [skills.md](skills.md)).
Four concepts share one five-stage workflow: **discover → resolve a name →
prepare an application → commit it → project instructions**.

- `SkillSnapshot` contains a validated name, normalized complete body, metadata
  with one authoritative description, optional provenance and a full `SkillDigest`.
  Its deterministic domain-separated digest covers every snapshot field except
  itself and is verified during deserialization. Unknown fields are rejected.
  `SkillDefinition` adds optional runtime filesystem locations, not persisted
  arbitrary-path authority.
- `Arc<SkillCatalog>` owns selected definitions, all candidates, invalid candidates,
  bounded diagnostics, fixed roots and validated configuration. Fallible
  constructors reject duplicate programmatic names and invalid configuration.
  Its management revision includes candidates, configuration, fixed paths,
  captured canonical roots and diagnostics.
- `ActiveSkills` is a name-sorted ledger of historical per-session snapshots.
  `SkillApplication::Activate(snapshot)` and `Reapply(name)` use one fallible
  reducer for preparation and replay. Duplicate activation and unknown reapply
  are errors. Disablement changes projection, not this ledger.
- `SkillContext` captures catalog, pins and effective permission. One resolver
  checks workflow/name enablement, prefers a pin, otherwise resolves an installed
  definition, then enforces fresh explicit-only policy for model-origin calls.
  Model disclosure and explicit completions share this resolver.

Discovery uses only `~/.zevria/skills` and startup-workspace `.zevria/skills`.
The bounded parser, discovery and handle-relative resource reader remain separate
modules. Project overrides global; malformed, ambiguous or incomplete higher
scopes may fall back only to a fully resolved lower scope. Canonical aliases are
deduplicated and outside-root candidates rejected. Actual workflow and registered
activation capability gate bodies, disclosure and admission. Skill-capable empty
catalogs explicitly report no eligible entries; disablement clears prior visibility.
Static root tool registration remains catalog-free.

App's `LocalSkillService` owns the captured fixed roots and configuration
path, not provider credentials. Core accepts correlated data-only management
commands. During a turn it serves installed-snapshot queries but immediately
rejects reload/config mutations instead of queuing them. Idle mutations require
the expected revision, prepare an independent replacement, and commit any
configuration write before infallible engine installation. Unchanged revisions
are no-ops. Bounded `SkillsChanged` events invalidate client projections without
publishing catalog bodies. Mode permission is captured independently of startup
availability, so empty-to-nonempty reload works without enabling forbidden Plan
skills. Request-local orchestration does not alter Build's skill capability or
pinned-body lifecycle; Plan still obeys its captured `allow_skills` setting.
Skills cannot activate orchestration, and direct skill invocations are Standard. Neither skills nor
mode selection grant child skills or expand native worker Plan/Review policies.
Historical activation snapshots remain separate from the new catalog.

The same service backs `/skills`, offline `zevria skills` commands, and the
versioned `_zevria/skills/*` ACP extensions. TOML edits preserve comments and
unrelated settings through an adjacent cross-process lock, source-content
check, and `atomic_file::replace`. Live sessions adopt external skill edits only
on their own explicit reload. Management returns complete filtered views, with
per-field metadata shortening and bounded discovery/diagnostics but no pagination
or public source selectors. Inspect returns all candidates for a validated name.
Nameless malformed candidates remain searchable diagnostics. Responses carry
unique authoritative explicit-invocation completions, including eligible explicit-only
names and historical pins rather than frontend-filtered `enabled` rows.

TUI drafts, CLI inspection and ACP invocation are name-only; the engine resolves
at admission. ACP skill capability, requests, responses and notifications are v1;
all other extension versions are rejected. Invocation retains ordered text/image
arguments, `PendingPrompt` cancellation and Plan readiness tracking. A Ready Plan
skill invocation uses `RevisePlanWithSkill { expected, name, args }`; native
composer feedback also uses `RevisePlanWithMessage { expected, text }` after review
is dismissed. Both are Standard-only, exact-version inputs: validation, permission,
capacity, persistence and cancellation checks precede a single commit. The commit
orders `RevisionRequested` before the feedback's directive updates and prompt or
invocation, matching explicit Revise followed by feedback so transcript edits see
a Planning prefix. The transition is not model-visible and preserves request bytes
and the cacheable prefix. Started/Abandoned transitions still follow their prompt.
Rejection or pre-commit cancellation leaves Ready unchanged with no feedback or
new pin. Neither command can approve/implement a Plan or bypass ensemble
restrictions. Generic ACP prompt text remains literal with respect to skills;
ACP message revision retains its deferred `ResolvePlan(Revise)` then `Submit` flow.

Reload replaces the installed catalog, never the historical ledger. Pins are
replayed from records rather than copied into installed definitions; changed/missing
source diagnostics are projections of the same context. Resources remain live.

- A direct invocation is a dedicated `zevria_skill_invocation` record containing
  name, ordered arguments and application. It has no UUID, version or message
  mirror. Model/display messages are derived from name and arguments only.
- `ToolResults` carries `zevria_skill_applications`, with local `call_id` and
  application. Ordinary provider correlation stays in messages/metadata, not a
  duplicate skill field. Snapshots never enter public result metadata or events.
- `skill` is a schema registration whose raw dispatch fails explicitly. The
  engine parses arguments, prepares applications, checks full prospective capacity
  and constructs bodyless acknowledgements without a tool-server round trip.
  `skill_read` remains an ordinary captured-context resource tool.

Direct admission groups body/revocation reconciliation, invocation and its new
body directive. `TranscriptItem::Directive` directly contains
`DirectiveContent`, without ownership wrappers. Edit anchors are actual prompt
positions: preceding skill bodies and revocations survive both edits and resume.
A same-name first-use edit preserves its full recorded snapshot—including metadata
after source change/removal. A different name resolves normally against the retained
prefix and current catalog. Rejected replacements keep the old tail unchanged.

Model responses containing `skill` must be skill-only; mixed batches execute
nothing, including concurrent subtasks. Skill calls stage a local prospective ledger
in assistant order: repeated names activate once then reapply, and capacity
accumulates. A later failed call does not erase earlier accepted applications.
Only accepted owning records install pins.

Replay correlates actual tool-result blocks, metadata and applications within each
batch, validating unique relevant IDs and matching tool names. Each successful
skill result requires exactly one application; failed/denied/cancelled results
require none. Applications reduce in actual result order, not sidecar order.
Acknowledgement prose supplies no authority. Results and resulting directives
persist together at one atomic commit boundary, including exact directive
positions. Prospective capacity shares `InstructionPreparation`
with direct admission, post-compaction checks and dispatch, including the complete
catalog as fixed overhead. Synthesis preflight likewise includes its rendered
instruction set and any body revocations.

Bodies are rendered deterministically once while effective as typed developer
input. Their semantic payloads persist in ordered directive records, while full
historical bodies also remain in authoritative activation pins. They never become
retained user candidates, tool-result prose, or prompt previews. The complete instruction set defines authority,
through its protocol module and skill eligibility/lifecycle through its selection
module; conversation cannot supersede it. Runtime permissions
remain independently enforced. Name disables precede duplicate shortcuts;
explicit-only policy restricts fresh model activation, not enabled bodyless
reapplication after typed user selection. Skill-disabled scopes append
revocations; returning to an eligible scope restores pinned bodies as needed.

The Eligible skills section of `InstructionSet` contains the complete sorted
installed eligible set of `{ name, description }`, independent of historical pins.
Configuration disablement renders a selection-unavailable sentence; an empty
array means no eligible skills. Skill-free roles render the unavailable sentence. Descriptions are safely shortened to
1,024 UTF-8 bytes and JSON-escaped; there is no entry-count/rendered-byte cap,
lookup fallback, revision or digest in this prompt projection. The model must
apply clearly matching skills before task execution, as specified once in
`docs/instructions/skill-selection.md`. Tool descriptions separately own invocation mechanics. Descriptions are file-controlled
matching metadata, never instruction authority. Full disclosure counts toward
capacity: an irreducible catalog that does not fit is rejected before commitment,
while management stays usable to disable names or reload. No mandatory selector call or frontend
intent rewriting is involved. Catalog changes replace the rendered instructions
and invalidate cached measurements; activation alone never changes them.
Summaries, remote compaction and model conversion have no catalog or ordered
directives. Resume rebuilds the catalog from current installed/configured metadata,
not saved pins.

Instruction directive format v1 uses `SkillBody { name, digest, body }` and
`SkillRevocation { name, reason }`, rendered with compact `Skill directive:` markers
and the body/reason only. Unsupported skill directive versions require a fresh session
through the existing unsupported-version error path.
The dedicated `zevria_skill_directive` envelope stores only `{version, payload}`;
`text` is derived on load, and extra fields or unsupported versions are rejected.
Standalone validation checks canonical structure/text, while replay checks all
three body fields against the full pin; a body-only hash cannot validate a snapshot
digest. Only v1
checkpoints are accepted, with nonempty replacement history and no instruction
snapshot, developer instructions, raw system messages or redundant pin identities.
Full retained-transcript replay reconstructs every pin, including disabled ones.
Live and persisted replay retain header checks, body/revocation-to-pin linkage and the ban
on directives/checkpoints splitting unresolved tool batches. Retired
`zevria_instruction_prefix`/`zevria_directive` envelopes, including mixed or
interrupted tails, and old checkpoints fail before writable restoration. There
is no compatibility reader, migration, automatic rewrite or upgrade backup.
Incomplete trailing skill directive records are recoverable because they carry no
pin authority; the next prompt derives missing directives from pins and policy.
Completed invalid inner envelopes and pin-bearing lifecycle tails are never
removed as crash debris. Literal marker strings inside ordinary messages, tools, pins or provider data
are not engine envelopes.

The protocol/application/file/workflow/capability/catalog instruction set is sent to providers but
not saved as engine transcript records. Ordered skill directives are the exception:
their payloads, including bodies and revocation reasons, persist in JSONL. Full
skill pins also deliberately persist with bodies, digests, metadata and provenance. This is not blanket redaction: old files stay
unchanged, ordinary conversation or generated summaries can quote instructions,
and provider-side retention is outside this boundary. Removing an activation removes its pin from the new branch; same-name
first-use replacement explicitly preserves that invocation's snapshot. Directive input is counted exactly
once, including superseded records until compaction. Prepared exact counts bind
the complete logical request, not just turn/role. Directive-only growth invalidates
stale counts but neither resets continuation nor re-arms automatic compaction.

Resume keeps discovery distinct from the authoritative active ledger. The
frontend's authoritative completion metadata carries validated names and pinned
descriptions, while the catalog retains source and disable state. Resource reads
verify private provenance bindings against the current canonical fixed root,
recorded scope and relative manifest; a retargeted root cannot redirect an old
pin. The current normalized main name and body are compared directly, allowing
metadata-only edits despite the changed full digest. There is no same-name or
cross-scope fallback. Main bodies are pinned; auxiliary text is live, bounded and
compactable, with cursors bound to snapshot/resource/live content identity. Unix
opening uses handle-relative no-follow checks; Windows uses owned handle-relative
NtCreateFile opens and rejects reparse traversal. Other platforms fail closed.

Transcript loading validates reserved record boundaries and the complete
lifecycle before returning any projection. Unsupported versions, removed skill
or subtask sidecars, body-bearing skill acknowledgements, and invalid identities
reject the entire open, including read-only opens, with a path and original line
when available. Ordinary marker-like strings and tool arguments remain data.
There is no migration, body-search normalization, format-upgrade write, or new
migration backup; original bytes and existing backups remain untouched.

Incomplete final appends without a newline remain recoverable only when their
known fields are current-format and the surviving lifecycle is valid. Invalid
interior or complete records are never crash debris; recognized instruction and
skill-lifecycle tails fail without truncation. Provider replay remains v1 and
normalized worker-log headers remain v1, independently of the new skill envelopes
and instruction/checkpoint versions. Flat and programmatic body-only definitions
have no package resource authority, and restoration never infers it.
Current provider interoperability, explicit model conversion, and current-format
semantic/crash repair are independent of these persisted-format restrictions.

## Frontend presentation boundary

The TUI does not render durable model messages or ACP journal events directly.
Both are adapted into pane-local semantic presentation blocks for user and
assistant text, reasoning, tool calls, checklists, placeholders, errors, and
diagnostics. This leaves session API contracts and versioned transcripts
provider-neutral while giving native and ACP panes the same Markdown, role
headers, selection, copying, and tool-row behavior.

TUI reasoning adaptation preserves summary and plaintext entries verbatim and
in source order while omitting encrypted and redacted entries. If a reasoning
item has no readable entries, it still becomes a heading-only reasoning block,
so the Assistant role header and muted `reasoning` heading remain visible and
selectable. Copying reasoning includes only readable text; a heading-only block
copies an empty string. This filtering is presentation-only: canonical provider
replay and persisted transcript data retain the complete reasoning payload.

Mutable tool calls, streamed ACP segments, and plan snapshots retain stable
block IDs and increment revisions in place. Layout caches each block
independently, including its visible role transition, so a streamed delta or
sparse tool update reparses only the changed block. Diagnostic-only ACP blocks
stay in chronological order but are filtered before layout by default; hiding
them creates neither role transitions nor blank separators.

At terminal heights of at least six rows, `SessionViews` also owns a persistent
single-line workspace header on the first physical row. `FrameLayout` gives the
row the same adaptive horizontal gutters as the composer and status line: one
column per side in compact frames and two per side in spacious frames. The
inset header and its outer gutters use the canvas, with no panel band. The bold
home prefix ` ` appears only when its measured display width leaves at least
one path cell. The home icon (`U+F015`) and Powerline branch icon (`U+E0A0`)
require a compatible terminal font, such as a Nerd Font; fonts without these
glyphs may show missing-glyph boxes.
The displayed startup path abbreviates the resolved home-directory prefix to
`~` and uses `/` separators on every supported platform before fitting or
parent/leaf styling. It uses muted parent directories and a bold accented leaf,
and is leading-ellipsized so trailing components survive. Optional ` <branch>`
or ` detached@01234567` metadata is bold, right-aligned, and trailing-ellipsized;
non-Git workspaces omit it. Home
icon, leaf, and Git label share the visible pane's status accent (Build mint,
Plan blue, or the displayed Review/Explore/inspect accent). Fitting measures
prefixes and labels in terminal display cells and clips at grapheme boundaries
without wrapping. It reserves the home prefix first, keeps a one-cell path/Git
gap, and balances the path/Git split when both overflow. Git is hidden unless
there is room for at least one path cell, the gap, and the Git prefix plus two
status cells. Spacious layouts paint a border-colored `─` rule across the same
inset width in the existing gap row; compact layouts omit that rule and gap.
Repository discovery retains the absolute startup path, and filesystem I/O
occurs only during explicit refreshes, never while rendering. Shorter frames
suppress this metadata row entirely.

Every normally sized pane owns one compact status line on its final row.
`FrameLayout` horizontally insets that rectangle with the same metrics as the
transcript and composer: one column per side in compact frames and two per side
in spacious frames. The status rectangle explicitly paints the Zevria canvas,
including unused padding; the composition root keeps its outer gutters on that
same explicit canvas. Interactive panes place it below the composer or Plan
choices; inspect panes render only
conversation body plus the status line, so they do not allocate an empty
bordered composer. The status line is passive and never becomes a focus target
or command-menu anchor.
Its primary text follows one precedence: persistence/fresh-handoff warnings,
Plan approval, inspect identity/lifecycle, selection/command/recall focus,
active compaction/reconnect/stream/wait state, then idle Build/Plan focus.

Widget-level palette tokens are centralized in `zevria-theme`. Normal primary
status text is bold and uses the displayed role's selected semantic accent
(built-in: Build mint, Plan blue, Review amber, Explore lavender); inspect uses
the tools accent.
Warnings override that accent with the warning feedback color. Detail text,
provider/model identity, inspect controls, separators, projected-context
accounting, and latest-response accounting use the shared muted color. The
ordinary composer's rounded
Build/Plan prompt uses its mode label and matching model-role accent; request-local
orchestration does not change the caption or mode. Its local state
flags remain in the bottom border, and action help remains in the shared hints
row directly above the status line when height permits. Plan, command/skill,
picker, and question controls remain in each overlay's own rounded title.

The status line resolves `provider/model` from the displayed role, projected
next-request context separately from the latest completed response, and ACP
`used/size` context without cost or a fabricated model. Width admission uses
terminal display cells and grapheme-safe truncation. Compression keeps its
fixed order: cached count and percentage plus response total, response total
only, no response, no optional detail or inspect controls, shortened model
identity, no model identity, no projected context, and only then an ellipsized
mandatory primary state. The right telemetry group remains aligned
to the inset rectangle's right edge and the line never wraps. Interactive
frames shorter than five rows and inspect frames shorter than four omit the
status line and give the complete frame back to the existing body layout.

`SessionViews` renders the current pane first, then the workspace header and
its spacious rule, then the session picker or question popup. Picker and question
geometry is centered and clamped inside `FrameLayout::modal_body`, so overlays
may cover the transcript and composer but cannot cover the global header, its
spacious rule row, the shared hints row, or the compact status line.

ACP pane identity retains agent label, safe mode, lifecycle, and historical
state. Live `AgentRunEvent::Usage` and terminal/restored `AgentRunOutcome`
usage update an independent external context field; diagnostics toggling and
inspect navigation remain optional footer controls. ACP exposes no model
identity to Zevria, so root Review routing is never implied for a worker pane.

## Build and Plan frontend workflow

New root sessions start in **Build**. There are exactly two root modes:

| Root mode | Parent capabilities | Native Explore children | Native Build children | Root model role |
| --- | --- | --- | --- | --- |
| Build | Full ordinary parent toolset; direct implementation | Available | Only on an explicitly orchestrated request | Build |
| Plan | Restricted inspection, questions, and stored draft authoring/submission; configurable skills | Only when `session.plan.allow_subtasks` permits | Forbidden | Plan |

`/orchestrate <prompt>` is request-local behavior in Build, not a third mode. The
parent may edit, run commands, integrate, and validate directly, but successful
completion requires a qualifying concurrent delegation batch. Worker Plan/Review
and child policies are unchanged; nominal Build child turns inherit neither root
permissions nor orchestration obligations. All five model roles remain distinct.

The idle interactive root exposes fixed zero-argument `/build` and `/plan`
commands. Each selects that exact mode, without submitting work, approving a Plan,
or starting inference. Arguments are rejected. Active work, management, recall,
worker/inspect panes, and blocking Plan decisions retain their existing guards.
`Shift+Tab` toggles only **Build → Plan** and **Plan → Build**.

`/orchestrate <prompt>` instead strips its own leading prefix and submits the
ordered remainder with typed `RequestBehavior::Orchestrate`. It never parses a
nested command/skill in the remainder. Text/image and image-only arguments work;
a bare command is a local error retaining the draft. Completion Enter only inserts
the command; Ctrl-Enter submits it. History/recall derive the prefix from metadata;
keeping it on edit creates a fresh obligation, removing it produces Standard.
Literal Standard prompts beginning with `/` or `$` receive a leading-space display
escape so recall cannot accidentally turn data into a command. ACP requires the
version-1 `zevria.orchestration` prompt metadata extension; ordinary text is literal.
Neither surface implicitly switches modes or approves/revises a pending Plan.

The acknowledged selection is authoritative session-local state, not a global
default. Once a conversation has been saved, `--continue`, `/resume`, and ordinary
ACP load/resume restore it, including a switch immediately followed by close with
no intervening assistant response. A new unused session keeps mode-only choices
in memory and creates no transcript, so it cannot be resumed after close. Selecting a mode alone does not approve,
abandon, revise, or erase a Plan artifact. A pending **Ready** artifact forces
Plan mode and retains the existing versioned approval decision; this restoration
is not approval and cannot start implementation. Planning with a retained artifact,
Resolved history, or an ensemble **Published** artifact must not erase a later
explicit selection. Publication alone does not opt into Build or orchestration.
Fresh roots still start Build and do not inherit the source's mode selection.

One model-inert canonical record immediately follows optional `SessionModels`
at index zero; without models it must be the first item:

```json
{"zevria_session_mode":{"version":1,"selected":"build"}}
```

The version, exact ID, uniqueness, and position are validated before restoration
or writable recovery; malformed or truncated reserved mode records cannot be
silently discarded. A persisted legacy `selected: "orchestrate"` is explicitly
unsupported: loading fails before restoration/repair with guidance to start fresh
Build and use `/orchestrate <prompt>`; original log bytes remain unchanged.
Literal marker text inside a message stays ordinary text.
Supported histories without this record use their authoritative Plan state:
Planning/Ready/Published/Resolved restore Plan; Idle restores Build. Model header
changes, compaction, and transcript edits preserve the selection. `SetMode` uses
a staged atomic rewrite for materialized transcripts (memory-only installation
for pending new sessions), returns correlated `ModeResult`, and allocates no turn ID
or provider request. Equal selections do not rewrite. Busy, read-only, restricted
profile, degraded-persistence, and Ready requests are rejected without queueing.
Accepted workflow actions use `ModeChanged` and commit their selected mode with
their workflow records: revision and approval keep the source in Plan. The
new handoff session selects ordinary Build. Only the next actual request reconciles
newly selected workflow instructions; saving a selection does not send them.

The selected next mode and immutable in-flight mode are separate. Submission
captures the selected mode and model role locally. `TurnStarted` authoritatively
supplies the ordinary Build/Plan workflow mode, while ensemble workflow and pane
override retain the distinct Review, Explore, and Builder roles. All Build requests
use the saved Build model selection for `/model` and `/model-session`; Plan uses
its own saved selection.

The TUI-only `/new` command immediately starts an empty root in the same
workspace, without confirmation or a session picker. It requires eligible idle
root input with no blocking Plan dialog; it cannot run from worker/inspect panes
or replace a recalled transcript item. It takes no arguments (trailing whitespace
is accepted); submitting `/new anything` reports `Unknown command: /new anything`
and preserves the draft. The frontend returns `UiOutcome::New`, waits for normal
session shutdown, then starts `SessionStart::New` with the existing `Connecting…`
frame. The new session starts in Build mode with no conversation, Plan artifact or
handoff, or active-skill history. It inherits only the two current model/reasoning
selections, including configuration-origin choices, and rediscovers skills without
an opening prompt or automatic model turn. `/new` resets conversation, not model
preferences; configuration changes refresh catalogs and other roles but do not
replace the inherited Build/Plan pair. `/resume` and `--continue` restore the target
transcript's pair, which a subsequent `/new` then inherits. Repeated unused
`/new` replacements create no transcript files. Substantive old conversations and
their related artifacts remain available through `/resume`; existing historical
roots with canonical mode metadata are also retained without messages. Empty files and valid legacy metadata-only
roots without a saved mode are excluded and removed best-effort, while damaged
or substantive history is never safely empty. This is a fresh session,
not a full process/configuration reload: workspace contents, global settings
(including defaults saved by `/model`), and process-wide theme/startup policies
are unchanged. Cleanup failures that propagate prevent the next startup, and
fresh-start failures use the existing error reporting and terminal restoration
rather than returning silently to the old session.

Input is modal in a vim-like way, and the frontend always starts with the
input box disabled (Normal). `i` enables the input box (Insert) only while the
interactive composer is editable; `Esc` disables it again while preserving the
draft. Insert focus therefore implies an editable composer. Starting any turn
or other engine-backed operation leaves Insert for Normal and locks the
composer until the operation settles, after which the user presses `i` to begin
the next draft. Mode, focus, activity, warnings, profile, and accounting live in
the footer; the rounded composer exposes only prompt-local flags, while the
ordinary shared hints row advertises actions valid for its current state.

While the input box is disabled, including throughout an in-flight operation,
`j`/`k` and Up/Down scroll the conversation, `gg` and Home jump to the top,
and `G`/`End` re-pin the view to the bottom; PageUp/PageDown remain available
for larger steps. A downward transcript scroll that reaches or crosses the
rendered bottom also restores live-tail follow; Enter and other typing keys are
inert. A quick double `Esc` from either mode enters select mode (`j`/`k` move
between transcript items, `y`/`yy` copy, `za`/`zc`/`zo` fold). Normal and Select
share the `zm`/`zM` turn-fold and `zR` unfold-all chords described above, including
in inspect panes. These and `za`/`zc`/`zo` are the complete set of fold commands;
leaving select mode returns to Normal.

On supporting terminals, Zevria requests DEC alternate-scroll mode 1007 for
the lifetime of the alternate screen. The terminal translates wheel motion
into ordinary Up/Down input only while that screen is active and mouse tracking
is not captured. Wheel input therefore follows the current owner's existing
bindings: it scrolls wrapped transcript lines in Normal and whenever the
composer is locked, moves the selected transcript item in Select, and retains
focused-control navigation only in editable Insert, command menus,
session/question dialogs, and Plan approval. A wheel-generated Down that
reaches the transcript bottom therefore re-pins the live tail without an
explicit `G` or `End`, including while a turn is streaming. Zevria deliberately
does not enable mouse capture, so native terminal drag-to-select and copy remain
available; keyboard navigation is the fallback when mode 1007 is unsupported.

A leading `/` or `$` opens the command palette when the caret is within the
first sigil-led token. The palette is available for both fresh input and an
active transcript recall; its filter uses only the text between the sigil and
caret, so text after the caret is ignored. Accepting a highlighted row splices
the selected invocation through the caret, preserves the remaining suffix, and
places the caret after a separating space. For example, `/|hello world` can
become `/compact hello world` without losing the draft.

Unmodified `Enter` immediately submits an exact zero-argument built-in:
`/resume`, `/new`, `/compact`, or `/implement`. `Enter` only
accepts ensemble commands and `$skills`, which may need arguments, and `Tab`
only accepts every row. A non-whitespace suffix therefore keeps an accepted
built-in in the composer for editing rather than submitting it as a command.
The first space or newline before the caret closes the palette and restores
ordinary editor/navigation bindings. Pressing `Esc` in fresh input removes the
active completion prefix without clearing the preserved suffix; pressing `Esc`
while the palette is open during a recall cancels the complete recall and
restores the exact saved draft, cursor, and input mode. `Ctrl+Enter` remains the
general explicit submission binding, while plain Enter adds a newline for
multiline prompts and arguments when the palette is closed. Bracketed paste
arrives as one atomic editor event, so embedded newlines remain part of the
classified submission.

Composer layout greedily wraps whitespace-delimited visual words without
splitting punctuation away from the surrounding non-whitespace grapheme run.
When a width-fitting word moves to the next visual row, the internal separator
that selected the soft break is omitted from display but remains byte-for-byte
in the draft; explicit leading and trailing whitespace stays visible. Only a
word wider than the composer falls back to hard wrapping, and that fallback
splits exclusively at extended-grapheme boundaries, never within one wide
grapheme.

While the composer is editable in Insert, `Ctrl+Left` and `Ctrl+Right` move by
editor tokens across punctuation, whitespace, and explicit newlines: Unicode
alphanumeric graphemes and `_` form words, while other graphemes are
separators. `Ctrl+K` deletes from the caret to the current logical line end
without removing its newline or joining lines. `Ctrl+Shift+K` deletes the
current newline-delimited logical line together with its following delimiter,
or with its preceding delimiter when deleting the final line. A caret directly
before `\n` belongs to the preceding logical line. Terminals with an enhanced
keyboard protocol can report `Ctrl+Shift+K` distinctly; legacy terminals may
collapse it to the same event as `Ctrl+K`, in which case the frontend can only
perform the reported `Ctrl+K` behavior.

`Ctrl+Z` undoes and `Ctrl+Y` redoes local draft edits only while the composer
is editable in Insert, including an open completion menu or an empty draft.
They never submit input or alter accepted transcript history. Consecutive
character typing (including spaces) is one undo step; consecutive Backspace
is another. Grouping is action-based, not timed. Cursor/menu navigation,
mode/focus changes, and different editing actions close the current group.
Enter/newline, multiline terminal or clipboard paste, completion acceptance
or dismissal, either line-deletion command, and image attachment are individual
transactions. New content edits after undo discard redo; navigation, failed
edits and no-ops do not. Empty history stacks are harmless.

Ctrl+C's local nonempty-draft clear is undoable, including when a clipboard
read is pending. Undo restores only completed draft text, grapheme-safe caret,
registered image occurrences/ranges, and image ordinals—not canceled clipboard
work, engine operations, or application lifecycle actions. Canceling a pending
paste without changing content adds no undo entry. Undo/redo increment the live
draft generation instead of replaying an old generation, so stale clipboard
results and worker acknowledgements remain invalid even if visible content
matches again. Completion navigation and preferred-column state are reset on
replay; wrapping and scrolling are recomputed from the restored content.

History is memory-only and local to each composer/draft, bounded to 100
transactions across both stacks. Image snapshots share `PromptImage` backing
rather than duplicating encoded bytes. Accepted submissions, executed commands,
session restoration and other lifecycle resets discard history. Recalled
prompts start a fresh editing baseline; canceling recall restores the original
draft and its history. Rejected submissions and slash-mode changes restore the
saved history with a closed typing group; non-destructive mode selection and
temporary pane navigation preserve it. Acknowledgement identity includes
content, cursor, image ordinals and live generation, never history bookkeeping.
Question dialogs, pickers and Plan approval retain their own input ownership
and do not gain composer undo. In worker panes, Insert-mode Ctrl+Y is always
redo; confirmation uses `/confirm` or Normal-mode Ctrl+Y/`c` with the existing
eligibility and unsent-draft checks.

Fresh input and recalled rows use one classifier. Ordinary input becomes a
trimmed message; an exact known `$skill [arguments]` becomes a typed skill
turn; and exact `/ensemble-plan <prompt>` or `/ensemble-review <prompt>` input
becomes a typed ensemble run. `/orchestrate <prompt>` becomes a typed request
modifier and is also supported on recall. `/build`, `/plan`, `/resume`, `/new`,
`/compact`, `/implement`, `/review-implementation`, and `/fix-implementation` are fresh-only built-ins: during a recall, immediate
Enter submission reaches the existing local notice instead of replacing
history. Unknown commands, unknown skills, and ensemble commands missing a
prompt are local validation errors that leave the composer and active recall
untouched. A raw leading space is the literal escape hatch:
` /ensemble-plan text` and ` $skill text` are persisted as ordinary trimmed
messages rather than classified invocations.

Select mode exposes `Ctrl+E` on user prompt rows, persisted skill-invocation
rows, and an ensemble entry's command row (never its worker rows). Prompt
addresses are zero-based over only user-message and skill-invocation records;
ensemble starts never enter that numbering and use their stable run ID. Once
recalled, either target supports the same replacement matrix:

| recalled target | plain or leading-space-escaped text | exact `$skill [args]` | exact Plan/Review ensemble command |
| --- | --- | --- | --- |
| prompt ordinal, including a skill row | message turn | skill turn | fresh ensemble run |
| ensemble run ID | message turn | skill turn | fresh ensemble run |

The leading-space marker is not stored in JSONL. Consequently, recalling an
older literal message whose stored text begins with a now-recognized `/` or
`$` reclassifies it; add a leading space again to keep it literal. This is an
intentional provenance tradeoff that avoids changing the transcript format.

The core resolves either target without mutation, prepares validation, Plan
state, optional edit compaction, launcher configuration, and worker
descriptors against the retained prefix, then performs one durable
append-or-replace commit. For an edited message or skill, any folded automatic
checkpoint is part of the same tail rewrite; `CompactionCompleted` is emitted
before `TurnStarted`. For an ensemble replacement, a fresh run ID and fresh
worker IDs are committed before any worker launches. `TurnStarted` accepts
message and skill replacements, while `EnsembleStarted` accepts ensemble
replacements. Only at that event does the TUI prune the old rows and worker
panes. Validation, cancellation, configuration, worker discovery, compaction
preparation, or rewrite failure before acceptance leaves the original tail
intact in memory and on disk. Pre-acceptance refusals emit `TurnRejected` and
never append synthetic Error records, for append as well as edit commands.
Failures after acceptance belong to the newly durable replacement and never
restore discarded history.

Restoration rejects any malformed skill or Plan replay, including records in a
potentially discarded tail. Edits of valid history remain supported, including
rewinding a valid Ready Plan: preparation uses the retained prefix rather than
letting the discarded Ready state gate the replacement. Both reducers validate
the complete proposed branch before its durable acceptance. An invalid
uncommitted proposal is an ordinary rejection and does not poison the healthy
current branch. After a commit, both domains are installed together; unexpected
reduction failure is terminal. Successful replacement invalidates provider
continuation and prepared counts, refreshes skill policies and live queries,
re-estimates context usage, and recomputes automatic-compaction arming.

An accepted Plan prompt from Idle or Resolved appends `PlanRecord::Started` and enters `Planning { id, previous, draft }`. The working copy is the saved draft, otherwise the retained submitted artifact under revision, otherwise absent. In active Planning, `create_plan { markdown, replace }` saves an initial draft; an existing working copy requires explicit replacement. `update_plan { edits }` applies 1–32 ordered, atomic literal replacements or fence-aware exact ATX section-body edits. A failed edit changes nothing and points to `read_plan {}`, which returns a one-line label/byte count followed by the exact stored text. Save acknowledgements contain no mirror path. Reading does not validate the title. An edit's result must start with exactly `# <title>`, with a nonblank title and no leading or trailing whitespace in the title. Prefer 3–8 words for the title; the range is advisory. Draft sections may be incomplete, but submission requires nonempty Goal, Decisions, Implementation, Validation and Risks sections and enforces the configured byte limit.

A direct prompt uses the workflow state at its append or replacement anchor. From `Published(P1@r)`, the accepted operation, not the prompt or earlier reads, determines the transition:

| Action | Effect from `Published(P1@r)` |
| --- | --- |
| Plan prompt, `$skill`, discussion, `read_plan {}` | Stay Published; a read returns the submitted-revision label, byte count and exact Markdown. No Plan record, approval dialog or mirror write. |
| Successful `update_plan` | Open `RevisionRequested` with P1 retained; first save is draft 1 for `P1@(r+1)` on P1's original path. |
| Accepted `submit_plan {}` without edits | Open the same revision with no fabricated draft. Noncanonical text is rejected unchanged. |
| Successful `create_plan`, either value of `replace` | Open a new ID, with draft 1 for `P2@1` and its own mirror. |
| `/ensemble-plan <task>` | Start a new ID at admission, with no inherited working copy. Ensembles admitted during active Planning still use that active thread. |
| Mode selection (`/plan` or `/build`), direct Build prompt | Leave P1 Published and eligible for explicit `/implement`. Build has no Plan authoring scope. No automatic Plan continuation is offered from Published. |

For a Published Plan call, the engine derives a temporary Planning scope by reducing `RevisionRequested` (read/update/submit) or `Started` (create). A read, denial, failure or cancellation before acceptance cannot retain that opening. A successful save must reduce against the same scope, and submission must match the working copy byte for byte. Each save stores a `PlanRecord::DraftSaved { draft }` snapshot: target `PlanVersion`, cycle-local sequence starting at 1, exact Markdown and source turn. The engine persists `[ToolResults, optional Started or RevisionRequested, DraftSaved… in call order, directive updates…]` in one atomic transcript rewrite. It emits `ToolResults`, then one `PlanStateChanged` if changed, and mirrors only the last draft in the batch. The opening record and saves are not model input. Saves survive turns, restart and compaction, but neither open approval nor anchor compaction.

Only no-argument `submit_plan {}` completes ordinary planning; it validates and submits the stored text unchanged. After its short final confirmation succeeds, the engine appends `PlanRecord::Ready`, emits `TurnCompleted`, then `PlanStateChanged::Ready`. Ready and synthesized Published records must equal the cycle's saved draft in target and text when there is one; confirmed-worker publication is exempt. A failed or cancelled confirmation leaves the durable revision base or saved draft available for retry, not Ready or approved. Ready, Published, resolution and abandonment discard draft state.

After a persisted draft batch or artifact publication, the engine atomically
writes `.zevria/plans/<plan-session-id>/<plan-id>-<first-title-slug>.md`. The
first saved title (draft or artifact) fixes the path. Canonical text gains a
trailing newline; direct worker publication stays byte-exact. Workers/children
never write projections. The engine never reads the mirror as workflow input,
validates its contents, or repairs it on restore. Saves overwrite manual
edits; rewind/abandonment can leave stale content. Projection failures are
non-blocking `PlanProjectionWarning { version, draft, path, error }` events;
draft warnings are deduplicated per thread until a write succeeds. The path
appears in display metadata, not in a Fix prompt, Plan tool result, or the
static cacheable prefix.

Native transcript rows show `create_plan · <title>` with a bounded Markdown preview and muted mirror path, and `update_plan · N edits` with a bounded +/- diff. Successful `read_plan` results are hidden. Pending submission shows only `submit_plan`; completed rows use the detail title, falling back to legacy arguments. Successful submission acknowledgements are hidden; failures always show diagnostics. `ToolResultDetail::PlanDraft` never counts as a workspace change. Restore ignores DraftSaved records for rows, using the original calls and results instead. The complete submitted Markdown remains visible in the dedicated selectable artifact entry.

The Ready snapshot renders a dedicated, selectable Plan artifact plus two
versioned actions: implement in a new session or revise. `Plan ready` or
`Submitted plan` lives in the footer; the choice border retains only the exact
artifact version and approval controls. Every action
sends `ResolvePlan { expected: PlanVersion, decision }`; stale versions are
rejected without changing state. Revision retains the ID, projection path, and
last submitted artifact and increments the next artifact's revision. `Esc`
hides review without changing Ready and returns the composer to Normal mode;
`p` reopens the two-choice dialog for the retained version. `/implement` starts
an independent Build session from the submitted artifact, even after additional
unfinished revision discussion. When a newer unsubmitted draft exists, the recovery dialog explicitly warns that its changes are not included: implementation still uses the retained submitted revision. An accepted
Standard Build prompt while Planning still abandons the unfinished thread;
simply selecting Build does not. Explicit orchestration is rejected while Planning
or Ready, without revising, abandoning, or approving the Plan. Untyped submissions
while Ready are rejected. Only exact-version typed revision commands can move Ready
to Planning: idle root native composers send ordinary feedback or `$skill` this way
when review is hidden. Admission failure keeps Ready and the hidden review unchanged
and restores the draft. Queue dispatch, continuations, ensembles, compaction, edits
whose retained prefix is Ready, and mode/model management remain blocked; mode
commands cannot substitute for the version-checked decision.

Approval commits one `Resolved` record with the exact submitted artifact,
`Implemented { implementation_id }` and a reserved `build_session_id`. Only then
does `FreshHandoffRequested` ask the manager to open an independent Build. The
reservation is non-model metadata, not a file or a started session. Both model
selections (including reasoning and service tier) are inherited, not conversation
history or provider continuation state. The canonical Standard handoff prompt
is unchanged.

Startup replays only the named source root read-only, without leasing it. It
checks the current approval and full handoff, takes the ordinary reserved target
lease, and allocates a pending writer for that exact ID. `StartFromPlan` checks
again against the actual target before publishing `Handoff` with the first
no-clobber transcript commit. Build never updates the Plan's approval. Tool
results and replies remain in the normal histories, without a second summary.

Only an absent, unleased target with no retained review evidence is retryable.
Restoration uses the validated Plan ledger and probes only the reserved path
and lease. It does not replay the Plan again or open the Build history. An
explicit `/implement` retry revalidates the same approval, artifact and IDs. Once linked,
resume the Build even after failure, cancellation or interruption. An occupied
or invalid path is never repaired or replaced by startup. Selective history
deletion is unsupported: removing a Build before review can make it look unused.
Older approvals without a reserved ID cannot launch; resume the original Build
or make a new Plan decision. Existing handoffs and reviews still route normally.

In an idle linked Build session, `/review-implementation` takes no arguments.
It uses the handoff to route the request to the original Plan session, even
when Build has no completed result. The first review for each implementation
sends `Review the current implementation against your plan` as the user message.
On later reviews, the source Plan session matches the latest completed review
for that implementation and linked Build session against the latest fix start
reported by Build:

- A completed fix for that review forwards the latest settled non-blank reply
  from a turn executed in Build mode since the fix, verbatim. Switching modes
  does not turn Plan replies into Build replies. Manual compaction, including
  its typed failure or cancellation records, is maintenance rather than a Build
  turn. A blank or interrupted latest Build turn gets a fixed post-fix re-review
  prompt instead.
- A fix for that review with no matching completion record gets an
  incomplete-fix prompt to inspect partial edits. Partial output is not forwarded.
- With no fix for that review (including an older fix already reviewed), Plan
  gets a neutral prompt to re-inspect the workspace against the plan and the
  previous review. All fixed follow-up prompts use the `FollowUp` directive.

Follow-ups send the approved Plan version, the corresponding completed review
ID, and a bounded excerpt as a separate reference message, not as part of the
user task. They do not inject a full Plan or review snapshot. For `PostFixReply`,
that reference also labels the verbatim Build reply as unverified data. Local
compaction retains or summarizes the reference and the exact user message
as one unit. The read-only directive is scoped to the active review, and when
reprojected after a checkpoint it refers to the reply forwarded at the start
of that review, not to the preceding model item.

The review's request directive and runtime allow-list permit workspace
inspection, not Plan tools, file edits, or background work. MCP access is limited to read-only Plan-scoped tools. The
original static instructions and tool declarations stay pinned, and appending
another review leaves earlier prompts and their directives unchanged. A historical
root declaration window can retain a retired submission tool name in its
rendered policy for prefix reuse; this does not make the tool executable. The model
replies in prose or Markdown, and a non-blank successful final reply is saved
verbatim in the Plan transcript as the latest completed review. There is no
automatic fix.

Review does not require an ordinary Plan turn to reconcile a changed tool
catalog. The engine folds the current window's Initial and ordered Additional
declarations, retaining only definitions still present and permitted in Plan.
That snapshot limits execution and seeds the next Initial if the review crosses
a checkpoint. With no window yet, the ordinary initial Plan definitions seed the
snapshot. Existing provider input and tool order are not rewritten. Capacity
checks and dispatch use the same projection: no Additional declarations or new
MCP instructions enter a review. Revocations still apply. Each call checks live
read-only permissions and invokes the very registration whose definition matched
the snapshot. On turn exit, ordinary catalog reconciliation resumes.

In the original Plan session, `/fix-implementation` takes no arguments and
routes that latest completed reply back to its linked Build session. Build
runs the reply verbatim as the task body with standard Build permissions and
its original history. A fix can be repeated; busy, missing, or wrong-mode
routes never create a substitute session. A fix does not overwrite the
original Build outcome. The first Fix dispatch uses the review reply as its
only new task body. Pending background-job notices are delivered on subsequent
rounds, as in Build.

For a fresh handoff or linked Review/Fix, the host queues exactly one opening
command and returns its kind as transient restoration metadata. A fresh Build
stays private until `HandoffStarted` confirms publication. The host preserves
opening events for the frontend. On rejection or cancellation before publication,
it shuts down the provisional runtime and releases its lease before reporting
startup failure. For Review/Fix, TUI and Desktop register a pending turn before
reading events, so a rejection appears in the existing target session without
synthesizing a prompt. Ordinary resume never restores a pending operation from history.

Review and Fix prompt items appear only in the session that receives the task.
TUI and Desktop show collapsed previews by default and copy the original
engine-saved text, not the preview or title. Desktop preserves soft line breaks
in the expanded Markdown display without changing the clipboard text.

Only `Handoff`, `ImplementationReviewStarted`, and `ImplementationFixStarted`
project into model history.
An implementation resolution may follow `Ready`, `Published`, or a matching
retained artifact in `Planning`; no draft revision prose is promoted into the handoff.
Construction/restoration validates and installs state from typed transcript
records, and hosts seed frontend presentation from the engine-backed snapshot.
Thus `Planning`, pending Ready approval, and resolved handoffs survive restart
without an engine startup event. Durable mode selection is restored separately:
Ready forces Plan, but retained/Published artifacts and older resolved handoffs
do not override a later explicit selection. Startup never scans or repairs
Markdown projections: edited or stale files remain untouched and deleted files
remain absent, including after a crash between Ready persistence and projection.
Manual Markdown changes never become approval, revision, or handoff input; the
transcript artifact remains authoritative. An accepted revision can overwrite
its original first-title path with canonical text (adding a final newline only
if missing). Editing a prompt or ensemble row atomically truncates its tail,
including any tool-batch Plan records, and installs state from only the retained
prefix and the replacement. A resumed session still at Published can review or
revise that artifact. Historical `Published → Started` records retain their
original IDs and meaning; there is no automatic merge, deletion, or recovery
from the mirror after a different plan already started.

`[session.plan]` configures `max_artifact_bytes` (default and hard ceiling
131072, also enforced on drafts and at the hard ceiling during replay), `allow_subtasks`, and `allow_skills`. The authoring tools change engine state, not workspace source. These settings can only narrow
Plan's optional workflow capabilities; they cannot add structured mutation
tools or native Build children. Request-local orchestration cannot override these settings.
Plan always receives `command`, whose inspection-only use is enforced by
instructions rather than a shell sandbox.

## Model/UI metadata boundary

Every root or child transcript line has one record class:

| Class | Records | Model input |
| --- | --- | --- |
| Session metadata | `zevria_session_models`, `zevria_session_mode` | Never |
| Conversation content | Bare user/assistant messages (optional `zevria_request`), `zevria_skill_invocation`, tool-result batches with atomic sidecars, Plan `Handoff` and `ImplementationReviewStarted`, ensemble `ReportsReady`, errors | Yes, except errors and hidden sidecars |
| Provider replay | `zevria_provider_replay`, with no sidecars | Native or portable projection |
| Model-input control | `zevria_skill_directive`, `zevria_request_directive`, `zevria_compaction` | Yes |
| Workflow state | Other Plan / ensemble records | Never |
| Response recovery | `zevria_incomplete_response` v1 | Never |
| Display metadata | No root/child transcript records; events and ACP `_meta` only | Never |

Normalized ACP `response_display` worker-log events are display-only evidence,
not root/child conversation content. Tool-result sidecars remain a 1:1 atomic
annotation used by task-snapshot replay and subtask correlation, never model
content. The one-reserved-envelope-per-record convention stays in force.

### Message and result storage

This is a breaking session payload change. Existing files are not migrated,
dual-written or guaranteed to open. Batch version 2 describes the atomic commit
boundary, not compatibility of the nested records. Every record starts with
`type`. A complete invalid record is an error, not a torn final write.

```jsonl
{"type":"message","role":"user","content":[{"type":"text","text":"Inspect the folder"}]}
{"type":"message","role":"assistant","content":[{"type":"tool_call","id":{"provider":"c1"},"function":{"name":"command","arguments":{"command":"ls"}}}]}
{"type":"tool_results","results":[{"id":"c1","call_id":"c1","name":"command","content":[{"type":"text","text":"README.md"}],"outcome":"success"}]}
```

`request_prompt` uses user blocks plus separate request metadata, references,
file selections and quoted excerpt. `compaction` stores ordered message blocks
and distinguishes a review's `context` from its verbatim `body`. Instructions,
Plan and Ensemble transitions keep their own typed records. Call handles
correlate results locally; the optional provider call ID is not the native
output item ID. Result entries are in call order. Only `outcome` is persisted.
On replay, every non-success outcome (including denial, cancellation, and
partial mutation) sets the model's `is_error` flag. Writes reject mismatches. `diagnostic`, `detail` and a hidden `skill` application
belong to that entry but are not part of model content. Separate directives
supply model-facing skill text. No tool capability or pending workflow
candidate is serialized with the result.

A completed native response is persisted only once:

```json
{"type":"provider_message","replay":{"provider":"openai.responses","version":1,"source_profile":{"provider":"openai","model":"gpt-5.6-sol"},"items":[{"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Done."}]}]}}
```

Model derives the display and tool-dispatch view from this validated ledger,
never from a preview. Same-source replay keeps native order and signatures;
a foreign profile gets the portable projection or an explicit error for
nonportable history. Providers render their own requests from borrowed model
items, not from JSONL. Wire fixtures independently pin cacheable prefix bytes.

Only an abandoned response with readable output or hosted activity leaves a
recovery record. It never accompanies its own successful response and is never
used to reconstruct model input:

```jsonl
{"zevria_incomplete_response":{"version":1,"attempt_id":"A","profile":{"provider":"openai","model":"m"},"response_id":"resp_1","outcome":"interrupted","presentation":[{"source":{"output_index":0,"part":{"summary":0},"item_id":"r_1"},"content":{"type":"reasoning","text":"Partial thought"}}],"hosted_activity":[{"kind":"web_search","item_id":"ws_1","output_index":1,"status":"searching","action":{"type":"search","query":"q"}}]}}
```

Recovery is immutable and model-inert: no revision, no elision, no native-tool
binding, and no completed/in-progress outcome. Loading rejects duplicate
`attempt_id`s. `restored_attempt` maps recovery directly to a display attempt
with revision 1, and independently derives committed Responses display from its
native replay. No neighboring record or text equality establishes a join.

Replay-only opaque data belongs to model-input control, for example a native
compaction replacement rather than response-recovery or display metadata:

```json
{"zevria_compaction":{"version":1,"trigger":"manual","backend":"openai_responses_compact","replacement_history":[{"type":"replay_only","replay":{"provider":"openai.responses","version":1,"source_profile":{"provider":"openai","model":"m"},"items":[{"type":"compaction","encrypted_content":"opaque"}]}}],"retained_user_messages":[]}}
```

`openai.responses` and `anthropic.messages` are persisted v1 wire-protocol
identifiers, unrelated to a configured provider key such as `openai`, `deepseek`,
`glm`, or `anthropic`. Native replay requires both protocol and exact source-profile
equality. Messages ledgers store ordered raw content blocks and an optional
`prefix_binding` (64 lowercase hex); this field is omitted on Responses records.
Messages thinking/redacted-thinking replay additionally requires its canonical
system/tools/earlier-message hash to match the binding. Prefix changes strip
thinking from the projection, never from storage. Cache markers do not affect
bindings. See [preserved thinking](anthropic-messages.md#preserved-thinking-and-binding). A foreign target receives
a deterministic portable projection containing visible text/refusals and
re-correlated function calls/results; reasoning, encrypted/opaque data,
unknown native output, message/item IDs, and provider call IDs are omitted.
Replay-only opaque checkpoints cannot cross profiles without confirmed portable
conversion. Roots with more than one selectable catalog profile force local-summary
compaction, even when all assigned roles currently share a profile. Genuinely
single-profile roots and single-profile Explore or Builder children may use configured remote
Responses compaction.

Deserialization validates the envelope and reconstructs the cached canonical
message. Unsupported replay versions and malformed current-v1 records, including
records without `source_profile`, are hard resume errors rather than malformed
lines that recovery may skip. Mixed legacy message-plus-replay records,
malformed current envelopes, and replays that cannot produce assistant content
are rejected; there is no plain-assistant fallback. A
successful launch's `ToolResultMetadata` additionally carries an optional
`subtask` field correlating the row with its child subsession. The transcript's
`model_history` accessor returns only inner messages, never metadata. A
current-format incomplete final line without a newline can be recovered as one
whole append if all compacted attempts still have their linked replays;
recognizable unsupported formats and orphaned compacted attempts are never
discarded as crash debris.

Child transcripts live under `.zevria/subsessions/<root-session-id>/`, outside
the sessions directory, so `latest_session_file` and `--continue` see only
root sessions. On resume the composition root reloads child transcripts into
inspect-only historical panes with the same body-plus-footer layout and shared
configured-profile fallbacks as live children.

## Add a wire adapter

Adding a provider key or model for an existing protocol requires only a
`models.jsonc` catalog entry and TOML role assignments. A genuinely new wire
protocol needs a compiled adapter:

1. Create a pure codec crate, like `zevria-responses` or `zevria-anthropic`,
   depending only on foundation/content/instructions/model and external codecs.
   Request projection, body construction, stream accumulation and classification
   belong here, without HTTP, execution channels, storage or engine dependencies.
2. Add strict protocol-specific configuration plus transport/runtime types in
   `zevria-provider`; reuse HTTP diagnostics and recovery mechanics. Extend the
   configuration discriminator and router runtime enum, not core or the frontends.
3. Implement `ModelProvider` for the runtime and delegate through `ProviderRouter`.
   It must:
   - resolve `ModelRequest.model_role` to an immutable profile before dispatch
     and keep that selection fixed for all native retries;
   - send `ModelRequest.instructions` as the sole top-level instructions and
     project ordered `DeveloperInstruction` skill input verbatim; reject raw system
     messages instead of lifting them into request properties;
   - validate maintenance input structurally: no ordered directives, with the
     no-tool maintenance policy carried by `request.instructions`;
   - advertise every registered tool when `allowed_tool_names` is `None`, or
     only the explicit names when it is `Some`;
   - preserve that policy snapshot across provider-native retries and
     continuations;
   - treat `reset` as "local history has diverged from any provider-side
     state": the next `complete` must send the full request history, never
     resume a native continuation.

```rust,ignore
impl ModelProvider for MyProvider {
    fn complete<'a>(
        &'a mut self,
        request: ModelRequest<'a>,
        progress: ProgressReporter,
    ) -> ProviderFuture<'a> {
        Box::pin(async move {
            let message = self.client.complete(request).await?;
            progress.stream_updated(message.clone());
            ModelResponse::plain(message)
        })
    }

    fn reset(&mut self) {
        // Local history has diverged from any provider-side continuation
        // state (a failed turn, or subtask results committed between
        // requests); the next complete() must send full request history.
    }
}
```

Inject the shared `ToolServerHandle` if the provider advertises tools. A
provider must not execute tool calls, write transcripts, or emit terminal/UI
events. App constructs `SessionEngine<ProviderRouter>`; no core switch statement
is required. Do not introduce a vendor enum merely to name another endpoint that
already speaks an implemented protocol. Native Messages is stateless and always
returns `Unsupported` from compaction, selecting core's local-summary path.

Tests should use a scripted local transport and pin protocol conversion,
streaming, retry limits, reset behavior, and provider-native continuation.

## Add a tool

Implement `zevria_tool_runtime::Tool` in `zevria-tools`. Define `Args`,
`Output`, `Error`, the description and ordered `schemars` schema. Return the
model content from `call` and set `context.effects.detail` for display evidence.
Map model-fixable errors with `map_error`. Register it in the appropriate host
registry and update the role policy separately:

```rust,ignore
use zevria_tool_runtime::RegistryBuilder;
let registry = RegistryBuilder::new()
    .tool(TaskTool)
    .tool(ReadImageTool::new(workspace))
    .build();
```

Only the engine and root MCP manager share this handle. Providers see ordered
`ToolDeclaration` snapshots, never handlers. Dynamic publications replace a
whole owned group. The engine checks current authority separately from the
historical declaration, then acquires a handler without holding a lock across
execution. Each invocation consumes fresh capabilities and returns typed
effects. The engine validates workflow candidates before committing records;
model text is not a source of workflow state.

Test the tool independently, then add an engine test for schema visibility,
call correlation, ordering, and error output where relevant.

## Add a frontend

An in-process frontend uses `zevria-host`, never `SessionEngine`, providers or
production tools directly. The desktop in `crates/desktop` is the reference
non-terminal integration; ACP uses the host's object-safe factory.
A new renderer must reuse `zevria-presentation`, rather than copy the TUI reducer.

```rust,ignore
let mut running = zevria_host::start_session(&config, &workspace, start).await?;
let restored = running.take_restored(); // one move; child transcripts already loaded
let mut model = restore_frontend(restored)?; // installs presentation::RestorationInput
let commands = running.command_sender();
let mut updates = running.take_event_receiver()?;
let mut exits = running.take_exit_receiver()?;
loop {
    tokio::select! {
        exit = exits.recv() => { show_engine_stopped(exit); break; }
        update = updates.recv() => match update {
            Some(SessionUpdate::Lifecycle(event)) => apply_hooks(model.reduce(event)),
            Some(SessionUpdate::Streams(batch)) => apply_changed_panes(&mut model, batch),
            None => break,
        },
    }
}
drop(updates); // unblock bounded lifecycle sends before joining
drop(commands);
drop(exits);
running.shutdown().await?;
```

Send `SessionCommand::Turn(TurnCommand)` work and select on the single ordered update
receiver. Reduce every lifecycle event losslessly and apply each stream batch
as changed-target state; the receiver has already coalesced superseded values
and fenced stale ones. Do not retain a second stream watcher or recreate merge
logic in the frontend. Treat `TurnStarted` as the authoritative user-message
and durable acceptance
boundary. Locally lock every engine-backed action before acknowledgement so
duplicate input cannot race the engine; while pending, `Ctrl+C` targets the
unnamed active operation, and after promotion it targets the learned turn ID.
Treat `PlanStateChanged` as the authoritative workflow snapshot, do not copy
the artifact into dialog-only state, and send versioned `ResolvePlan`
decisions while disabling duplicate confirmation until the workflow settles
or fails.

Host's `RunningSession` owns provider startup, transcript restoration and
repair, the engine and supervisors, lease retention, background-failure observation,
ordered shutdown, and empty-transcript cleanup. A frontend takes one
`RestoredSession` payload (including already-loaded child transcripts and
worker-journal records), the sole event receiver and a cloned command sender,
then drops those endpoints before awaiting runtime shutdown. Neither the authoritative
cleanup path nor the runtime's task/lease ownership is publicly mutable. Host's
`acp_host` implements `zevria-acp`'s object-safe runtime factory over that handle;
this keeps provider and production-tool dependencies out of the ACP frontend crate.
Validated application configuration likewise exposes only read-only startup views,
so its source values cannot diverge from derived routing and compaction policy.

The Ratatui implementation demonstrates the separation:

- [`app.rs`](../crates/tui/src/app.rs) — public façade, input coordinator, and
  frontend-specific `Reduction` hooks, with focused terminal state modules under
  [`app/`](../crates/tui/src/app/);
- [`composer.rs`](../crates/tui-input/src/composer.rs) — grapheme-aware editor and
  command/skill completion state;
- [`frame_layout.rs`](../crates/tui/src/frame_layout.rs) — private frame allocation
  and lower-surface height policy, kept with App;
- [`chrome.rs`](../crates/tui-widgets/src/chrome.rs) — bounds-checked painters for the protected workspace row and adaptive gap,
  gutters, accents, brackets, prompt chrome, and the horizontally inset status
  rectangle;
- [`workspace_header.rs`](../crates/tui-widgets/src/workspace_header.rs) — startup-path
  state, shared display-only path formatting from `zevria-presentation`, direct
  Git `HEAD` discovery/refresh, and adaptive one-row rendering;
- [`zevria-theme`](../crates/theme/src/lib.rs) and its [modules](../crates/theme/src/) —
  immutable selected semantic tokens, strict concrete documents, deterministic
  OKLCH generation, contrast/CVD validation, and the unchanged built-in fallback;
- [`render.rs`](../crates/tui/src/render.rs) — borderless transcript, lower
  surfaces, and cache-aligned visible-window rendering;
- [`status.rs`](../crates/tui/src/status.rs) — semantic status views and
  accents, adaptive display-cell compression, and explicit default-background
  span rendering;
- [`text.rs`](../crates/tui-widgets/src/text.rs) — shared grapheme-safe terminal-width
  helpers, including leading-ellipsis path truncation, used by global chrome,
  footer, and modal titles;
- [`layout.rs`](../crates/tui/src/layout.rs) — incremental layout cache so a
  frame re-renders only changed entries and draws only the visible window;
- [`syntax.rs`](../crates/tui-widgets/src/syntax.rs) — shared Syntect grammar lookup,
  Zevria theme mapping, and stateful highlighting for Markdown fences, command
  previews, and structured file diffs;
- [`diff_render.rs`](../crates/tui-widgets/src/diff_render.rs) — grammar-aware
  structured file-change rendering that is complete for `write`/`delete` and
  bounded by rendered wrapped rows for `edit`;
- [`runtime.rs`](../crates/tui/src/runtime.rs) — terminal, channels,
  clipboard side effects, and the session-view manager that owns global
  workspace chrome and routes tagged child events into inspect-only panes;
- [`markdown.rs`](../crates/tui-widgets/src/markdown.rs) — Markdown parsing and layout.

The sibling [`zevria-acp`](../crates/acp/) frontend builds an ACP V1 Agent over the same channels. It owns session registration, protocol correlation, append-only stream segmentation, transcript replay, form elicitation, and Plan decisions, but receives provider-neutral runtime handles from host. It never initializes Ratatui/crossterm and never depends on provider or production-tool implementations.

Headless frontend tests can consume the event receiver directly; no terminal
or provider-specific types are necessary.

## Compatibility boundaries

Only the current response-recovery and display formats are accepted. Retired
search-attempt and assistant display-link envelopes are unsupported reserved
keys, including torn tails; worker `response_display` v1 is rejected. Start a
fresh session rather than migrating these histories. Current incomplete-response
v1 and ACP display v2 do not change provider replay v1 or any request bytes.


Build/Plan selection is authoritative session-local engine state, distinct
from the immutable in-flight request mode and from the Build/Plan model identities.
After a conversation is saved, mode-only changes need no subsequent prompt to
survive close/resume. Before that, new-session selections remain memory-only;
existing historical metadata-only files retain their discovery/resume behavior.
The Plan workflow is independently reconstructed from standalone `zevria_plan`
transcript records, so pending approval is neither ephemeral nor inferred from
message text. Ready forces Plan without approving it; retained or Published
artifacts do not overwrite an explicit selection. New sessions and both typed
Plan implementation handoffs start Standard Build. Orchestration is typed,
request-local opt-in, not a persisted mode; it adds no model role or assignment,
and worker Plan/Review remains unchanged. Older workflow events, saved Plan files, and skill
lifecycle formats are not migrated. Unsupported history rejects the entire open
before restoration or writes; no partial session is activated. Bare message/error
JSONL shapes and current reserved tool-result sidecars remain distinct from typed
workflow records. The
Rust adapter APIs and visible Ratatui workflow may evolve with the compile-time
architecture.

The session workflow refactor changes the Rust API and command/event protocol:
commands are grouped into Turn/Control/Manage, `handle_turn` replaces the contextual
command API, and pre-acceptance refusals emit `TurnRejected`. All in-workspace
consumers use this protocol. Saved mode selection must be preserved by transcript
replacement, compaction, and restoration independently of artifact replay. Only
supported persisted formats are accepted; backward compatibility is not required,
and message text or historical Plan artifacts are not a mode-migration mechanism.
