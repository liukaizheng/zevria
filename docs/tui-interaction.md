# TUI interaction contract

The terminal workspace is a single column. Role headings end after their text.
One horizontal rule fills the existing row between adjacent messages, even
between consecutive Assistant calls. The body begins directly below its heading;
spacing inside a message and before the live Turn summary stays blank. Rules
span the pane insets and are never selected or copied. The two-cell role
gutter stays reserved in all modes.

Select fills the entire width between the pane insets without adding a marker
or moving text. Message scope includes the gaps between its content blocks;
Block scope includes only that block. Both cover indentation, blank lines,
wrapped rows and trailing spaces, never role headings or the scrollbar.
Entering text selection restores local row backgrounds and uses the text
cursor and visual range instead. Selection paint never adds spaces to a copy.

Inline `edit` diffs highlight code by file path, including context lines.
For moves, deleted lines use the old path and added lines use the new one.
Line numbers and `+`/`-` signs keep their green or red ink. Selecting the
block replaces the full-width diff backgrounds without changing token colors
or italic comments. Unknown file types keep plain green, red and muted text.

The open `Message` editor shares the canvas. Its title and right-aligned action
flags flank a single rule. The `›` prompt is inset one cell and the body grows
to six wrapped rows before scrolling internally. With at least 21 terminal rows
and room for the transcript and notices, blank rows separate the transcript,
title, input, hints and status (eight rows total for a one-line draft). Shorter
terminals drop extra gaps first, then the title if necessary to keep the caret
visible. Completion menus end above the entire editor, including its top gap.
Modal actions are local to the active surface; a pending Question keeps
the underlying draft and displays `Waiting for your answer.`. Subtask inspect
panes have no editor. See the [Stitch node-to-frame acceptance record](tui-stitch-acceptance.md).

The terminal frontend is a projection of session/workflow authority, not a source of
implicit approval. UI state and diagnostics never enter provider instructions,
tool registration, model messages, or tool-result content.

## Ownership and capabilities

Resolve a surface once before handling user input. Ignoring an unsupported input
ends dispatch; it does not send the input to an underlying surface. Infrastructure
(resize, focus, clocks, engine events and correlated asynchronous results) is not
user input. Modifier and press/repeat/release policy is normalized before routing.

| Surface | Capture | Ctrl-C | Navigation target | Pane shortcuts |
| --- | --- | --- | --- | --- |
| Composer/completion | Pane-local | Clear its draft/pending paste, then pane cancellation | Editor or completion list | Yes, except completion owns Tab |
| Root transcript/selection | Pane-local | Cancel eligible work and pause queued follow-ups; when idle, clear the queue before quitting on the next Ctrl-C | Transcript | Yes |
| Live worker transcript/selection | Pane-local | Cancel only bound eligible worker input | Transcript | Yes |
| Historical/child transcript | Read-only | No root cancellation or quit | Transcript | Yes |
| Plan review | Pane-local | Hide, without a workflow decision | Reviewed transcript; arrows select choices | Yes |
| Question | Global | Dismiss the whole batch if allowed | Form/editor and option preview | No |
| Model picker | Global | Close an idle picker, withdraw a pending change before application, or decline conversion | List/details/editor | No |
| Session/skill picker | Global | Dismiss only this surface | List/details/editor | No |
| Jobs | Global | Dismiss only this surface; jobs and the root turn keep running | Job list / stdout and stderr tails | No |
| Subtasks | Global | Dismiss only this surface; subtasks and the root turn keep running | Subtask list | No |

Global paint order, from lowest to highest, is skills, sessions, jobs or subtasks,
models, questions, help. Jobs and Subtasks replace each other; other suspended
surfaces retain state. Only the resolved owner can install the cursor.
Text in a dialog belongs to the dialog, never the pane composer.

In the question wizard, ↑/↓ or j/k move `>` without selecting. Enter chooses
a radio answer; Space toggles checkboxes. Enter on Other opens its editor;
for multi-select, accept the custom value, then Enter again to confirm the
selection. Space clears a checked Other without deleting its draft. Use `n`
on an eligible radio choice to edit its note. Printable keys and paste are
text inside editors. Left returns to the previous question (in a text field,
move to the beginning first). Skip omits just that optional answer.

PgUp/PgDn pan the overflowing region without moving focus. If both the list and
Markdown preview overflow, Tab switches the target shown in the border. On a
short terminal the title, question, choices and preview scroll together.

Enter sends a single answer. With multiple questions it advances locally and
then opens Review. Select a question and press Enter to revise it, or select
**Send all** and press Enter to send once. Esc leaves an inline editor or
Review first. Only dismissible requests accept Esc at the question level or
Ctrl+C to dismiss the entire batch. The dialog retains input until the request
closes or the turn ends. Closed is not evidence of a successful tool result.
Expand the read-only tool record for the original questions, answers and notes;
resuming history does not reopen a form.

