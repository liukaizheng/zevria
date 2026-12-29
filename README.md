# Zevria

English | [简体中文](README.zh-CN.md)

Zevria is a terminal coding agent written in Rust. It can investigate a codebase,
prepare a plan for approval, edit files, run commands, and delegate independent
work—all from an interactive terminal UI. It also runs as a headless
Agent Client Protocol (ACP) agent for editors and other clients.

<video src="https://github.com/user-attachments/assets/fab67791-6691-473a-b342-975c9924bc7f" controls width="100%" aria-label="Zevria working on a coding task in an interactive terminal"></video>

> **Under active development.** APIs, configuration, protocols, and saved-session
> formats may change without backward compatibility.

## Highlights

- **Collaborative Plan writing:** `/ensemble-plan <prompt>` gathers independent
  proposals from configured ACP agents (Codex, Claude Code, Antigravity CLI, and
  Zevria by default) and synthesizes a Plan after you review and confirm the proposals.
  Workers must be installed and authenticated.
- **Vim-style transcript navigation:** switch between Normal and Insert modes,
  move quickly through messages, copy message or tool content, and fold or unfold
  transcript items and turns with familiar Vim-inspired controls.

## Getting started

### Preparation

Install these prerequisites before running Zevria; its installer does not bundle them:

- **[ripgrep (`rg`)](https://github.com/BurntSushi/ripgrep)** searches files and source
  code for text or patterns, recursively and quickly. It is Zevria's search tool
  for locating relevant files and code; by default it respects ignore rules.
- **[RTK](https://github.com/rtk-ai/rtk)** routes shell commands and filters or
  compresses their output, keeping command results concise. Zevria's command
  workflow expects it; for example, search with `rtk rg "pattern" src`. Both
  frontends hide `rtk` routing when displaying commands, while copies and the
  model see the exact command.
- **Windows only — [Git for Windows](https://gitforwindows.org/)** provides Git
  Bash, the only shell backend for Zevria command tools on Windows.

**Terminal support:** Zevria's status markers (such as `○`, `⠏`, `✓`, and `✗`)
are colored Unicode characters, not special image icons. Any terminal with Unicode
glyph and color support can render them. For full TUI input behavior, choose a
terminal that supports enhanced keyboard reporting, which lets Zevria distinguish
`Ctrl+Enter` from `Enter` (otherwise it may be reported as plain `Enter`):

- **[Ghostty](https://ghostty.org/)** — a supported choice on macOS and Linux;
  it supports this enhanced keyboard input and colored Unicode glyphs.
- **[WezTerm](https://wezterm.org/)** — a supported choice on macOS, Linux, and
  Windows, with the same keyboard and glyph support.
- **Other Windows terminals** — use one compatible with Zevria's enhanced
  keyboard input and Unicode/color rendering.

The terminal choices are recommendations for reliable display and key handling;
status markers themselves do not depend on a proprietary icon protocol.

### 1. Install Zevria

**Linux x64 GNU / Apple Silicon macOS** (including Bash under Rosetta):

```sh
curl -fsSL --proto '=https' --proto-redir '=https' https://raw.githubusercontent.com/liukaizheng/zevria/main/install.sh | bash
```

**Windows x64**, in Windows PowerShell 5.1 or PowerShell 7 (not Git Bash):

```powershell
irm https://raw.githubusercontent.com/liukaizheng/zevria/main/install.ps1 | iex
```

These commands execute downloaded installer source. Prefer to download and inspect
it first if required by your security policy; see [installation details](docs/releases.md#standalone-installers)
for that alternative, source pinning, manual downloads, and unsigned-release limits.
The moving URLs work after these files reach `main`; a missing stable release is
an error, not permission to install an unverified substitute.

The installers verify the release checksum and executable version, then install
only Zevria into the resolved home's `.zevria/bin`, with automatic **user-level**
PATH setup. Rust is not needed. Linux needs Bash 3.2+, curl, tar and sha256sum or
shasum; macOS has the supported system Bash and utilities. Intel macOS, Linux
ARM64/musl and Windows ARM64 are not packaged.

- Set an absolute `ZEVRIA_INSTALL` to change the executable root (not configuration
  or history locations). Spaces and Unicode are supported.
- Pin a binary version with `bash -s -- v0.0.1` at the end of the Bash pipeline,
  or download `install.ps1` and run `./install.ps1 -Version v0.0.1`. Examples use
  placeholder versions, not a claim about the newest release.
- Use `--no-path-update` / `-NoPathUpdate` to leave PATH and profiles untouched.
- Open a new shell or use the printed refresh instructions. A piped/child installer
  cannot change its parent shell; Windows machine PATH may still shadow user PATH.
- Reruns replace the selected root, including same-version repairs and downgrades.
  To roll back, rerun with the desired version. Other roots and provider files are
  left alone.

Configure a model endpoint implementing **OpenAI Responses** or native
**Anthropic Messages** (not Chat Completions alone). The provider's `protocol`
selects the wire adapter; protocols can coexist in one model catalog.
The installer does not install the tools listed in [Preparation](#preparation),
install Rust, or set up provider credentials. See [command conventions](docs/instructions/command-conventions.md).

**Source-build alternative:** with Rust/Cargo (Rust 2024 support), Git, network
access, and native build tools, run this from a checkout:

```sh
cargo install --path crates/zevria --locked
```

For source builds, ensure Cargo's bin directory is on PATH. Then launch Zevria
from the project you want to work on, not necessarily from this checkout:

```sh
cd /path/to/your/project
zevria
```

The startup working directory determines the workspace, project guidance, skills,
and session storage. Starting in a repository subdirectory does not automatically
select the Git root.

### Windows: native Zevria with Git Bash

`zevria.exe` always runs as a native Windows process. You can launch it from
PowerShell, cmd, Git Bash, or an ACP client; command tools always run in
noninteractive **Git for Windows Bash**, not the parent shell. Install Git for
Windows and native RTK before interactive or ACP use. Help, version, and the
`skills`, `theme`, and `clean` commands can run without Bash, RTK, or model setup.

Run `zevria` for the terminal UI or `zevria --acp` for an ACP client. ACP uses
native Windows paths. Configure providers in your Windows home. Windows uses the
same `<workspace>/.zevria/` state layout as Linux and macOS. If your Windows
history is still under `.zevria/windows/`, see the
[optional offline transfer](docs/windows.md#optional-offline-transfer-of-legacy-windows-state).
Linux and macOS builds run directly with their existing shell behavior.

See the [Windows setup and acceptance checklist](docs/windows.md) for Git Bash
and RTK setup, supported filesystems, and ACP and terminal checks.

### 2. Configure a provider and model roles

On first run, Zevria creates whichever of these files are missing, then exits
before opening a session:

| File | Purpose |
| --- | --- |
| `~/.zevria/config.toml` | Model-role assignments and session, skills, ACP, ensemble, command, theme, and logging settings. |
| `~/.zevria/models.jsonc` | Provider endpoints, credentials, model IDs, and model capabilities. |

The generated files are commented setup templates, **not a working default
configuration**. You must configure at least one provider/model and all five
model roles.

Here is a minimal configuration shape. **Replace the example endpoint, API key,
model ID, token limits, and reasoning capabilities with values supported by your
provider.** The numbers and capabilities below are illustrative, not detected
from an endpoint.

`~/.zevria/models.jsonc`:

```jsonc
{
  "providers": {
    "primary": {
      "protocol": "openai.responses",
      "base_url": "https://provider.example/v1/responses",
      "api_key": "replace-with-api-key",
      "supports_websockets": false,
      "models": {
        "your-model-id": {
          "context_window_tokens": 128000,
          "retained_user_tokens": 10000,
          "reasoning_levels": ["low", "medium", "high"],
          "reasoning_summary_level": "detailed"
        }
      }
    }
  }
}
```

Uncomment and replace the `[modes]` block in `~/.zevria/config.toml`:

```toml
[modes]
plan = { provider = "primary", model = "your-model-id", reasoning_level = "high" }
build = { provider = "primary", model = "your-model-id", reasoning_level = "medium" }
review = { provider = "primary", model = "your-model-id", reasoning_level = "high" }
explore = { provider = "primary", model = "your-model-id", reasoning_level = "low" }
builder = { provider = "primary", model = "your-model-id", reasoning_level = "high" }
```

All five assignments are required, even if they use the same model. Explicit
orchestration uses `build`; there is no orchestration mode or sixth model role.

Important configuration details:

- `protocol` is `openai.responses` (the default when omitted) or
  `anthropic.messages`. Schemas and compatibility flags are protocol-specific.
- Only `anthropic.messages` accepts `prompt_cache_ttl` (`"5m"` by default or
  `"1h"`) and `prompt_cache_keepalive` (`false` by default) alongside `models`.
  Keepalive resends the prompt during long streams and can incur charges.
  Remove the old `compatibility.prompt_caching` flag. See
  [Anthropic prompt caching](docs/anthropic-messages.md#prompt-caching).
- `base_url` is the **full endpoint**, such as `/v1/responses` or `/v1/messages`,
  not a host root.
- A model's object key is its exact upstream model ID, not a local alias.
- An OpenAI provider can declare `"service_tiers": ["auto", "default", "flex", "scale", "priority"]`
  next to `models` in `models.jsonc`. Add `service_tier = "priority"` to a mode
  assignment or `[web_search]` in `config.toml` to select a listed tier. Omit it
  to use the upstream project default. Leave the list out for unsupported
  gateways; Anthropic does not accept it. See [service tiers](docs/responses-compatible.md#service-tiers)
  to migrate legacy settings.
- `api_key` in `models.jsonc` accepts a literal string or an explicit local helper
  such as `{ "command": "auth", "args": ["--key"], "refresh_interval_seconds": 300 }`.
  Helpers run lazily without a shell; their trimmed stdout supplies the key.
  Short-lived keys rotate without a restart, with one refresh on HTTP 401.
  There is no string interpolation or API-key environment override. Keep this
  file private and configure only non-interactive helpers you trust.
- JSONC supports comments and trailing commas. Provider compatibility flags,
  WebSocket support, token counting, and hosted search are endpoint-specific.
- `ZEVRIA_CONFIG=/path/to/config.toml` selects that TOML file **and the sibling
  `/path/to/models.jsonc`**. It does not change the workspace or skill locations.
- `session.max_model_calls` has been removed. Delete it from existing configuration
  files; strict parsing rejects it as an unknown field. There is no replacement
  call-count cap. Repeated tool continuations can increase runtime and cost until
  completion, cancellation, or another failure; transport retries and context
  capacity remain independently bounded.

For example, replace a provider's literal `api_key` with:

```jsonc
"api_key": {
  "command": "auth",
  "args": ["--key"],
  "timeout_seconds": 30,
  "refresh_interval_seconds": 300
}
```

This works for both protocols. The helper inherits Zevria's environment and runs
from the `models.jsonc` directory, not the workspace. See
[command-provided API keys](docs/responses-compatible.md#command-provided-api-keys)
for caching, failure handling, and platform details.

See [Responses-compatible providers](docs/responses-compatible.md) or
[native Claude / Anthropic Messages](docs/anthropic-messages.md) for protocol
configuration, gateway compatibility, thinking and caching. The generated
Claude example enables refusal fallbacks; it is separate from the Claude Code
ensemble agent. After configuration,
run `zevria` again from your project workspace.

## Vim-style transcript navigation

Zevria has Vim-inspired keyboard modes for moving around the conversation, copying
content, and folding transcript entries. It is **not a full Vim editor**: these
keys control Zevria's terminal interface, and the same key can do something
different depending on whether you are browsing, writing, or selecting.

### Three modes to remember

The terminal workspace keeps messages in one column. The open `Message` editor grows to six body rows and then scrolls. Select highlights the full width of the message body or block, including blank lines, without moving the text. Read-only child panes omit the editor. See [TUI interaction](docs/tui-interaction.md) and [themes](docs/themes.md).

- **Normal — browse.** This is the usual mode when Zevria opens and after a
  prompt is submitted. Use `j` / `k` to scroll, `gg` to jump to the top, and
  `G` to jump to the bottom. Press `i` to start writing or `v` to select transcript
  content.
- **Insert — write.** Type and edit your prompt in the composer. Outside an active
  completion, `Enter` adds a new line and `Ctrl+Enter` submits the draft. Press
  `Esc` to return to Normal mode.
- **Select — act on the transcript.** Press `v` in Normal mode to select a
  message, or press `Esc` twice quickly. Selection starts on a visible message
  without scrolling the conversation. In Message scope, `j` / `k` move between
  messages; `Enter` enters Block scope to move among that message's parts. `Esc`
  moves back one scope at a time, eventually returning to Normal mode.

`v` is a Normal-mode shortcut: in Insert mode, `v` and `z` are ordinary text. If
`v` appears to do nothing, make sure you are in Normal mode and transcript content
is visible; it will not scroll the conversation to find an item for you.

### Choose a model, thinking effort, and service tier

`Alt+M` opens the model picker from Normal, Insert (including completion),
or Select mode without submitting or changing your draft. Choose a configured
model, a supported effort, and (if offered) a tier or `unset (omit)`, then apply.
This changes only the captured
Build or Plan assignment **for this session**; it does not cycle models or change
the Build/Plan shortcut. On Desktop, open the sheet with `Ctrl+Cmd+M` on macOS,
`Ctrl+Shift+P` on Windows and Linux, the Session menu, or the status model
button. The optional tier choices appear below the efforts.

A writable root can open the picker while idle or during an accepted Build or
Plan turn, including during tool calls. It remains unavailable before the engine
accepts a submission, during other operations such as manual compaction or an
ensemble, and with Plan approval (even when hidden), an unanswered question,
recall, or a capturing dialog. Child panes cannot change models. `/model-session`
uses the same session-only picker; `/model` also saves the captured mode's global
default when applied.

Apply during a turn to hide the picker and see **Current A · Next turn B
(pending)** while A finishes, including any retries and tool follow-ups. Queued
messages start on B only after the engine acknowledges the change. Reopen the
picker to withdraw it before application. If conversion is required or the change
fails, messages stay queued until the change succeeds or you explicitly choose
**Continue with current model**. Closing the picker or declining conversion
does not release the queue. `/new`, resume, and handoff inherit only committed
selections.

Changing only effort and/or tier on the same profile and context policy preserves all
thinking, native reasoning/signatures/encrypted payloads, tools, and checkpoints.
It does not summarize or compact history, even when already over capacity. Normal
capacity checks and possible compaction still apply to the next conversational
turn. A real profile/context change retains compatibility checks and a separate
conversion confirmation when needed.

### Move through the conversation

In **Normal** mode:

- `j` / `k`: scroll down / up.
- `gg` / `G`: jump to the top / bottom. Type `g` twice for `gg`.
- `PageDown` / `PageUp` (or `Ctrl+F` / `Ctrl+B`): move down / up one page.
- `Ctrl+D` / `Ctrl+U`: move down / up half a page.
- `[` / `]`: jump to the previous / next turn start, including user prompts and
  approved Plan handoffs. From partway through a turn, `[` first returns to that
  turn's beginning; press it again for the preceding turn. There is no wraparound.

Turn jumps place the destination's message header on the first row of the
conversation content area, even if that leaves blank space below a short final
turn. They preserve folds and your draft, stay in Normal mode, and pause automatic
bottom-follow; `G` or `End` resumes it. Brackets are ordinary text in Insert mode
and do not navigate in Select mode.

In **Select** mode, `j` / `k` move the selection instead of scrolling. In Message
scope they choose the next / previous message; press `Enter` to enter Block scope,
where they move among that message's content blocks. Press `Esc` once to return
to Message scope, then again to leave Select mode. `Ctrl+D` / `Ctrl+U` in Select
mode jump to the next / previous user message; unlike Normal mode, they do not
scroll by half a page.

### Copy a message or tool output

1. In Normal mode, bring the content you want into view and press `v`.
2. Use `j` / `k` to select the message. Press `y` to copy its message content
   to the clipboard.
3. To copy just one part, press `Enter` to enter Block scope, then use `j` / `k`
   to select a block. Press `y` to copy that block's text or tool parameters.
4. To copy a tool's output, select its tool block and press `y` twice quickly:
   `yy`. In Message scope, `yy` is the same as `y`—it does not mean tool output.

### Fold and unfold transcript content

In the TUI, first select a message, block/item, or folded range for a local
fold action. Press the two keys in sequence—for example, `z` followed by `a`.
On Desktop, focus the corresponding disclosure or use the View menu.

| TUI | Desktop | What it does |
| --- | --- | --- |
| `za` | **Toggle fold**, or click/Enter/Space on a disclosure | Toggle the focused message, block/item, or folded range. |
| `zc` / `zo` | **Fold** / **Unfold** (⌥⌘← / ⌥⌘→) | Fold the target or open everything its summary represents, preserving nested folds. |
| `zm` | **Fold earlier content** (⇧⌘R, also in the title strip) | Show each turn’s final output, with a prompt preview and activity counts. |
| `zM` | **Fold older turns** (⌥⇧⌘R) | Keep only the last turn’s final output expanded. Older turns show prompt and answer previews with activity counts. |
| `zR` | **Unfold all** (⌥⌘R) | TUI expands everything. Desktop restores the current pane’s defaults. |

The TUI commands also work in Normal mode. Desktop shortcuts work in the composer
(Windows: `Ctrl+Shift+R`, `Alt+Shift+R`, `Ctrl+Shift+A`, respectively).
Desktop **Unfold all** clears manual choices too: ordinary tools and completed
thinking close, while live thinking stays open until it finishes.

A final output is a completed answer (including its sources) or a submitted Plan.
A folded prompt shows its first line. Adjacent activity collapses into one
row, such as `2 thoughts · 3 searches · 1 page ✓`, even when work spans multiple
calls. With `zM`, an older turn shows the first line of its final output next
to the counts, or counts alone if it has no final output. Both commands reopen
any final output they protect: `zm` after `zM` restores older answers without
reopening their activity. If the last turn has no final output, `zM` leaves no
answer expanded. These commands act on the current pane and content only; new
output arrives expanded. Folding does not edit the transcript or change what
Zevria sends to the model.

### A short practice run

After Zevria replies, you are back in Normal mode. Try this sequence:

1. Press `G` to go to the bottom of the transcript, then `v` to select the
   visible message.
2. Use `k` to move to the previous message, or `j` to move forward again.
3. Press `Enter` to inspect that message's blocks. Move with `j` / `k`, then
   press `y` to copy a block—or `yy` on a tool block to copy its output.
4. Press `Esc` to return to Message scope and `za` to fold or unfold that message.
   Press `Esc` again to leave Select mode.
5. Press `i` to start another prompt. Write it, submit with `Ctrl+Enter`, and
   Zevria returns to Normal mode while the response arrives.

Use `y` to copy; `Ctrl+C` is not the copy command and may cancel active work.
The [terminal UI controls](#using-the-terminal-ui) below list other useful keys.

## Collaborative Plan writing

Use `/ensemble-plan` when you want multiple agents to explore a task and help
shape one concrete Plan before implementation. Zevria starts independent ACP
Plan workers and gathers their proposals. Once every participating worker's
current proposal is explicitly confirmed, Zevria publishes a final Plan. With
multiple workers, Zevria verifies the evidence and synthesizes their proposals.
This is different from `/orchestrate`, which delegates implementation subtasks
for a Build request. Ensemble workers propose and discuss a plan; they do not
implement it.

### 1. Prepare the agents

Zevria needs its own working provider/model configuration for the root planning
and synthesis step. The workers also need to be configured and ready to launch.
New configurations select Codex, Claude Code, Antigravity CLI, and Zevria for
both Plan and Review. The Codex and Claude Code entries start ACP adapters
through `npx`; Antigravity starts directly with `agy acp`. Make sure the required
executables are on `PATH` and authenticate each external agent using its normal
CLI setup before starting an ensemble. Zevria cannot log in to an external agent for you.

To use **just Codex and Claude Code** as workers, set `plan_agents` in the
`[ensemble]` section of `~/.zevria/config.toml`. If the table already exists,
replace its `plan_agents` value rather than adding a second `[ensemble]` table:

```toml
[ensemble]
plan_agents = ["codex", "claude"]
```

The names are configuration IDs (`codex` and `claude`); the displayed worker
labels are **Codex** and **Claude Code**. This selects the workers, not Zevria's
root synthesis model, which still uses its configured Plan role. See the
[ensemble configuration guide](docs/ensemble.md#configuration-and-resource-lifetime)
for custom agents and setup details.

### 2. Start a planning run

In the root composer, press `i` and enter `/ensemble-plan` followed by a useful
task description. State the goal, constraints, important existing behavior, and
what you want the final Plan to cover. For example:

```text
/ensemble-plan Design a resumable upload feature for large files.
Compare a simple implementation with a chunked approach. Preserve existing
cancellation behavior, identify likely files and tests, and call out assumptions
that need my decision. Return a step-by-step implementation Plan; do not edit code.
```

Submit with `Ctrl+Enter`. Zevria starts the configured workers, and their
progress and proposals appear in the ensemble transcript.

### 3. Review proposals and ask for revisions

In the root transcript, press `v` to select the ensemble message, then `Enter`
to enter Block scope. Use `j` / `k` to move to a worker row and press `Enter` to
open that worker's pane. Read its proposal and, if useful, compare it with another
worker's pane; press `Ctrl+O` to return to the root ensemble. Each worker has its
own conversation and proposal.

A worker finishing is **not** the same as confirming its proposal. To ask for a
change, press `i` in that worker's pane, type ordinary feedback (for example,
“include a migration path and tests for interrupted uploads”), then press
`Ctrl+Enter`. Accepted feedback withdraws that worker's previous confirmation.
Wait for the worker to publish a fresh, complete Markdown Plan, review that version,
and confirm the new version.

When a proposal is ready, press `i` in that worker's pane, type `/confirm`, and
press `Ctrl+Enter`. This confirms the exact displayed revision
for inclusion in the ensemble's final Plan; it does **not** authorize code changes.
Confirm the current proposal from each participating worker. Zevria will not
silently treat an unconfirmed or failed worker as approved.

### 4. Get the combined Plan—and decide whether to implement

After every remaining participating worker's current proposal is explicitly
confirmed, Zevria completes the Plan workflow. With multiple workers, Zevria
checks the supporting evidence and synthesizes their proposals; if an important
preference is still unresolved, it may ask you a question. If the run originally
used exactly one worker, Zevria publishes that worker's confirmed Markdown as-is
instead of asking a second model to rewrite it.

The published Plan is the result of planning, **not an automatic implementation**.
When you are ready to make the changes, choose `/implement` to start an independent
Build session for the exact published version. For more worker controls, recovery, and edge cases, see the full
[ensemble guide](docs/ensemble.md).

The Plan transcript reserves a Build session ID. If startup fails before the
Build publishes its first transcript, reopen the Plan and retry `/implement`.
After publication, resume the linked Build even if the turn failed or was
cancelled. Use `/review-implementation` there and `/fix-implementation` in the
original Plan. Keep both histories: deleting one selectively is unsupported.
For approvals without a reservation, resume the original Build or make a new
Plan decision.

## Using the terminal UI

The [Vim-style transcript navigation](#vim-style-transcript-navigation) guide
above covers modes, prompt submission, movement, copying, and folding. The
[Collaborative Plan writing](#collaborative-plan-writing) guide explains
`/ensemble-plan`. This section covers other terminal UI controls and popups.

Type `/` in Insert mode to browse built-in command completions. `Enter` accepts
the highlighted row and runs it only when the whole draft is a valid,
parameterless built-in command. Commands needing a prompt, skills, and file
references only complete text; a suffix or attached image also prevents automatic
execution. Enter with no matching result does nothing.

Root and live Plan-worker drafts remain editable while work is pending or running.
In the root, `Ctrl+Enter` queues prompts (including images), `/orchestrate` and
`$skill` follow-ups in a visible, memory-only FIFO queue of up to 20 items. Each
runs as its own turn in its captured Build/Plan mode after earlier work fully
settles. Cancellation requests, failures/rejections, Ready Plans and mode mismatches
pause the queue until an explicit send; Plan decisions alone do not resume it.
An idle direct prompt-like send while paused runs ahead and resumes the queue.
Session replacement is blocked until queued items are sent or cleared. Live
Plan-worker admission is unchanged. Acknowledgements never clear a newer draft.
Historical and frozen panes are read-only.

| Key | Action |
| --- | --- |
| `Shift+Tab` | Switch between Build and Plan. |
| `Ctrl+V` | In Insert mode, paste image files from the Windows clipboard file list first, otherwise a native bitmap or text. |
| `Home` / `End` | Navigate to the start / end of the focused editor, list, transcript, or dialog. |
| `Tab` / `Ctrl+I` | Open the latest child when pane navigation is available; while completion is active, accept highlighted text only. |
| `r` | In Normal mode with an empty composer, recover a retained rejected draft. |
| `Ctrl+Enter` while busy | Queue a root prompt, `/orchestrate` or `$skill` follow-up and return to Normal; built-ins and ensembles are not queued. |
| `e` | In root Normal mode with an empty editable composer and no recall, edit the newest queued draft, including its images and undo history. |
| `Enter` / `Ctrl+Enter` on an empty prompt | On an idle root, send the next queued item and resume the queue in its displayed captured mode, even while waiting for the engine barrier. Use Normal Enter (unless a fresh-handoff retry is pending) or Insert Ctrl+Enter. |
| `Ctrl+C` | Act on the focused surface only: a composer clears its draft first; a transcript cancels eligible local work and pauses queued follow-ups. When idle, clear the root queue before quitting on the next press. Dialogs dismiss/cancel locally. |

Plan review defaults to **Revise**. Arrows, numbers and `n` select; `Enter`
activates the selected eligible choice. `Esc` and `Ctrl+C` hide review without
approving or revising; `p` reopens it. A hidden Ready Plan still requires an
explicit decision before new work can be submitted. See the
[TUI interaction contract](docs/tui-interaction.md) for cancellation and ownership
details.

On Windows, use **Copy**, not **Copy as path**, to paste local image files from
File Explorer or apps that supply a system file list. Text paths are not opened.
The TUI reads only ordinary files on local NTFS or ReFS drives; a bad entry
rejects the whole paste with a local error. A compliant GIF retains its
animation, and one `Ctrl+Z` undoes a multi-file paste. Pasting does not send
anything; submitted images are embedded in saved history. Clipboard image input
depends on desktop clipboard access and terminal key forwarding. See
[image input](docs/image-input.md) for limits and headless/SSH considerations.

### Reference workspace files

In Insert mode, type `@` at the start of the draft or after whitespace, then search
by filename or relative path. For example, `Explain @app` can complete to
`Explain @crates/tui/src/app.rs `. References also work in multiline prompts,
multiple times in one prompt, and within skill/ensemble arguments. Email addresses
and escaped `\@` stay ordinary text.

The **Files** popup shows full paths. Up/Down, PageUp/PageDown, and Home/End select;
Enter, Tab, and Ctrl+I insert without submitting. Loading/empty rows cannot be
accepted. Esc dismisses without removing the query; changing the query or caret
can reopen it. Ctrl+Enter always submits the actual draft, including unresolved
references, without accepting the highlighted result.

A selection is **only text, not attached file contents**. Paths with spaces, quotes,
or backslashes use a reversible quoted form, such as `@"docs/my file.md"`;
inside quotes, `\"` represents a quote and `\\` represents a backslash. Existing
images and surrounding draft text are preserved; one undo restores the query.

Search uses the captured startup workspace, not the Git root. It respects
`.gitignore`, `.ignore`, and applicable parent/Git exclude rules, including outside
Git repositories. Non-ignored hidden/configuration and binary files are included;
`.git` metadata, directories, outside-root/broken symlinks, and unsafe names are
not selectable. Directory symlinks are never traversed. The index builds lazily
in the background and refreshes when the popup reopens; cached suggestions may
remain visible during refresh. Limits or unreadable/omitted entries produce a
**Partial index** status rather than implying a complete search. There are no
filesystem watchers, and a reference is not a snapshot or a guarantee that the
path still exists. See the [file-reference contract](docs/tui-interaction.md#workspace-file-references)
for limits and lifecycle details.

### Choose a workflow

| Command | Workflow |
| --- | --- |
| `/build` | Implement in the current workspace, with optional read-only Explore subtasks. |
| `/plan` | Investigate, iteratively save and edit a plan draft, then submit it for approval without implementing it. |

Ordinary Build may use Explore but cannot launch Builders. `/orchestrate <prompt>`
requires at least two distinct accepted children together in one `launch_subtasks`
batch; it is not a persistent mode. The parent can also investigate and implement
directly, then integrate and validate the result. The scheduler must be configured
with `session.max_concurrent_subtasks >= 2`. Separate single-child calls do not
qualify, and unsatisfied delegation fails after at most one corrective continuation.
The next prompt is ordinary Build again.

A bare `/orchestrate` retains the draft and asks for a prompt. Neither `/build`
nor `/orchestrate <prompt>` approves or revises a pending Plan; resolve it explicitly.
Legacy transcripts containing the removed Orchestrate mode are rejected without
rewriting them; start a fresh Build session instead.

Other useful commands:

| Command | Purpose |
| --- | --- |
| `/new` | Start an empty Build conversation in this workspace, keeping both modes' model settings. |
| `/resume` | Choose a previous workspace session. |
| `/compact` | Summarize the active model context into a saved checkpoint. |
| `/model` | Select this role's model, reasoning, and optional tier; save to the session and global configuration. |
| `/model-session` | Select this mode's model, reasoning, and optional tier; retain on reset/resume without changing global defaults. |
| `/jobs` | Inspect all running background jobs and up to eight recent records in the terminal or desktop. Closing Jobs leaves processes running; closing the session stops them. Reopening restores recorded results and fragments. |
| `/subtasks` | List session subtasks and open one for inspection in the terminal or desktop, even during a turn. |
| `/side [question]`, `/btw [question]` | Open a read-only side conversation without interrupting the main session. |
| `/skills` | Inspect, enable, disable, and reload local skills. |
| `/ensemble-review <prompt>` | Collect independent ACP reviews and synthesize a read-only review. |

Stopping the agent does not stop background commands. Use Jobs to stop an
individual command or inspect its output without consuming the agent's read.
A status-only notification need not include output; automatic resumption is
marked separately. Each root reserves up to 16 MiB of background capture by
default. If the budget fills, the agent can read the older result named in the
error with `command_status`, even outside the eight recent records.

### Side Chat

Use `/side <question>` or `/btw <question>` to ask a parallel question, even
while the main session is working. Use **Shift+Cmd+S** on macOS, **Ctrl+Shift+L**
on Windows, or **Alt+B** in the terminal to open Side Chat. In Desktop, you can
select main transcript or diff text and use the shortcut or **Ask in Side Chat**.
Choose **Attach images**, paste an image, or drop image files into either
Desktop composer. This also works when sending `/side <question>` from the
main composer.

Inside a Desktop Side Chat, select conversation text or code and press **Cmd+L**
(**Ctrl+L** on Windows) or choose **Quote selection**. The snapshot goes to
that thread’s draft without sending. Open a file from the thread with **Cmd+P**
(**Ctrl+P**) to quote it alongside the conversation. Expand or remove each card
before sending a question or image. Both kinds share eight slots, 32 KiB each
and 64 KiB total. Sent snapshots are saved in history and shared with the model.

Use **Cmd+I** to focus Side Chat or switch between the conversation and draft,
and **Cmd+T** for a blank thread. With focus in Side Chat, **Ctrl+Tab** and
**Ctrl+Shift+Tab** cycle tabs, **Cmd+1**…**Cmd+9** select by position,
**Shift+Cmd+Enter** expands or restores, **Cmd+.** stops just that turn, and
**Cmd+W** hides the panel. On Windows replace Cmd with Ctrl. See **Cmd+/**
(**Ctrl+/**) for the [Side Chat shortcuts](docs/desktop.md#side-chat-follow-a-branch-without-leaving-the-root).

In the terminal, enter selection with `v` and use `Enter` to drill from a
message into its blocks. On an expanded block, `Enter` opens text selection:
use `v` for characters or `V` for lines, `s` to ask about the selection, and `y`
to copy it. You can also copy text using your terminal and choose `p` in the
Side Chat list (`/side --clip`). Inside a Side Chat, `m` quotes into the main
draft and `Ctrl+O` returns to the main pane.

In an idle Side Chat, choose **Edit and resend** beside Copy or press `Ctrl+E`
on a selected question or block in the terminal. You can edit any question you
sent in that thread, including the first. `Esc` restores your draft. Only when
the engine accepts the edit does it replace that question and the rest of the
thread. The parent, other threads and previously submitted quotes stay intact.
New `@side` references use the revised answers. Edits bypass the queue; Desktop
`↑` still recalls only unsent follow-ups, and terminal Side Chats have no queue.

Each saved thread stores its frozen settings, a reference to the safe parent
prefix, and its own messages. **Back up `.zevria/sessions/<id>.jsonl` and the
whole `.zevria/side-chats/<id>/` directory together**, including `snapshots/`.
Editing the main session can preserve the original prefix in a shared snapshot;
it does not erase that data. Stop all writers before copying or cleaning state.
ZT3 does not migrate previous transcript formats. The first
request can reuse the parent's cacheable prompt prefix; the provider decides
whether to serve it from cache. `command` runs in the shell with private,
foreground-only jobs and time and output limits. The runtime rejects
`background: true` and disables structured file mutation. The model is instructed
to use commands only for inspection; shell access is not a filesystem sandbox.
Other allowed tools are image reads, skill resources, configured web search,
and Plan-allowed MCP tools that declare read-only behavior. Only
explicitly quoting a reply or submitting an `@side:<id>` reference (optionally
`@side:<id>#<turn>`) brings its material back to the main conversation. Desktop
shows collapsible reference chips under the submitted prompt; expand one to
read its saved excerpt or open the Side Chat. The terminal shows compact
reference labels in the same place.

Build and Plan keep independent provider, model, reasoning, and optional tier selections through
mode switches, `/new`, and `/implement` (including the approval-dialog action).
Run `/review-implementation` from an idle linked Build session, even if the Build
never completed successfully. The first review of an implementation sends
`Review the current implementation against your plan` to the original Plan
session. Plan reviews the workspace read-only and never starts a fix on its own.
A changed tool catalog needs no extra Plan message. Review keeps the existing
declarations and checks current read-only permissions. If the destination opens
but the task cannot start, TUI and Desktop show the reason there.
In that Plan session, run `/fix-implementation` to send the latest completed
review reply verbatim to the linked Build session as a normal Build turn. Both
commands take no arguments, and you can repeat the fix whenever Build is idle.

When you re-review after a completed fix for the latest review, Plan receives
Build's latest completed reply since that fix verbatim, including a reply from
a later Build turn. The read-only `PostFixReply` directive tells Plan to treat
Build's claims as unverified notes and re-inspect the workspace directly. If
there's no settled non-blank reply, Plan gets a fixed post-fix re-review prompt.
If the fix failed or was cancelled before completion, Plan gets an
incomplete-fix prompt to check for partial edits, not any partial Build output.
Without a new fix for the latest review (for example, after manual edits), a
neutral re-review prompt asks Plan to re-inspect the workspace against the plan
and its previous review.

Each prompt appears only in the session that receives it, collapsed by default.
Select it in the terminal and press `z` or `Enter` to toggle it, or `y` to copy
the complete prompt. In Desktop, click to expand and use **Copy** to copy the
original text.

Fresh implementation uses the saved **Build** selection, not the Plan model. `/new`
clears conversation, Plan state, and active-skill history without an automatic model
request; it does not reset model preferences, even if configuration defaults have
changed. Independently launched sessions use current defaults; `/resume` and
`--continue` restore the chosen transcript's pair. `/model-session` never writes
configuration; `/model` also saves the selected mode's global default.

### Resume from the command line

```sh
zevria --continue
# Short form:
zevria -c
```

Both resume the most recent session in the current workspace. Use `/resume` in
the UI to choose an older one.

## Project guidance and skills

Put shared project instructions in `<workspace>/AGENTS.md`, and personal defaults
in `~/.zevria/AGENTS.md`. Zevria captures them at session opening or resume;
project guidance takes precedence over conflicting global guidance. There is no
ancestor or nested-directory discovery, and edits require opening or resuming a
session to take effect. See [guidance](docs/guidance.md) for platform and file-safety
constraints.

Zevria ships two built-in skills; no installation is needed. Ask in ordinary
language:

- `skill-creator`: “Create a project skill for reviewing migrations.”
- `mcp-setup`: “Add the `notes` MCP server at `https://notes.example.org/mcp`.”

Or invoke `$skill-creator` or `$mcp-setup` in the TUI, or pass the name to
`_zevria/skills/invoke` in ACP. [`mcp-setup`](docs/mcp.md) also guides migration,
access changes, and troubleshooting. Imports are data, not permission to run a
command or helper or contact an endpoint. The skill checks configuration offline
first and reports live discovery separately for authorized, enabled targets. It
is model guidance, not an automatic importer or a security boundary. To adopt
changes in a session already using MCP, use idle `/mcp` → `R`; start or reopen
a session for the first configuration.

**MCP configuration:** Keep optional global `[mcp]` settings (`enabled`,
timeouts, `max_output_bytes`) in `config.toml`. Define servers directly as
top-level `[<name>]` tables in the sibling `mcp.toml` (default
`~/.zevria/mcp.toml`; `/x/mcp.toml` for `ZEVRIA_CONFIG=/x/work.toml`) — move any
old `[mcp.servers.*]` tables there and drop the `mcp.servers.` prefix, checking
conflicts and preserving restrictions. Share server definitions without secrets
in `<workspace>/.zevria/mcp.toml`.
Project servers load automatically, replacing same-name global entries even
when disabled. Toggles write the effective source. Check commands and helpers
before the first prompt in a new checkout; `zevria mcp list` is offline.
See [project MCP settings](docs/mcp.md#share-project-servers).

Installed skills live in `~/.zevria/skills/` (global) or
`<workspace>/.zevria/skills/` (project). Precedence is **project > global >
builtin**. An explicit-only override still shadows the built-in but isn't
advertised for fresh model selection. `/skills` and `zevria skills list` show
candidates; toggles apply to the entire name and require an existing config.
Reloads reject incomplete scans and keep the installed view. A session keeps
its first activated snapshot, so use a new session for an updated pinned skill.
Both built-ins are body-only: `skill_read` requires an active, enabled package pin.
See the [skills guide](docs/skills.md) for layouts, validation, and management.

## Editor integration

An ACP client can launch Zevria without the terminal UI:

```sh
zevria --acp
```

Complete provider configuration first. This serves newline-delimited JSON-RPC on
stdin/stdout; it is an ACP server, not a one-shot prompt CLI. See the
[ACP agent guide](docs/acp-agent.md) for client integration, session handling,
capabilities, and the separate ensemble-worker profile.

## Storage and safety

See the [Privacy Policy](PRIVACY.md) for provider data flows, local retention,
and deletion controls.

Zevria executes tools with the filesystem and process permissions of its user.
**It does not provide an operating-system sandbox.** Plan/Explore restrictions
and delegated workspace ownership are not security isolation. The ACP frontend
does not request client permission before running tools. Use an appropriately
restricted OS account, container, VM, or sandbox for untrusted work.

On Windows, Linux, and macOS, workspace history and generated artifacts live
in `sessions/`, `subsessions/`, `ensemble-sessions/`, `agent-runs/`, `plans/`, and `side-chats/`
directly under `<workspace>/.zevria/`. Continue, resume, and ACP listing do not
look in the old `.zevria/windows/` directory.
Logs default to `~/.zevria/logs/`. Conversations, tool output, and submitted images
can contain sensitive source material; images persist as embedded base64 in
plaintext history. Protect these files, keep credentials out of version control,
and remember that prompts and relevant tool output go to the configured provider.

`zevria clean` **deletes the six directories above without confirmation**,
regardless of which operating system wrote the data.
Stop every session and worker using that workspace and back up any state you want
to keep before cleaning. It preserves `.zevria/windows/`, project skills, and
other unlisted files. It does not erase global logs or provider-held data.
Older releases may have left sensitive data in `.zevria/implementations/`.
Zevria ignores that directory; remove it manually if no longer needed.
A shared layout does not guarantee safe simultaneous access across platforms
or filesystems; the processes must have compatible filesystem locking.

## Development

From the repository root:

```sh
cargo build --workspace --locked
cargo fmt --all -- --check
cargo check --workspace --locked
cargo test --workspace --locked
# macOS native desktop (use -p zevria for the CLI):
cargo run -p zevria-desktop --locked --release -- /absolute/path/to/workspace
```

The main areas of the workspace are:

| Area | Responsibility |
| --- | --- |
| `crates/zevria` | CLI entry point and terminal startup. |
| `crates/desktop` (`zevria-desktop`) | Native GPUI frontend for macOS and x64 Windows; GPUI-free routing/tests and a CLI referral stub on Linux. |
| `crates/host` (`zevria-host`) | Frontend-neutral configuration, session lifecycle, restoration, discovery, and host services. |
| `crates/presentation` | Shared session reducer, lifecycle/Plan state, semantic blocks and command/completion grammar for native frontends. |
| `crates/core`, `crates/session-api` | Session engine and frontend/provider contracts. |
| `crates/provider`, `crates/responses`, `crates/anthropic` | Model routing, transports, and protocol-specific codecs/replay. |
| `crates/acp`, `crates/ensemble` | ACP frontend and multi-agent workflows. |
| `crates/tui`, `crates/tui-input`, `crates/tui-widgets` | Terminal interface, input, rendering, and the terminal theme adapter. |
| `crates/theme` | Ratatui-free semantic sRGB tokens, persisted themes, generation and validation. |
| Other workspace crates | Shared values, instructions, models, workflows, tools, and transcripts. |

The desktop shares the CLI's host, session model and lockfile. GPUI and RaTeX
are enabled only for the native desktop build and are not CLI dependencies.

On **x64 Windows**, use the Rust MSVC toolchain, C++ build tools and a Windows
SDK. From PowerShell, for example:

```powershell
cargo run --locked --release -p zevria-desktop -- 'C:\Projects\My workspace'
```

Launch without a path to choose a workspace, pass `.` to open the current
folder, or use `--continue` to resume its latest session. Git for Windows Bash
and RTK are needed for command tools, not to open the GUI. See the [desktop
setup](docs/desktop.md#build-and-run) and [Fn-free Windows keyboard shortcuts](docs/desktop.md#keyboard-shortcuts).

`python tools/package-windows-desktop.py` builds and smoke-tests an **unsigned
Windows development ZIP**. CI uploads it only as an Actions artifact from an
opt-in manual build. It is not a published release or part of the CLI installer.

See [architecture](docs/architecture.md) for crate boundaries and data flow.
Follow [AGENTS.md](AGENTS.md) when contributing; changes must preserve the
provider's cacheable prompt prefix.

## Further reading

- [Provider configuration and compatibility](docs/responses-compatible.md)
- [ACP-based planning and review](docs/ensemble.md)
- [Running Zevria as an ACP agent](docs/acp-agent.md)
- [Automatic project guidance](docs/guidance.md)
- [Local skills](docs/skills.md)
- [Image input and clipboard behavior](docs/image-input.md)
- [Terminal themes](docs/themes.md)
- [Inspection policy and its limits](docs/instructions/inspection-policy.md)
- [Architecture](docs/architecture.md)

## Friends

[Linux.Do](https://linux.do/) — A new ideal community.