`Alt+J` opens the Jobs overlay from the composer (including completion), Normal,
or Selection without changing the draft. `/jobs` opens it too, even while the
root is busy or has queued follow-ups. Neither starts a turn or sends text to the
model. **Running** and **Recent** group all active background commands and
up to eight recent records. Group headings are skipped during navigation. Each new completion takes a slot ahead of restored history.
Rows show a status glyph, shell-highlighted command, mode, elapsed time when
known, and status.

Enter inspects the selected job. Its ID appears below the header, and non-empty
stdout/stderr sections show bounded tails with byte counts (for example,
`stdout (last 8 KiB of 1.2 MiB):` or `stdout (1.2 KiB):`). Inspection starts at the
newest output. Panning up pauses following; End or scrolling back down resumes
it. Escape sequences are stripped for display and carriage-return progress
shows its final state. Inspection refreshes while open without consuming the
model's incremental output cursor.

Backspace/Left/`b` returns to the list. `x` terminates a running background job.
In **Block** scope of Selection, use `x` to terminate a live root command or `m`
to move a running foreground command to the background without opening Jobs.
The moved command immediately appears in Jobs and counts toward the root status
bar's `1 job` / `N jobs` count, which includes only running background jobs.
Ineligible controls are omitted from hints. Escape or Ctrl+C dismisses the
overlay without cancelling the turn; `?` opens help. Background rows keep their
`background · job-xxxxxx` badge with colored live status when available.
Background jobs survive turn cancellation but end when the session closes or is
replaced. Reopening the same root restores records, not processes. A `history`
row opens locally without polling or controls. It shows only session fragments
(up to 8 KiB per stream), not a full log. If the session ended before a result
or output was recorded, the detail says so. The model can request these records
with `command_status`; reopening does not send them again. Older records remain
in the conversation but cannot be looked up by job ID after restoration.

After stopping the agent, a local count with `Alt+J` shows which commands
are still running. It clears on the next turn or when none remain. A completion
summary reports failures and exit codes, not inferred test counts. **Status
only** means this notice did not carry streams, not that the model has never
read them. **Agent resumed automatically** marks an accepted automatic turn.
Use Selection copy for the exact notice; Jobs shows current tails instead.

The default per-root background capture budget is 16 MiB across up to 16
running and finished records. If the agent owes a read outside Recent, it can
use `command_status` with the ID in a capacity error before retrying. No need
to dismiss results or clear logs.

`Alt+S` opens the Subtasks list from the composer (including completion), Normal,
or Selection without changing the draft. `/subtasks` opens it from the root
composer even during a turn, without submitting or queueing work. The list shows
live status, workspace, and whether a subtask was restored from history. `▸`
marks the subtask already visible. Move with ↑/↓ or `k`/`j`, and press Enter to
close the list and inspect the highlighted subtask. Press `Ctrl+O` to return to
the conversation. Escape or Ctrl+C closes the list without switching panes; `?`
opens its help. The root status bar shows the active subtask count next to jobs
when space permits. ACP worker panes still use their existing navigation.

Editing, work submission, control eligibility, transcript rewriting, management,
and navigation are independent capabilities. Root and live-worker drafts remain
editable during work. Historical/frozen panes cannot compose. Engine work admission
locks before acknowledgement; root prompt-like follow-ups can instead enter a local
queue. A hidden Ready Plan admits only direct, exact-version message or `$skill`
revision feedback from an idle root composer; queueing and other work stay blocked.

In an idle Side Chat, select one of your submitted questions with `v`, or
enter block selection within it, and press `Ctrl+E`. This recalls the entire
question, including images and file quotes. The first question is eligible;
inherited context, the excerpt, responses and pending previews are not.
`Esc` restores the previous draft. Submit the revision as usual: leading `/`
and `$` are literal, and the terminal does not queue Side Chat messages.
Only acceptance replaces the question and the following turns in this branch.
Rejection or cancellation before acceptance leaves the edited draft available
for another try. A busy parent or sibling does not prevent editing.

## Pane chrome

The top row identifies the visible pane. The root shows the workspace path and
Git branch; child panes show their kind, title, and available scope and lifecycle
metadata. `inspect` means the pane cannot compose, as with subtasks and frozen
ACP workers. Side Chat is `read-only` for tools but still accepts input. ACP
workers can also show their own tool safety mode, proposal revision, and baseline.
Returning to the root restores the workspace header in the same row. The header
is hidden below six rows; its rule appears above 20 rows.

Every pane has a dedicated hints row above the footer when the terminal is taller
than 16 rows, except while the Plan dialog shows its own choices and controls.
The row fits whole bindings separated by three spaces. `? help` sits at the
right inset where bound; text entry never advertises it. Modal hints keep their
own separators and key styling.
Modal overlays stay within the body so the header, rule, hints, and status rows
remain visible.

The footer shares the canvas background. Inside the pane insets, the role and
state (or a headline) sit on the left, followed by any warning detail, the model
and its settings, then nonzero work counts. Related items use ` · `; groups use
two spaces, widening to six before the model if all visible data still fits.
Telemetry ends at the right inset, with spare space between the two zones. The footer appears from five rows in
interactive panes and four in inspect panes.

The full headline takes precedence over metadata. Its accented `●` appears
only if there is room after the content is fitted. The model can drop its
provider prefix or shorten its name, but shown reasoning and an explicit tier
stay attached to the model. Whole work counts fit in jobs, subtasks, then Side
Chats order. A context warning takes priority over model settings, which in
turn take priority over ordinary context when they can't both fit.

Native panes show projected input against the model's context window (falling
back to the input admission limit only if the window is zero) as `Ctx used/limit
(N.N%)`, degrading to `Ctx N.N%` on narrow rows, without an inline `~` marker.
An incomplete estimate says `Ctx known N` and adds unmeasured-media details only
when there is room. The last response's `Cache N.N% (cached/input)` (degrading
to `Cache N.N%`) comes before the context label only when full context fits or
no context snapshot exists. ACP panes show reported `Ctx used/size (N.N%)`
(degrading to `Ctx N.N%`) instead of native telemetry. A complete context label
uses the warning color only when raw usage is strictly above 80% of the
displayed limit. Zero limits omit the percentage and never warn, and incomplete
estimates don't warn.

## Transactions and activation

Submission binds an immutable draft and monotonic content generation to its
operation/target. Acceptance cannot clear a newer draft, even if edit/undo returns
to identical text. Rejection restores only into the untouched replacement slot;
otherwise both drafts are retained for explicit recovery. The UI advertises a
saved rejected draft; with an empty composer in Normal mode, `r` restores it.
Recovery takes precedence over the fresh-Plan `r` retry alias, while Enter remains
the explicit fresh-handoff retry. A `z` prefix cannot activate recovery accidentally.
Cursor position is not
an acknowledgement identity. Clipboard delivery additionally checks origin,
request, generation and cursor; cancellation does not release an executing native
clipboard operation's permit.

In completion, unmodified Enter accepts the highlighted row and immediately
submits it only if the accepted entry is a built-in and the completed **whole
draft** classifies as a parameterless built-in. This applies to root and live-worker commands, including `/implement`,
`/confirm`, and irreversible `/abandon`, under their existing eligibility checks.
Tab and Ctrl-I only complete text. `/orchestrate`, `/ensemble-plan`, `/ensemble-review`, and
`$skill` entries and workspace file references remain completion-only on Enter,
even with an existing prompt
suffix. Nonblank control suffixes and attached images remain intact without
automatic submission. Enter with no matching row is inert; outside completion,
Insert-mode Enter inserts a newline. Only press events activate, not repeats or
releases; selecting or highlighting a row never runs it.

Ctrl-Enter classifies the actual draft without accepting the highlighted row and
submits an eligible work item or control, or queues a root follow-up while turn
work is pending/running. Invalid classification retains the complete draft and
shows a notice, including during queueable busy work. Valid nonqueueable controls
and ensembles remain silently inert while busy. Enter activation uses the same
submission path; recall, read-only, pending clipboard/control, exact
Plan-version/worker-revision and acknowledgement protections are unchanged. Root and worker command namespaces
are disjoint. Leading space escapes command classification; worker `//` escapes
a literal leading slash.

Successful prompt dispatch or enqueue returns the pane to **Normal** input mode
immediately, without waiting for engine acknowledgement. Direct submission and
enqueue do not change the selected Build or Plan mode; explicitly sending a
mode-labelled queued item uses that item's captured mode. This includes ordinary and image-only prompts, skills,
ensembles, recalled-prompt replacements, and live-worker feedback. The composer
cursor is hidden and navigation keys act on the transcript. Press `i` to resume
editing, including while work runs, subject to existing locks. Later
acknowledgements, failures, and completion events do not override that chosen
focus. Empty, invalid, or blocked attempts retain their focus and complete draft;
management and control slash commands keep their existing focus behavior. Root
drafts stage at direct dispatch; queued drafts snapshot at enqueue and stage
independently of the live composer when later dispatched. Worker drafts clear
only on a matching acknowledgement and only if unchanged.

`Alt+M` opens the session-only model picker from noncapturing composer,
completion, transcript and selection surfaces. It is resolved at workspace level
only after capturing-owner routing; help, forms and existing overlays keep their
keys. Press-only activation never types/submits a slash command, cycles a model,
or touches the draft/cursor, attachments, undo, folds, scroll or queued prompts.
Repeated activation revisits the same pending change, rather than starting a new
one. Admission is the same as `/model-session`: an idle writable root or an
accepted ordinary Build/Plan turn. Recall/edit, pending submission, unanswered
questions, maintenance and hidden Ready Plan guards still apply. Child panes
cannot retarget roots.
The captured current mode alone changes. `/model` uses the same picker but saves
the global default too. The picker starts on the active model and shows models,
thinking effort, and service tier together. Move between models with `j`/`k` or
`↓`/`↑`; `g`/`G`, `PgUp`/`PgDn`, and `Ctrl+U`/`Ctrl+D` jump through the list.
Use `h`/`l` or `←`/`→` to cycle effort, and `H`/`L` or `Shift+←`/`Shift+→`
to cycle tier. Both settings wrap and keep their drafts as you browse. `*`
marks the active model and settings. A model with configured tiers includes
`unset (omit)`, followed by those tiers in order.

Type `/` to filter. Enter or Escape leaves the filter input without applying or
clearing the query. Then Enter applies the staged model, effort, and tier; a
filter with no matches cannot be applied. Only a required context conversion
opens a separate confirmation. Applying during a turn hides the picker and shows
**Current** and **Next turn (pending)** in status. A finishes the whole turn
before the queued follow-ups use B. `Alt+M` reopens the picker; Escape hides it,
and `Ctrl+C` explicitly withdraws the registration (before application) or
declines conversion. A declined conversion or failed change leaves the queue
paused. Retry or choose another model, or press `u` in the picker to explicitly
continue with the current model. That does not unpause any unrelated queue
hold. `?` shows the available bindings. The status bar emphasizes the active tier only when explicitly set. When space is
limited, it drops the provider prefix, then shortens the model name to keep
thinking effort and the tier together. If even the short name and settings
can't fit, the model label is omitted.
Same-profile effort and tier changes preserve all history and telemetry
without counting, compaction or a synthetic waiting-for-model row. Ordinary next
turn capacity admission still runs.

`/build` and `/plan` are mode controls; Shift-Tab toggles only those modes.
`/orchestrate <prompt>` is a one-request Build modifier, not a mode command or
skill. It strips only its own prefix and never reparses the remainder as a
command or skill. It accepts ordered text/images, including image-only arguments;
a bare command retains the draft. Fresh direct submissions in Plan are rejected
locally without clearing the draft. Queued follow-ups keep their captured mode;
the engine validates that mode at dispatch and a rejection recovers the draft.
Worker/capability/concurrency rejection also retains or recovers the complete
draft through normal admission handling. The command neither selects Build nor
approves/revises a pending Plan.

History and recall derive the `/orchestrate ` prefix from typed request metadata,
not model-visible prompt text. Replacing that recalled prompt while keeping the
prefix creates a fresh orchestration obligation; removing it creates a Standard
request. Literal Standard prompts beginning with `/` or `$` are displayed/recalled
with a leading-space escape so recall cannot accidentally activate a command or
skill. Request activation/correction directives themselves are hidden, noneditable
engine records, not extra user prompts.

Plan review defaults to **Revise**. Arrows clamp; numbers and `n` only select.
Enter explicitly activates the selected eligible action against its exact version.
Esc/Ctrl-C hide initial or recovery review without deciding. `p` reopens Ready or
retained review. Repeated snapshots preserve local dismissal/choice; a new version
can open a new review. With Ready review hidden and the root idle, **Insert
Ctrl-Enter** sends ordinary feedback or `$skill` as an exact-version Plan revision;
the hint reads **revise plan**. Admission failure keeps Ready and review hidden and
restores the draft. Other work (queue dispatch, compaction, ensembles, edits and
mode/model management) stays blocked while Ready; `/orchestrate` and ensemble
sends explain the block and retain the draft. Hiding an already-dispatched decision
does not retract it. Recovery Revise returns to the existing revision flow. Publication, prose,
protocol completion, passive highlighting, text-only completion and dismissal
are never confirmation or implementation authority. Explicit keyboard activation
of an eligible choice or parameterless command is a user action, not implicit
approval from those passive events.

Insert Ctrl-Y is always redo, including completion and an empty redo stack.
Worker `c`/Ctrl-Y confirmation shortcuts require Normal focus, an empty draft,
and an eligible exact proposal revision. Ineligible confirmation is not advertised
as an executable shortcut. A Normal-mode composer is not labeled locked merely
because it lacks editing focus. Pending durable transcript edits do retain a
stronger draft/paste/undo lock until acceptance or rejection.

## Background-job completion handoff

Finished jobs reach the model automatically before its next eligible request,
without polling. A **Background jobs finished** notice shows one glyph, status,
duration, and command per job. **Also running at the time:** lists jobs that were
running when the notice arrived, with their recorded duration when available.
The rows omit stream output, but copying the notice returns the exact model-visible
text. Use Jobs to inspect bounded output tails. Notice rows cannot be edited or recalled.

If the agent has already finished responding, the engine can advertise an idle
continuation. The TUI dispatches it only after **EngineIdle**, with the advertised
mode still selected, no Ready Plan/review or transcript edit open, no draft
awaiting acceptance, an **empty root composer**, and an **empty follow-up queue**.
Even whitespace or an in-progress paste holds it. Queued user follow-ups run
first; drafts are never accepted, cleared, or restored by a continuation. Results
instead arrive passively with newer user work. A stale continuation is quietly
rejected and does not pause the queue. A genuine continuation failure still
pauses any queue the user populated meanwhile.

Continuations use the normal selected Build/Plan policy as a new Standard
request, not `/orchestrate`, and cannot approve or change a Plan workflow. The
default cap is three automatic turns between user requests, configurable with
`command.max_automatic_continuations` (0 disables them). **Ctrl-C** cancels an
active continuation just like any root turn, pauses an existing follow-up queue,
and prevents jobs from that or older work from reviving it again. Background
processes themselves still survive Ctrl-C; their statuses arrive passively with
the next user request and unread output remains available through `command_status`.
Session replacement/shutdown terminates jobs; resume never restores processes.
ACP clients receive passive notices only and never dispatch automatic turns.

## Queued follow-ups

The root TUI owns a memory-only, pane-local FIFO queue of at most **20** follow-ups.
During pending or running non-management turn work, Insert **Ctrl-Enter** queues
ordinary prompts (including image-only prompts), `/orchestrate <prompt>`, and
`$skill [args]`. Queueing snapshots the complete draft, including images, cursor
and undo history, clears the composer, returns to Normal and jumps to the bottom.
The selected mode is captured with each item. Unknown commands/skills, missing
orchestration prompts, and images attached to controls show a notice and keep the
draft. A full queue also keeps the draft. Built-ins, ensembles and recalled
transcript replacements are not queued; valid busy attempts keep today's inert
behavior and retain draft/focus. Live Plan-worker feedback admission is unchanged.

Automatic dispatch admits one head item as an ordinary engine turn, only when the
root is idle, no Ready Plan/review or transcript edit is blocking, no draft is
awaiting acceptance, and the engine's post-turn **EngineIdle** barrier has arrived.
This barrier follows all lifecycle events, including Plan Ready publication after
TurnCompleted. New submissions also queue behind a running queue in this short
idle window. The root queue drains even while another pane is visible. Dispatch
never changes a newer composer draft, focus or scroll position.

A nonempty queue **pauses until resumed** when Ctrl-C requests root cancellation,
a root operation fails or is rejected, a new Ready Plan is published, or its
head's captured mode differs from the selected mode. Cancellation pauses at request
time: if the queue was empty then, items queued afterward can still run after
cancellation settles. Cancelled, Completed and Recovered events do not themselves
pause a queue. Adding more items, changing mode, compaction, transcript edits and
Plan decisions do not resume it, even after choosing Revise.

Only explicit actions that start work now resume the queue:

- With an empty prompt and an idle root, **Normal Enter** (unless a fresh-handoff
  retry is pending) or **Insert Ctrl-Enter** sends the head immediately. This works
  for both paused queues and running queues waiting for a missing barrier. It
  clears the pause and uses the displayed captured mode even if it differs from
  the current selection; this explicit consent can change the persisted mode.
- While idle and paused, a direct prompt, `/orchestrate`, `$skill` or ensemble send
  runs ahead of the paused items and resumes the queue after that work settles.
  Ordinary feedback or `$skill` sent as a revision of a hidden Ready Plan also
  resumes the queue, like any direct prompt; queued work itself stays blocked
  until the plan is no longer Ready.

In Normal mode, **e** moves the newest queued item back into an editable, empty
composer in Insert mode, restoring the exact draft. It is unavailable during
recall or outside the root. Remaining items keep FIFO order. Root transcript
**Ctrl-C** while idle clears all queued items with a notice rather than quitting;
the next Ctrl-C quits. A focused nonempty composer still clears its draft first.
While busy, Ctrl-C still cancels eligible work and pauses a nonempty queue.

To prevent silent loss, `/new`, `/resume`, `/implement`, the fresh-handoff
Plan choice and its retry are refused while any items remain queued.
A queued item rejected, failed or cancelled before acceptance uses ordinary staged
recovery: restore only into an untouched empty composer, otherwise retain it for
Normal `r`. Acceptance never discards a newer draft. Restore/session replacement
resets this transient queue; it is not saved across restarts or crashes.

A roleless, render-only tail after running/network status shows up to five
`○ Build/Plan · preview` rows, a `+N more queued` count and, when paused,
`Queue paused · reason`. Previews are sanitized, collapsed to one line and
width-truncated; composer flags show `N queued` and `paused`. These rows also
remain visible in idle panes with a queue, but never enter history, selection,
copying, folding or turn-start targets. Contextual hints advertise `queue`,
`send queued`, `e edit queued` and `clear queue` only when eligible.

## Inspecting file quotes

`Ctrl+P`, then `Tab` opens **Draft quotes**. Use the arrows to choose a
snapshot, `Enter` to expand or collapse it, `Page Up`/`Page Down` to read it,
`Delete` to remove it, and `Esc` to return. Select a sent user message and
press `Ctrl+P` to inspect its saved quotes without modifying them. Recall
restores the quoted text, even if the file no longer exists. Removing all the
quotes and resending sends no excerpts. Add text or an image before sending a
quote-only draft; `Ctrl+Enter` will not send a queued item instead.

**Helix compatibility gate:** `Ctrl+P` and `/open [path[:line]]` do not start
an editor on unverified builds. On macOS, Helix 25.07.1 (285a7440) allowed
`:set-option shell` to redirect a live binding. Changing directory and using
`:config-reload` also merged local shell options. In an isolated PTY test,
the original handler denied a fixed `:quit-all %sh{ZEVRIA_V1_CHECK}` request.
After a runtime shell change, a replacement handler received the same request
and returned `--`. Helix exited normally without a capture receipt. Keeping
the command text constant therefore does not authenticate a successful quote.

This blocks release of combined Desktop and Helix capture. Both the data path
and the quit decision need a transport that runtime changes cannot redirect.
Zevria leaves the terminal, user configuration and buffers untouched. There is no enabled
`helix_command` override or shell fallback. The proposed primary-range
`Space Z` (append) and `Space z` (append and request normal quit, respecting
dirty buffers) bindings are not installed. Use [Desktop](desktop.md) to add
new snapshots. The picker notice is local; no command or quote is sent.

## Workspace file references

`@` opens **Files** in editable Insert-mode root and live Plan-worker composers,
including while work runs. It activates at the start of the draft or after
whitespace, across multiline prompts and within `$skill` or `/ensemble-plan`
arguments. Multiple references are independent. Email addresses (`a@example.com`)
and escaped sigils (`\@literal`) do not activate. Historical/frozen panes and
global dialogs retain their existing ownership rules; this adds no new command
namespace or work-submission capability.

Search matches the decoded prefix before the caret, while acceptance replaces the
**entire active reference token**, including an existing filename suffix. Full
workspace-relative paths distinguish duplicate basenames. Matching is deterministic
and case-insensitive: exact basename, basename prefix, path substring, then fuzzy
subsequence windows, preferring tighter matches and finally relative-path order.
An empty query uses stable path order rather than recent-use history.

Generated references use `/` separators on Windows, Linux, and macOS, from
discovery through ranking and insertion (for example, `src/main.rs`). The
workspace header uses the same slash-based presentation (`C:/work/zevria` or
`~/work/zevria`) with component-aware home abbreviation. These are display/text
boundaries only: workspace identity and filesystem operations retain native
paths. Literal backslashes in Unix filenames are preserved and remain part of
the basename, not directory separators.

References are ordinary prompt text: `@src/main.rs`, or `@"docs/my file.md"` when
whitespace, quotes, or backslashes require quoting. Inside a quoted reference,
`\"` encodes `"` and `\\` encodes `\`; decoding reverses the escaping. While
editing a query, backslash escapes the next character (including whitespace).
Acceptance adds a space or reuses following whitespace, retains text outside the
active token, preserves registered image occurrences, and is one atomic undo/redo
step with caret restoration. A query range never crosses an image attachment.

Up/Down, PageUp/PageDown, and Home/End navigate the clamped completion list.
Enter, Tab, and Ctrl-I **only insert** a file reference; they do not submit or run
a control. With no selectable file they are inert. Ctrl-Enter submits the actual
draft under existing eligibility checks, not the highlighted file. Unresolved or
manually typed references stay literal. Esc dismisses Files without deleting text,
including during recall; a later query/caret change may reopen it. Slash/skill
activation and cancellation keep their existing behavior.

Discovery uses the startup workspace passed to `SessionViews`, not an inferred
Git root or a later process working directory. A single lazy background worker
per UI session owns traversal and matching, sharing its index between eligible
panes and coalescing the latest request. It respects `.ignore`, `.gitignore`,
applicable parent rules, Git excludes, and configured global Git ignores; Git is
not required. Non-ignored dotfiles, hidden configuration directories, and binary
files are included. `.git` metadata and directory references are excluded.
Directory symlinks are never followed; file symlinks are offered only if their
canonical targets are regular files inside the workspace. Non-UTF-8 and
control-character paths, broken links, and outside-root links are omitted.

Index limits are **100,000 files**, **32 MiB of stored path data**, **200,000 yielded
traversal entries**, and **depth 64**, with at most **50 returned matches**. Diagnostic
storage is bounded counters, not an accumulating list of filesystem errors.
Loading/refreshing, no-match, unavailable, and partial-index states are distinct;
partial status remains visible below a short list. Reaching a traversal/depth
boundary is conservatively reported as partial even if nothing further exists.
Reopening refreshes the index; cached suggestions may remain available during
refresh and a still-present selected path retains its highlight. There are no
filesystem watchers. Paths and ignore rules can change between refreshes.

Requests/results are correlated by service lifetime, stable pane identity, popup
activation/request ID, composer generation, caret, and query range. Esc, draft
changes/restoration/submission, pane retirement, and ownership transitions retire
obsolete responses. Late results never reopen a popup, modify another pane, or
steal focus. Rendering paints prepared suggestions only; it never walks or matches
the workspace. Teardown cancels cooperatively without blocking the event loop on
an OS filesystem call that might not return immediately.

**No file contents are attached, snapshotted, or automatically read.** There is no
line-range syntax, directory completion, external-path completion, new ACP content
type, or transcript format. Discovery data, suggestions, and diagnostics remain
transient UI state outside `ComposerDraft` and edit history. Installing results
does not change clipboard/submission acknowledgement identity. Only accepted or
manually typed reference text enters the existing `UserPrompt`; provider
instructions and their cacheable prefix remain unchanged.

## Geometry and event acceptance

PageUp/PageDown use `max(1, measured visible rows)` of the declared viewport.
Normal/Select page the transcript; editors page editing rows; completion/pickers
page lists; details page content. Plan review pages the reviewed transcript.
Home/End belong to the same target. Lists clamp. Resize/activation invalidate
measurement, not reusable content; repeated navigation before redraw uses the
last valid allocation, or the one-row fallback after invalidation. Model reasoning
choices and skill selections are revealed in their measured viewports. Skill detail
paging pans details without moving a hidden selection; filter text is revealed
within its dialog. FrameLayout alone allocates the application frame.

Normal-mode `[` / `]` navigate to the nearest turn start strictly above / below
its logical viewport top. From mid-turn, `[` returns to that turn's beginning
before reaching the preceding turn. Exact-boundary presses skip the current start;
there is no wraparound, and a missing destination preserves both position and
follow intent. These are Normal-only catalog bindings, advertised in Navigation
help but not the compact footer. Brackets remain literal editor text; Select-mode
Ctrl+U/Ctrl+D retain their existing user-message traversal and scope semantics.

Destinations are displayed prompt boundaries: native `NativeHeader::Prompt`
entries (ordinary, request and skill prompts, approved Plan handoffs, and numbered
ensemble commands), or grouped user blocks in headerless/ACP entries, including
images and non-editable prompts. Assistant content, tools/results, Plan artifacts,
workflow metadata, diagnostics, errors, compaction dividers and worker-status rows
are not turn starts. Selection body ranges and rendered label text are not boundary
sources. Layout resolves entry extents and block decoration geometry, excludes
leading separators and hidden zero-height targets, and merges stops sharing one
folded start. Navigation preserves folds rather than expanding them.

During compaction the activity indicator keeps the operation clock and, when
space permits, explains why compaction is running. The **Context compacted** row
marks an installed checkpoint, not a new turn. It fits on one line: wide panes
show the method and trigger, narrower panes show Auto or Manual, and the
smallest panes keep just the result. It remains visible across turn folds and
is not a selection or copy target. Failure and cancellation are notices, not
checkpoints. A subsequent message rejection does not undo an installed boundary.

Successful turn jumps remain Normal, leave draft/cursor/selection untouched, detach
bottom-follow, and align the destination header with the **first conversation
content row**, not the status/header area. A conversation-local trailing blank
extent permits this even for a short final turn or a transcript shorter than the
pane. Real content rows remain separate for painting, bottom-follow and downward
re-pin; shared Viewport clamping is unchanged for all other surfaces. Ordinary
scrolling/Home/End retire explicit alignment; `G`/End restores ordinary follow.

Explicit alignment retains semantic identity across resize, folding, diagnostics
and streaming changes, and takes precedence over older body scroll anchors.
Invalid geometry defers resolution until a usable render; multiple jumps remain
ordered, while later explicit navigation cancels stale pending jumps. Block targets
follow presentation identity; special entry targets are scoped to the projection
epoch. Tail edits, restore/replacement and pane retirement retire invalid targets
and pending intent rather than reusing positional targets in a new projection.

Metadata requires an exact active turn, stream/progress requires Running phase,
management requires an exact pending request, and late child/review updates need
explicit stable-identity fences. Acceptance is pure and precedes tail/retry/content
mutation. Hosted metadata has its own tail policy and does not erase streams.

## Projection, restore and boundaries

Logical messages, stable presentation identities, provider call IDs, transcript
edit ordinals and authoritative workflow versions are distinct. A shared
projection-local allocator supplies native, ACP, hosted and child block IDs, without
bit-packed namespaces; whole replacements receive a new projection epoch. Selection and
folding retain message boundaries. Presentation-looking Plan content is not an
authoritative artifact. Unknown outcomes are not success, and lifecycle is not
outcome. Cancelled/interrupted is warning; abandoned/dismissed is muted.

Restore replaces a projection and installs authoritative workflow, mode, model,
reasoning and persistence settings. It resets operations, requests, clipboard
delivery, tails, edit/recall/chords and geometry. Restore must not replay live
commands, starts or clocks. ACP replay keeps transactional staging/commit/rollback.

## Implementation status and remaining migration

The interaction changes above are implemented and have regression coverage. The
approved architectural plan is **not yet complete**:

- Global overlays now use one controller and an immutable owner/layer snapshot;
  model management has explicit phases. A comprehensive resolved action/capability
  snapshot, consumed/ignored disposition type and fully generated help remain open.
- The binding catalog covers shared navigation/completion and draft recovery, but
  other pane/dialog controls and some hints still use local definitions. These must
  migrate together, rather than merely relocating handwritten help.
- Block allocation and replacement epochs are unified. Six `HistoryEntry` categories,
  positional special-item/message folds, and positional span endpoints still need
  the unified logical timeline and stable-entry/ordered-span migration.
- Worker review/completion evidence shares live/restore reduction and authority
  rules. Native/ACP/hosted adapters are not yet all expressed as one projection-update
  reducer. Transactional ACP replay remains intact.
- Root submission slots protect newer drafts but still correlate through the existing
  session pending/active lifecycle; the proposed complete typed operation/request/
  target transaction token remains to be introduced.
- Block preparation now lives in `layout/prepare`; layout no longer imports painting.
  Remaining protocol-specific preparation and shared header/notice treatment still
  need consolidation. The module ownership map below is the target, not a claim that
  every migration is finished.

## Responsibility migration map

| Owner | Responsibility / former location |
| --- | --- |
| `runtime` | Terminal loop, channels, clipboard service, typed effect execution |
| `workspace` | SessionViews, panes, global overlays, pane/event routing from runtime |
| `input` | Normalization, resolved surface policy, actions, capabilities and hints |
| `app` | Pane façade plus session/workflow/draft/review/edit/conversation/fold/view state |
| `presentation` | Semantic content, provenance, identities, tool/status descriptors |
| `projection` | Native/ACP/persisted adapters and shared presentation updates |
| `layout` | Preparation, row measurement, cache fingerprints and selection geometry |
| `render` | Paint prepared content and chrome; no protocol parsing or input policy |
| `tui-input` | Reusable editor, classifier/completion and question form |
| `tui-widgets` | Text, semantic styling, viewport and painting primitives |

Required flows: input → owner/action → transition → typed effect → runtime;
engine/persistence → adapter → projection → semantic content; immutable UI state
→ measured layout → paint → owner cursor. No layout-to-paint dependency.

## Characterization and validation

Worker acknowledgement/freeze tests, native/ACP hosted revision tests,
FrameLayout/tiny-terminal tests, dialog ownership/navigation tests, projection
identity tests and provider wire fixtures provide characterization evidence. Old assertions for busy locks, completion execution,
implicit Plan Revise, wrapping choices and global cancellation are intentionally
superseded by this contract. Provider fixtures must not be regenerated to conceal
wire changes. Provider-facing result text is checked separately from display-only
diagnostics, including a sentinel that must never enter model history. Live/restored
worker baseline fallback and revocation have parity regressions.

See the implementation report for checks actually executed. Real-terminal enhanced
keyboard/legacy Tab–Ctrl-I behavior, native clipboard access, manual light/dark and
narrow/short-terminal checks, and dedicated performance measurements remain
unperformed; automated render tests are not substitutes for those checks.
