# Zevria Desktop

Native GPUI Kit frontend for Zevria, running the **same host and engine in-process**
as the CLI. It is not a webview, terminal emulator, app-server client or second
implementation of provider/tool behavior. The package and binary are
`zevria-desktop`, in `crates/desktop`, with the workspace's dependency versions
and single root `Cargo.lock`.

The source was imported from the sibling desktop's sole commit,
`a322e14b3a2805e458168a70b9b78113afd0ab7c`, without merging unrelated history.
The sibling checkout is not needed to build or run the workspace.

## Build and run

The native GUI builds on **macOS** and **x64 Windows (MSVC)**. Linux builds the
GPUI-free session model and a stub that directs you to the `zevria` CLI. A
configured provider is needed for real sessions, not for automated tests.

### Windows x64

Install a Rust toolchain with the `x86_64-pc-windows-msvc` target, the Microsoft
C++ build tools and a Windows SDK. From the repository root (PowerShell):

```powershell
cargo build --locked --release -p zevria-desktop --bin zevria-desktop --target x86_64-pc-windows-msvc
.\target\x86_64-pc-windows-msvc\release\zevria-desktop.exe 'C:\Projects\My workspace 雪'
.\target\x86_64-pc-windows-msvc\release\zevria-desktop.exe .
.\target\x86_64-pc-windows-msvc\release\zevria-desktop.exe --continue
cargo run --locked --release -p zevria-desktop -- --help
```

Double-click `zevria-desktop.exe` or run it with no arguments to choose a
workspace. The extraction directory is **not** opened as a workspace. Pass a
path (including `.`) to open it directly. With `--continue` and no path, Zevria
looks for the latest session in the current directory. The app opens without an
extra console window. Its File, Session and View menus are inside the window.

[Git for Windows Bash and native RTK](windows.md) are prerequisites for **command
tools**, not for opening the GUI. Command-based credentials still need their
commands available in the launch environment.

### macOS

Install Xcode Command Line Tools and a Rust toolchain that can build the locked
workspace. From the repository root:

```sh
cargo run --locked --release -p zevria-desktop -- /absolute/path/to/workspace
cargo run --locked --release -p zevria-desktop -- /absolute/path/to/workspace --continue
```

Omitting `WORKSPACE` on macOS uses the current directory, except at a filesystem
root. No `.app` bundle is supplied. Launch from a terminal when command-based
credentials need its PATH.

### Arguments and configuration

Usage is `zevria-desktop [WORKSPACE] [--continue|-c]`. Use `--` before a workspace
whose name begins with `-`. `--help`/`-h` works everywhere. Select `-p zevria` for
the CLI or `-p zevria-desktop` for the desktop when building from source.

On first run, the desktop shows the shared Zevria config skeleton and setup
instructions. Use **Show config in File Explorer** on Windows or **Show config
in Finder** on macOS, fill in the generated files, then **Try again**. Config
and logs use the same home resolution as the CLI (`HOME` or, on Windows,
`USERPROFILE` by default). The default config is `~/.zevria/config.toml` and the
desktop log is `~/.zevria/logs/zevria-desktop.log`, unless overridden. The
configuration schema, provider setup, policies and transcript formats are shared
with the CLI. The old `zevria-app.log` is left alone.

### Workspace state

Desktop shares the CLI's `<workspace>/.zevria/` layout on Windows and macOS,
with `sessions/`, `subsessions/`, `plans/`, `agent-runs/`, `ensemble-sessions/`,
and `side-chats/` directly beneath it. Continue and resume do not look under the legacy
`.zevria/windows/` location. To reuse state there, follow the
[optional offline transfer](windows.md#optional-offline-transfer-of-legacy-windows-state).
The CLI's [`zevria clean`](architecture.md#offline-workspace-cleanup) purges the
six unified directories without removing the legacy subtree or project skills.
Stop all sessions and workers and back up any state you want to keep before
running it. Old `.zevria/implementations/` data may be sensitive and must be
removed manually. The Plan transcript reserves a Build ID: retry `/implement`
only before Build publishes its handoff. Otherwise resume the linked Build.

### Unsigned Windows development ZIP

With Python 3.12 and Git available, run `python tools/package-windows-desktop.py`
on Windows. It builds the same locked release-profile x64 MSVC executable,
packages only `zevria-desktop.exe`, then extracts it and verifies the x64 GUI
header and captured CLI probes with an isolated home. The ZIP is written to
`target/desktop-dev/zevria-desktop-dev-x86_64-pc-windows-msvc-<commit SHA>.zip`.
Local builds can include uncommitted changes; the SHA identifies the checkout.

For a CI build, manually dispatch **Cross-platform checks** with `desktop_dev_zip`
enabled. This runs only the Windows build/package job and uploads the ZIP to that
run's **Artifacts** section. Pushes and pull requests run tests and do not produce
a Desktop ZIP. The ZIP is **unsigned and for development testing only**: no
installer, published release or CLI distribution changes.

## Design language

### One working thread, three voices

The transcript, live activity strip, composer and question dock share a centered
**800 px** column with a 16 px inset on narrow panes. Text is left-aligned. A
prompt sits on a borderless panel sized to its content, wraps at the column edge,
and gains a focus-colored border only while being edited. Below it, a **20 px
rail** ties thinking, work and answers together in display order. Side Chat uses
the same rail. The thin line is solid except through thoughts, where it is
dashed. Nodes sit 16 px from the top of the row, in line with a 32 px disclosure
header.
Thoughts have hollow nodes; tools, web activity and subtasks have solid nodes.
Running steps have static mode-colored dots, even when several are active.
Failures and warnings use feedback colors. Notices and ensemble statuses align
their first line with the node.
The line starts at the first node and ends at the last, with no line for a
single node. A new turn or a **Context compacted** boundary breaks the connection.

Expand a boundary with a click, Enter or Space to see whether compaction was
manual, automatic before a turn, or automatic during a turn, and whether it used
a model summary or provider-native compaction. This is a change in what the
model sees, not a deletion of earlier messages. The summary itself stays out of
the timeline. A failed or cancelled operation does not create a boundary. A
successful checkpoint may still be followed by **Message not sent** if the new
request cannot be accepted.

- **Pencil:** upright serif thinking in theme-derived pencil ink. A folded note
  shows a single plain-text preview. An expanded note stays indented below
  **Thinking** or **Thought**.
- **Carbon:** monospace commands, paths, code, literal output and diffs. A tool
  step is a row, not a card, with a hover fill and an 8 px-radius detail well
  when expanded. Input comes before output and the native diff. Output opens
  at 16 lines; **Show all N lines** expands in place. Adjacent hosted web
  actions share a row that expands to each action in provider order.
- **Ink:** the system UI family for prompts and answers, with headings in
  `content.heading`. Plan documents use upright serif. Markdown tables use
  hairline outer and cell borders with panel-tinted secondary-ink headers. Code
  blocks keep a 32 px header for the language and Copy action; an unlabeled
  block displays a muted **text** label.

Build mint and Plan blue mark mode controls and Send. Status icons and labels
convey state alongside color. Tool labels stay in secondary ink; shell syntax,
not the label, carries color. Background tags appear only for commands started
in or moved to the background, not for live foreground snapshots.

The serif and mono families are Charter and Menlo on macOS, Georgia and
Consolas on Windows. Sans, serif and mono share the window's CJK fallback order,
including in Kit overlays: Microsoft YaHei UI, Microsoft JhengHei UI, Yu Gothic
UI and Malgun Gothic on Windows; PingFang SC, Hiragino Sans and Apple SD Gothic
Neo on macOS. Kit can still use system fallback when a family isn't installed.
Desktop typography uses `Type { size, leading }` in `ui/style.rs` (in pixels):

| Role | Size/leading | Use |
| --- | --- | --- |
| `CHROME` | 14/20 | Title and sidebar text, composer, question and confirmation body |
| `DISPLAY` | 24/30 | Screen and empty-state titles |
| `READING` | 14/23 | Answers, prompts and screen body |
| `DOCUMENT` | 15/24 | Serif Plan documents |
| `PENCIL` | 13/21 | Serif thinking previews and expanded notes |
| `CODE` | 12/18 | Monospace commands, wells, code and web URLs |
| `SECONDARY` | 13/20 | Dense reading such as notices, tool summaries and web activity |
| `HEADINGS` | 18/24, 16/22, 15/21 | Markdown h1/h2/h3+; use h1 for sheet titles and h2 for Plan cards |
| `LABEL` | 12/16 | Tool labels, tags and supporting text |
| `META` | 11/14 | Status bar, compact metadata and shortcut hints |

Kit's rem base follows `CHROME`; its mono size follows `CODE`. Corner roles are
**4 px** for tags, inline code and keycaps; **8 px** for controls, hover rows,
wells, code blocks, model rows, search and segmented tracks; and **12 px** for
prompts, composer, Plan document cards, sheets and the model dialog. Fully
rounded ends are reserved for switches, radio marks, progress and rail markers.

### Window and session chrome

Windows places the menu immediately after the sidebar toggle in the same 40 px
title bar as the caption buttons. A single rule runs below the full bar. macOS
keeps native menus and window buttons. The title bar, history sidebar and
28 px status bar share a chrome surface. The title bar keeps action labels
when its own width allows, independent of the docked transcript width.
It shows the first prompt line or **New session**;
when the sidebar is hidden it prefixes `workspace ›`. The sidebar path and the
caption tooltip hide Windows verbatim prefixes and abbreviate the home directory
as `~`, retaining native backslashes on Windows. This only formats display text;
it never changes a host workspace path or the provider prompt prefix.

**Active sessions** puts the current session first, followed by sessions still
working or with an unread result. The current row returns to the root
conversation; subtasks stay in the Subtasks panel. Its selection marker and
working dot keep their mode colors. The dot denotes root turn work, not model
selection, mode changes, or an unanswered question. Background rows use static
indicators for work, questions, Plan review, completion, and failure. A row
from another workspace shows its folder name and offers the full path on hover.
Open a finished session to see its result, or dismiss it without switching.

**Earlier sessions** lists saved sessions in the current workspace, excluding
sessions already in **Active sessions**. Arrow keys navigate; Enter opens a
session. The left sidebar switches between **Sessions** and **Files** via its
top segmented control, the title bar **File explorer** button, **View → Toggle
file explorer**, or `Shift+Cmd+E` (`Ctrl+Shift+E` on Windows), and its right
border drags to resize (double-click to reset to 256 px). Pressing the explorer
shortcut again restores the prior sidebar tab or hidden state and returns focus.
The sidebar stays available during session startup and failures. Below
900 px it auto-hides; **⌃⌘S** on macOS or **Ctrl+Shift+S** on Windows overrides
it. When hidden, a static dot on the toggle signals background sessions, and its
tooltip gives the count. A Plan sheet overlays instead of squeezing the main
column below 560 px. The minimum window is 720×520.

A new session shows the workspace name, one line of guidance and keyboard
hints. With history, **Resume last session** shows the newest title and relative
time, followed by up to three other recent sessions. They use the same resume
flow as the sidebar. The composer starts at one line and grows to ten. It shows
shortcut hints only on an empty transcript; Send and Stop carry shortcuts in
their tooltips. Send uses a quiet disabled surface for an empty draft and shifts
to a solid mode-colored fill (Build mint/emerald or Plan blue) as soon as the
draft, image attachment or Resend is ready; Side Chat uses a high-contrast
neutral ink fill when ready to send. The icon-only **Orchestrate subtasks**
toggle sits beside Build/Plan and takes the Build tint when selected.

The 28 px status bar ends at the edge of the main column, not under a docked
inspector. A hairline divider separates the fixed status and model columns.
Another marks the middle only when it contains panel chips on the left or a
network warning on the right. The status column reserves space for its indicator
and mode: **Build Ready** has no idle glyph, and active work uses a static
mode-colored dot. If saving fails, the warning uses the mode's space beside the
error icon without widening the column. **Switching mode**, **Choosing a model**,
**Plan approval**, and **Waiting for answer** are text-only. In the Model Picker,
loading, applying and cancelling use a static dot; browsing, conversion
confirmation and errors do not. Local model and mode management never open the
live turn strip. Hover
truncated status or model text to read it in full. Jobs, Side Chat and Subtasks
chips reserve fixed widths, so changes to their counts and running dots don't
move neighboring controls. Narrow panes can shorten chip labels; the tooltip
shows the full label. Panel shortcuts still work when a chip has no room.

The model column shows `WS` (WebSocket) or `HTTP` (including SSE) during a
model request, including while the response streams. `Last: WS` or `Last: HTTP`
means the most recent attempt in this pane for this role and model, not an
open connection or a successful response. During a retry wait it still names
the previous attempt; it changes when the next attempt starts. The label is
absent before the first attempt and after reopening a session. If the column
is too narrow, the model tooltip and accessible label still include it.

**Cache** and **Ctx** sit as pure-text telemetry slots on the right, in that
order, with no progress bar. **Cache** reports the last response's prompt-cache
rate and token ratio (`Cache 99.1% (399.3k/403k)`) for the visible pane and
model; a reported 0.0% is shown while missing usage omits it. **Ctx** reports
the projected next request against the model's context window (`Ctx 400.2k/1M
(40.0%)`, using the warning text color strictly above 80%), or `Ctx known N` /
`Ctx —` when the estimate is incomplete or unavailable. Narrow panes degrade
monotonically from `Cache` full → `Cache` compact (`Cache 99.1%`) → hiding
`Cache` → `Ctx` compact (`Ctx 40.0%`), budgeted strictly from pane width,
reserved controls, and any network warning rather than live activity text. Both
tooltips and accessible descriptions preserve full token ratios, estimate
markers (`~`), unresolved-media explanations, and last-response cached/total
counts.

Questions **dock at the end of the thread in place of the composer**, without a
scrim. The transcript stays scrollable; the current prompt scrolls independently
between numbered navigation and the action bar. Select a number or Previous to
return to an earlier draft. Check marks indicate explicit confirmation, not a
default or preview. Skip omits the current optional answer. **Dismiss all**
ends the whole request when allowed; **Stop** cancels the turn.

The primary button and Cmd/Ctrl+Enter perform the same action. A single answer
sends immediately; a batch advances through **Next**, **Review answers**, then
**Send all**. Edit returns to review after confirming the change. Navigation and
review are local, including in Plan mode. Esc exits a note editor or review before
dismissing. The pending form waits for a matching close or the end of the turn;
only the tool result records the outcome. Expand history to read questions,
choices, answers and notes without reopening the form.

Markdown
previews have their own scroll area, syntax highlighting, and a **Copy code**
action on code blocks. The preview sits beside the choices on wide layouts and
below them in compact layouts. Choose a row to follow it in the preview, or use
its **Preview** button to read without changing the answer. Drafts survive
answering/dismissing. While waiting for an answer, the live strip is hidden and
the question tool shows a static waiting node. The app-level **Quit Zevria?**
confirmation swaps the live strip's spinner for a static dot behind its scrim.

### Thinking is supplied text, not an invented explanation

Only readable provider text creates a **Thinking** section. Empty,
encrypted-only, signature-only, redacted-only and unknown typed parts create
neither a heading nor placeholder thoughts. Anthropic `thinking_display =
"omitted"`, Responses `send_reasoning = false` and models without readable
summaries can therefore show no section. The UI does not infer missing thoughts.

- Live thinking starts open; completed and restored thoughts start collapsed.
  Both states use a hollow rail node and a word count that updates as thinking
  streams. The collapsed row adds a plain-text preview. A manual fold or
  expansion survives in-place revisions and a compatible streaming commit.
  Neither thinking nor a streaming answer animates a transcript node. The live
  strip shows **Thinking** or **Writing** even when the thinking row is folded.
- For message-only streams such as Anthropic, a correlated Stop or failure keeps
  the readable partial **in this window only**, labeled **Stopped, not saved to
  this session**. It is not engine history, is not persisted and is absent after
  restore. Responses interrupted attempts retain their existing persisted data.
- A cancelled turn shows a **Stopped** notice with `TriangleAlert`, not an
  error. Incomplete attempts say **Stopped before the response finished** or
  **The response failed before it finished**. Error notices use `CircleX`.
  Copy payloads are unchanged.

Thinking Markdown stays pencil-toned and upright by default, preserving authored
italics and bold. Headings are semibold at the pencil size. Table headers,
inline code and unhighlighted code blocks use pencil ink on the panel. Links
retain `content.link` for affordance. No extra vertical rule is added beside
the existing dashed thread.

In the TUI, reasoning Markdown inherits its
muted italic tone throughout, including bold titles, headings, inline/fenced
code and underlined links; ordinary answer Markdown keeps its accents.

Thinking disclosures are at least 32 px tall and expose an expanded state.
Their accessible name matches the visible label: **Thinking** while live,
**Thought** once complete. Enter and Space activate them. Copy and text selection
remain available.

During a turn, a fixed **24 px** strip sits above the composer, with its
indicator aligned to the thread rail. It stays visible when you scroll up and
updates its label in place without adding transcript rows. Side Chat has its
own strip above its composer. In a read-only subtask pane, the strip sits above
the status bar instead. The strip disappears when the turn ends.

The live strip and status bar share one vocabulary: **Waiting for the model**,
**Thinking**, **Writing**, **Running command** (or another tool name), **Running
subtasks**, **Searching the web**, **Opening a page**, **Finding in page**,
**Reconnecting** with attempt and countdown, **Compacting**, and **Stopping**.
During compaction, the strip shows why the context is changing and the elapsed
operation time. Context usage refreshes from the next available measurement;
separate request snapshots are not subtracted to estimate savings. Opaque-only progress stays **Waiting for the model**; it doesn't
create a thinking row.

### Web activity and Sources

A single action shows its label and summary; a group shows action counts and,
when terminal outcomes differ, colored outcome counts. Expanded action items
use static status icons, including a dot for in-progress actions. A blocking
top-level Web Activity or Web search updates the live strip while its rail node
stays static. A confirmed interruption says **interrupted**; a closed response
without provider confirmation says **unconfirmed**.

Expanded rows wrap queries, find patterns and page addresses. A folded row
keeps one line; a search with several queries shows the first and **+N more**.
Page addresses use link ink for the scheme-free host and muted mono for the
path, query and fragment. Safe HTTP(S) pages open by clicking the address or
using the focusable **Open page in browser** control. Hover shows the full
destination. Other addresses are plain text. **Copy web activity** preserves
the exact copy text of each member, one per line.

An expanded assistant answer with citations has a **Sources** footer, in
first-cited domain order. A single-page tag opens the page; a tag with a count
opens a menu of page-title links. **Show all N sources** reveals domains beyond
the first eight. The footer hides when the answer or message is folded; inline
links and answer copy are unchanged.

Grouping is desktop-only; the TUI keeps its existing rows. Groups keep their
first member's identity, but split where a bulk summary meets an expanded row
so that new activity remains visible. Sources come only from Responses
`url_citation` annotations (including indexed ACP display when present); no
provider result lists are requested. Host labels use lowercase ASCII/punycode
and omit a leading `www.`.

### Transcript folding and turn navigation

Use the **View** menu or the shortcuts below, including from the composer.
The title bar offers **Fold earlier content**, then **Unfold all** while a
bulk fold is active. These commands affect only the current conversation
(main session, selected subtask or focused Side Chat).

- **Fold earlier content** (TUI `zm`) shows each prompt’s first line, groups
  adjacent activity into counts across calls, and keeps each completed answer
  with its Sources or submitted Plan open.
- **Fold older turns** (TUI `zM`) also previews older answers and Plans beside
  the counts. Only the last turn keeps its full output. If it has none, no
  earlier answer takes its place. Repeat either command to fold the current
  content again. New output is not covered by an earlier fold.
- **Unfold all** restores Desktop defaults, including for manually changed
  items hidden inside summaries. It does not restore a snapshot or expand
  everything like TUI `zR`. Completed thinking and ordinary tools default to
  closed. Live thinking opens and closes automatically on completion.

Click a chevron or focus it and press Enter/Space. Opening a summary reveals
its group without changing individual disclosures. **Fold** and **Unfold** act
on the focused item. **Collapse all thinking** and **Expand all thinking** are
separate actions. Switching panes preserves choices; replacing a transcript
resets them. Copy uses the original content, not the preview. Folding never
changes the draft, persisted history or model input.

**Previous turn** (⌥⌘↑) goes to the nearest start strictly above the live viewport
top, or the current start if the top is mid-turn/mid-prompt. **Next turn** (⌥⌘↓)
goes to the nearest start strictly below. Exact-boundary presses skip that start;
there is no wraparound. These actions align the row top, detach tail following,
preserve disclosures and leave composer draft, cursor and focus alone.
**Jump to beginning** (⌥⇧⌘↑) targets row 0;
**Jump to latest** (⌥⇧⌘↓, formerly ⌥⌘↓) resumes following. The Kit Jump to latest
button is unchanged. The stops match TUI **[/]**, at Desktop entry-row granularity.

The live list anchor, rather than a saved destination, handles remeasurement,
streaming, width changes, folds and truncation splices; projection replacement
resets it. A destination within the final screenful cannot align to the top
without trailing blank extent: the list clamps at the end and may resume
following. Multiple ACP user groups within one entry share a stop. Input-context
bindings override Kit's ⌥⌘↑/↓ add-cursor shortcuts, so Desktop text fields give
up those multi-cursor bindings. Navigation is discoverable in menus and keys
only: no floating previous/next controls or sidebar turn list.

### Commands: display without routing, copy exactly

Both frontends share the renderer-free `zevria_presentation::shell` display rule.
At command positions (including after shell separators and inside substitutions),
`rtk`, its recognized global options and an optional `proxy`/`run` are hidden only
when another command word follows. Standalone `rtk`, `rtk --version`, argument
text such as `echo rtk`, `./rtk` and uppercase `RTK` remain unchanged. Quoted
strings, comments and heredoc bodies are not stripped. The lexer is tolerant of
incomplete/streaming input; it is a presentation heuristic, not a shell parser.

Desktop command headers, every TUI command row/fold header, and both frontends'
Jobs surfaces and notices use the stripped display. The TUI
runs its existing Bash grammar on that text, so the real program gets function
ink. Desktop maps shell spans onto its derived desktop syntax palette: programs to
function ink; flags, numbers and expansions to constant ink; strings and
heredocs to string ink; operators/keywords to keyword ink; comments and routing
to comment ink; leading assignments to secondary ink. Ordinary
arguments keep primary ink. Path headers mute the directory and retain primary
ink for the file name.

Desktop's expanded Input retains the exact `sh` fence with routing dimmed in
comment ink. Desktop Copy input/code-block Copy, TUI `y`/`yy`, stored transcripts,
execution and model-facing text all retain the original bytes. ACP tool titles
and job notices also remain exact, as do agent-supplied titles in TUI ACP worker
rows. Native terminal mouse selection naturally copies rendered, stripped text;
the TUI's own copy actions are the exact-source route.

### Quote workspace code

**New file quotes are Desktop-only.** The [terminal inspector](tui-interaction.md#inspecting-file-quotes)
can inspect and recall saved quotes, but Helix capture is unavailable.

Use **File → Quick Open**, `Cmd+P` (`Ctrl+P` on Windows), or `/open`, or browse
the workspace directly in the left **Files** tree (`Shift+Cmd+E` on macOS,
`Ctrl+Shift+E` on Windows). The tree loads directories lazily on expand, keeps
empty folders and dotfiles visible (excluding `.git`), dims `.gitignore`
matches with a toolbar toggle to hide or show them, and adds Git change colors,
per-file badges, and ancestor folder indicators asynchronously. Use the inline
filter to search workspace paths without losing your expanded folders, or use
toolbar actions to **Reveal active file**, **Collapse all folders**, and
**Refresh**. Arrow keys (`↑`/`↓`/`←`/`→`) and `Enter`/`Space` navigate and open
files; right-click any row to copy its relative or full path or reveal it in
Finder / File Explorer. On narrow split windows where docking would squeeze a
pane below 360 px, `Shift+Cmd+E` (`Ctrl+Shift+E`) opens the tree as a left
overlay drawer that closes on file open, Escape, or backdrop click without
cancelling an active turn. Filter
by name or directory in Quick Open; use the arrows and Enter, or click a result. Append a
positive line number to jump, e.g. `/open src/retry.rs:12`. Escape cancels the
picker. The read-only viewer accepts regular UTF-8 text files up to 2 MiB
inside the workspace. Quick Open follows focus anywhere in the conversation,
not just its input field. From the viewer it keeps the same destination.

Click a workspace link in an answer (including a code-formatted label), or a
standalone `src/retry.rs#L12-L28`, `src/retry.rs#L12` or `src/retry.rs:12` in
prose or inline code. Chat paths start at the workspace root. Hover to check
the destination. Files are read only on click, from the current disk version.
Line numbers start at one and include both ends. The viewer marks the range
without selecting it. Clicking the source keeps the highlight. Dragging to
select text clears the highlight and leaves your selection ready to copy or
quote. Click once anywhere in the source, including inside the selection,
to deselect it without restoring the jump highlight. A missing file or
out-of-range line leaves the error in the viewer, where you can retry or go
**Back** to the previous reading position.

The conversation that opened the file stays visible. From the main chat the
file appears on the right, temporarily replacing Side Chat or a read-only
inspector. From Side Chat it appears on the left. Closing the file restores
the previous panes if still available. The session list hides temporarily if
needed to keep both panes at least 360 px wide. Drag the divider to resize,
double-click to reset, or expand to read one pane. Escape dismisses one layer
at a time: picker or Find, expansion, then the viewer before session actions.

**Reload** reopens the resolved file at the requested line. On Unix, if `x:12`
is an existing filename, opening it and then reloading it will never switch to
line 12 of `x`, even if `x:12` has been deleted. Saved quotes remain readable
on systems where their filenames cannot be opened.

Select text and choose **Quote selection** in the toolbar or context menu,
or press `Cmd+L` (`Ctrl+L` on Windows) with the viewer focused. Repeat to add
another selection. Open from Side Chat to target that branch and send the
follow-up directly beside the file. Opening a file, highlighting code,
closing the viewer and typing an `@file` path do **not** attach code. Neither
does Send itself.

Expand `src/retry.rs:12–28` to inspect the snapshot. **Open current file** is a
separate disk read; it only highlights an exact match at the saved location.
The viewer keeps the original conversation as its destination. For example,
opening a main-chat snapshot while Side Chat is visible still sends new
quotes to the main draft. If you return to typing before a file loads, the
viewer leaves focus in the composer.
Use × to remove a draft quote. Sent snapshots persist with the turn and are
sent to the configured model, so check for sensitive text before submitting.
Editing a message restores its quotes, not a fresh copy of the files.

A draft can hold eight distinct quotes, 32 KiB each and 64 KiB total, with
workspace-relative paths up to 1,024 bytes. Add a question or image to send.
Quotes accompany ordinary Build and Plan messages, revisions, `/orchestrate`
and existing Side Chat messages. Remove them before invoking a skill, ensemble,
MCP prompt, worker feedback or a command that creates a new destination.

#### Markdown and SVG preview

Markdown files (`.md`, `.markdown`, `.mkd`, `.mdown`) open in **Source** by
default, with the same line numbers and quote workflow as other files. SVG files
(`.svg`) open directly in **Preview** (image preview on a light matte with
intrinsic dimensions and **Copy SVG source**), unless opened with an explicit
`:line` jump or from a saved text quote snapshot. Use **Preview / Source** (or
**Source / Preview / Split** for Markdown) or these viewer shortcuts:

| Action | macOS | Windows |
| --- | --- | --- |
| Toggle file preview | `Shift+Cmd+V` | `Ctrl+Shift+V` |
| Toggle Markdown split | `Option+Cmd+V` | `Alt+Shift+V` |
| Toggle file outline | `Shift+Cmd+O` | `Ctrl+Shift+O` |
| Find in file | `Cmd+F` | `Ctrl+F` |

If an SVG file is malformed, exceeds 2 MiB, or contains blocked external
references, the viewer automatically falls back to **Source** with a warning;
fixing the file and clicking **Reload** retries **Preview**. Pressing `Cmd+F`
(`Ctrl+F`) while previewing an SVG switches to **Source** and opens Find.

Split needs 640 logical pixels inside the file pane. Widen or expand the
viewer first; narrowing it below this limit returns to one view. **Sync scroll** locks the panes together; turn it off to
inspect them independently. **Outline** jumps to headings in any mode. **Find**
highlights matches; Enter and Shift+Enter revisit them, **Aa** switches case
sensitivity, and Escape closes the find bar before it closes the viewer.

Preview renders CommonMark and GFM (including tables, strikethrough and read-only
task checkboxes), syntax-highlighted code with copy controls, GitHub alerts, and
an opening YAML metadata block. Native math supports the same delimiters as
conversation math, plus fenced `math` blocks **only in the file viewer**.
Fenced `mermaid` diagrams follow the desktop theme. Fenced `svg` blocks render
natively on a light matte. Use **Source / Diagram** (or **Source / Preview**)
to inspect them and **Copy** to copy the diagram source. Unsupported or invalid
blocks remain readable as source. Diagrams are limited to 32 KiB of source for
Mermaid (2 MiB for SVG), 4,096 pixels on either side and four million pixels at
device scale. The raster cache holds up to 128 entries or 32 MiB, whichever is
reached first.

Images may be workspace-relative PNG, JPEG, GIF, WebP, BMP, TIFF or
self-contained SVG, or base64 `data:image/…` URLs in those formats. Preview
never fetches remote images or opens `file:` URLs; SVGs that reference other
images are not rendered. Image inputs are limited to 8 MiB each and 64 per
document, with a 32 MiB decoded-byte limit per document. Animated images show a
still frame. Nothing in preview modifies your files; use **Reload** after edits.

Heading links jump within the preview. Relative paths start at the current
document’s directory. Links open in the same viewer and add a **Back**
button. Markdown targets retain Preview or Split, except that explicit line
links always jump to Source (also for SVG).
`http(s)` and `mailto:` links open externally when clicked. Selecting rendered
text and choosing **Quote selection** quotes its original Markdown bytes and
line numbers; the context menu also offers **Copy** for rendered text and
**Copy Markdown** for the original selection (or the whole file).

### Git workspace: review changes and commit history

Desktop provides a unified read-only Git workspace with two switchable modes —
**Changes** (working-tree diff) and **Graph** (repository commit history) —
without interrupting running turns or altering Git state. Both views refresh
automatically when opened, when switching modes or workspaces, and whenever the
window is reactivated after editing or running Git commands externally; manual
**Refresh** rotates its `RotateCw` glyph in an isolated child view on GPUI's
shared synced animation clock (freezing under Reduce Motion) while updating in
place.

- **Changes (Git diff)**: open from the title bar **Git diff** button, **View →
  Toggle Git diff**, `Shift+Cmd+G` (`Ctrl+Shift+G` on Windows), or `/diff`
  (optionally `/diff all`, `/diff staged`, or `/diff unstaged`).
  - The left sidebar replaces the sessions list with changed files in the active
    workspace, grouped by scope (**All**, **Staged**, **Unstaged**), with a live
    path filter, keyboard `Up`/`Down` navigation, per-file status badges, and
    `+additions −deletions` counts. Narrow windows automatically reveal the file
    list and restore their prior sidebar state on exit.
  - The right workspace displays the selected file in **Split** (two-column) mode
    by default, with a draggable center column divider (double-click to reset to
    50/50), syntax highlighting, inline word emphasis, **Split / Unified**
    switching, previous/next change navigation, full-context expansion (falling
    back to 3-line context for files over 2 MiB), soft wrap, and native line/text
    selection copy. Changed `.svg` files open directly in visual **Preview**
    (Before/After, Added, or Deleted cards on a light matte with dimensions and
    **Copy SVG source**) with a **Preview / Code** switch and automatic fallback
    to **Code** diff if the SVG cannot be rendered.
- **Graph (Git graph)**: open from the title bar **Git graph** button, **View →
  Toggle Git graph**, `Option+Cmd+G` (`Alt+Shift+G` on Windows), `/graph` (or
  `/gitgraph`, optionally `/graph <ref>` for a branch or tag), or the
  **Changes / Graph** switch.
  - Renders a virtualized multi-lane commit DAG with smooth Bézier branch/merge
    curves, theme-derived lane colors, distinct node markers for HEAD, merges,
    stashes, and an **Uncommitted Changes** row (when dirty) that links straight
    to the working-tree diff.
  - **All branches** starts with local branches, tags, HEAD and visible
    remote-tracking branches. Check a branch in the sidebar or toolbar picker
    to see just its history. Check more branches to combine them on the same
    timeline. Uncheck the last one or choose **All branches** to reset. The dot
    marks the checked-out branch, not a filter. **Current (HEAD)** and individual
    tags are separate scopes. In the picker, type to find a ref, use `↑` / `↓`
    and `Enter` to toggle choices, and press `Esc` to close it.
  - Selecting a remote-tracking branch turns on remote visibility. Hiding
    remotes removes remote checks and keeps local checks, or returns to
    **All branches** without remotes. These controls never fetch or check out.
  - Commits follow Git date order (committer time, children before parents).
    Shared ancestors appear once, and merged commits remain reachable. Use
    **First-parent only** to follow just the first parent of merges. Older tips
    may require scrolling or loading more (300 commits at a time, up to 5,000
    across the graph). The working tree connects only to a visible HEAD.
  - Selected branch names come first on a commit. A local and matching remote
    tip can share a badge; hover a badge or **+N** to see the full names. For a
    wide graph, use the Graph header arrows, horizontal scrolling over the lanes,
    or `←` / `→` with the commit list focused. The text columns stay fixed.
  - Search by commit subject, author, SHA, or ref to highlight and step through
    matches (`Enter` / `Shift+Enter`) on the intact graph, or toggle filter mode
    to narrow rows.
  - Selecting a commit populates the resizable bottom detail pane with the full
    message, copyable SHA/message, author/committer metadata, clickable parent
    jumps, and changed files. Click **Compare…** (or `Shift+Click` a second
    commit) to compare any two commits (`base..target`, with one-click swap).
  - Click any changed file in a commit or comparison to inspect its **Split /
    Unified** diff alongside the commit's resizable file rail (with draggable
    file-rail and split-diff column dividers, both double-click to reset); press
    `Escape` or choose **← Graph** to return with your graph selection and scroll
    intact.
- Choose **← Sessions**, click the active title bar toggle, or press `Escape`
  (clearing commit diff, search, compare, or file filters first) to return to
  the sessions list and conversation.

### Side Chat: follow a branch without leaving the root

The resizable Side Chat pane is about 474 px at a 1440 px window with the
history sidebar visible. It keeps **Read-only**, **+ New**, expand/restore and
close in its 46 px header. **Read-only** applies to the workspace, not the
follow-up field. Tabs distinguish a neutral selected fill from running (static
dot), idle (hollow circle) and failed states. The fork and any quote appear
above the branch transcript, not as messages. Each branch has its own scroll
position, draft, follow-up queue (up to 20 messages) and live activity. While a
branch is running, its composer, image attachments and quotes remain
available: pressing `Enter` or clicking **Queue** appends a follow-up to that
branch's queue, and pressing `↑` in an empty composer recalls the newest queued
item for editing. Its **Stop** cancels the branch's turn only and pauses its
queue until you send a follow-up or choose **Send next**. Use
`Shift+Cmd+S` (`Ctrl+Shift+L` on Windows) to toggle Side Chat, or drag the
leading divider to resize it. If a main-chat file has temporarily replaced
Side Chat, toggling Side Chat brings it straight back. Changing or closing the
branch that opened a file ends that viewer instead of redirecting its quotes.

Select part of a question, answer, code block or diff **in the branch** and
choose **Quote selection** or press `Cmd+L` (`Ctrl+L` on Windows). A
**Conversation · …** card appears above that branch’s composer. Your question,
caret and images stay in place. You can select across blocks; the card stores
the text, not a guessed speaker. Repeat for another passage, or open a file
from the same branch and quote its source. The file stays open beside the
focused composer. A file opened from the main session still belongs there.

Expand a card to check the exact text or use × to remove it. Conversation
and file cards share eight slots, 32 KiB per card and 64 KiB total. Selections
are never shortened to fit. A quote alone cannot send or advance the queue:
add a question or image first. Sending shares the snapshots with the model
and saves them with your question, so review sensitive text before sending.
Only file cards can open a current version. To start a different branch from
main text, use **Ask in Side Chat** instead.

| Action | macOS | Windows |
| --- | --- | --- |
| Toggle panel, or start a branch from a main selection | `Shift+Cmd+S` | `Ctrl+Shift+L` |
| Focus current branch without quoting; switch composer ↔ conversation | `Cmd+I` | `Ctrl+I` |
| New blank branch | `Cmd+T` | `Ctrl+T` |
| Quote selected branch or file text to its own draft | `Cmd+L` | `Ctrl+L` |
| Cycle tabs forward / backward | `Ctrl+Tab` / `Ctrl+Shift+Tab` | `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| Select tab by visible order | `Cmd+1`…`Cmd+9` | `Ctrl+1`…`Ctrl+9` |
| Expand / restore (hide / show the adjacent file) | `Shift+Cmd+Enter` | `Ctrl+Shift+Enter` |
| Close the panel without stopping work | `Cmd+W` | `Ctrl+W` |
| Open a file for the focused conversation | `Cmd+P` | `Ctrl+P` |
| Stop the focused turn | `Cmd+.` | `Ctrl+.` |

Tab switching, expand and close require focus inside Side Chat, not in the
adjacent file. Focus creates a branch only if there is none. Use `Cmd+/`
(`Ctrl+/` on Windows) for the searchable **Side Chat** shortcut group.

On a question you sent in an idle branch, choose **Edit and resend** beside
Copy. The first question is editable too; the inherited history, quote banner,
answers and unsent previews are not. The composer recalls the whole question,
including images and both kinds of quotes. Switching tabs keeps each edit separate.
**Cancel** or `Esc` in that pane restores the draft from before recall.

**Resend** (or `Enter`) locks the edit until the engine accepts it. Only then
does the new question replace the original and everything after it in this
branch. If rejected or stopped before acceptance, the edit is available to
retry; stopping after acceptance keeps the new question. The parent can be
running throughout. Edits never enter or resume a paused queue. `↑` outside
recall is for unsent queued follow-ups only.

### Jobs: inspect and control shell commands

The root status bar shows a **Jobs** chip when the session has background jobs,
including retained finished ones. It counts only running background jobs, marks
them with a static dot, and stays available in compact windows. Click it, use
**View → Toggle jobs panel**, or press `Shift+Cmd+J` on macOS (`Ctrl+Shift+Y` on
Windows) to toggle the panel. `/jobs` opens it even during a turn and consumes
only that slash-command draft. The panel starts closed and stays hidden during
Plan review. It docks on the right when there is room and overlays the thread in
narrower windows.

Jobs and Subtasks share an inspector (about 518 px at 1440 px) with 18/24 px
headings, 11/14 px summaries and 12 px list insets. Two-line rows distinguish a
neutral selected fill and short marker from the keyboard focus ring. The Jobs
list groups commands under **Running** and **Recent**. It selects the first running
one on open. The next eight slots are shared by new completions (newest first)
and restored history. Click a row or use Up/Down to inspect another. Rows show
the command, job ID, mode, elapsed time when known and status. Running rows use static dots
and offer **Stop command** on hover or keyboard focus. Bounded stdout and stderr
tails share one scroll area, with a divider and separate byte counts. It follows
new output only while at the end; scroll up to read without jumping.
**Copy output** copies the selected job's retained tails without reformatting.

On a running foreground command's transcript row, **Stop command** stops just
that command. At narrow widths the control becomes an icon with the same
accessible name. **Move to background** releases the blocked call so
the turn can continue. The composer **Stop turn** stops the agent, not a
background process. If commands remain, a local **Agent stopped** message
shows the current count and a Jobs shortcut until the next turn or last exit.
Once moved, the job appears in the status bar and panel, and
**Show in Jobs** becomes available on the transcript row. Background command
rows show a static rail dot and elapsed time while running. A restored command
shows **Background** without implying a process is running.

Switching to another open session leaves its commands alone. Closing the session
stops them. Reopening the same root keeps **Jobs** available even with only
history. **Show in Jobs** links to records still in the list. Restored details
are read-only session fragments (up to 8 KiB per stream); missing output or an
unrecorded final status is labeled, not inferred. Browsing does not notify the
model. It can query the same window on demand with `command_status`.

Completion cards start folded. A success takes one line; new failures surface
the first failed command, reason and any captured preview. **View output**
opens the matching record in Jobs. If it has expired, expand the card to see
only what was captured then. The inspector's current tail is separate. Expand
for all results in completion order and **Show all lines** for longer fragments.
**Copy notice** copies the exact original text. **Status only** describes that
notice, not what the agent has read. **Agent resumed automatically** appears
only when an automatic turn was accepted.

By default a root reserves up to 16 captures (16 MiB). If undelivered results
fill them, the agent can read the ID in the capacity error with `command_status`
even outside Recent. Browsing, copying and closing never consume that output.

In an expanded card, **Still running** means at least one listed job is active
now. It uses static dots. On hover or keyboard focus, use **Show in Jobs** to
inspect a retained row or **Stop command** to stop an active job without
cancelling the turn. When none are active, **Also running at the time** shows
how long the jobs had run when the notice arrived, plus their final status if
still retained. Background
processes do not persist across sessions, so restored notices never show live
controls or a ticking duration.

### Subtasks: switch between conversation panes

When the session has subtasks, the status bar shows a **Subtasks** chip in both
the conversation and child panes. It counts active subtasks and uses a static
dot; when all have finished, the chip still opens the list. Click it, choose
**View → Toggle subtasks panel**, or press `Shift+Cmd+T` on macOS
(`Ctrl+Shift+T` on Windows). `/subtasks` opens the panel from the root composer
even during a turn.

The panel docks on the right or overlays the thread in a compact window. It
replaces the Jobs panel and stays hidden during Plan review. Each row shows its
kind, title, status, and workspace when available. Active subtask and ensemble
rows use static mode-colored dots on the work rail; the panel also uses static
status indicators. Restoring a session does not restart unfinished children.
Click a row or focus it and press Enter or Space to switch panes. Up/Down also
switches panes. The panel stays open while you read the child's transcript and
live activity strip. The child has independent usage and no root composer,
turn Stop or Jobs entry. Select **Conversation** in the pane or title bar to
return to the root and its draft. Close the panel with Escape,
the close button, or the same toggle.

### Appearance, focus and motion

With no `[theme]` selector, Desktop follows the native macOS appearance live:
**Zevria Graphite** in dark appearance and **Zevria Graphite Light** in light
appearance. The light sibling is near-neutral paper, not cream: `#FBFAF8` plane,
`#F2F0EC` wells, `#FFFFFF` sheets and `#221F1B` ink. Dark Graphite keeps its
`#201E1B` plane and `#63DFB1` Build mint unchanged. A named theme pins one palette
in **both** frontends; the unconfigured TUI uses Copper Signal. See [themes](themes.md).

Components consume semantic roles. Pencil, thread, focus, vivid desktop syntax
tones and the desktop button palette are derived once per palette; pencil seeks
APCA magnitude 75 between secondary and primary ink, thread seeks 3:1 against
the plane, focus uses the selection color, syntax inks boost chroma in OKLCH
with distinct hue roles, italic comments, semibold keywords/headings, and
softened punctuation while meeting WCAG AA (4.5:1) across code surfaces, and
button surfaces derive opaque OKLCH fills for Build, Plan, Neutral Primary,
Danger, Secondary, Stop and Quiet roles with monotonic hover/press feedback and
>= 4.5:1 text contrast in both dark and light appearances. Reference palettes
retain the shared 27-reference schema and validation contract. Native appearance
changes update Kit, Markdown, syntax/diff colors and the color-keyed math raster
inputs, without changing transcript or provider data.

Desktop rotates `LoaderCircle` in an isolated child view on GPUI's shared synced
animation clock, once every 750 ms, so `gpui-fast` splices only the SVG without
re-rendering the host window. Only the full-screen start/stop state and the live
activity strip use it. Each visible active pane has at most one spinner; transcript
nodes, job indicators, tabs and status chips stay static. The separate
elapsed-time clock updates the reconnect countdown in the strip and can pause
during local management or an unanswered question when no running job or
Side Chat needs updates and the Jobs panel is closed. Native **Reduce Motion**
freezes spinners at their starting angle. Disclosures are instant in either
setting. A disclosure
shows its 2 px selection-colored ring only when focus comes from keyboard
navigation; a mouse click still opens it. Text inputs, including the composer,
keep their focus treatment on click. Icon controls have accessible names and
disclosures expose their expanded state. Kit does not expose an Increase
Contrast signal.

Clicking blank space clears control focus and blurs the composer without
stopping window shortcuts. A click inside the composer focuses it again. The
window also holds resting focus while the session is not Live, so shortcuts and
menus work on start, stop and no-workspace screens and during session switches.

### Screenshot gallery

The opt-in gallery renders the **real DesktopWindow** without a provider or
credentials, using macOS's text system and the Metal headless renderer:

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
cargo test --release --locked -p zevria-desktop --features fixtures --test gallery
# Optional output-directory override (absolute paths are easiest):
ZEVRIA_DESKTOP_GALLERY_DIR=/tmp/zevria-gallery \
cargo test --release --locked -p zevria-desktop --features fixtures --test gallery
```

PNGs are written to the repository's `target/desktop-gallery/`. The 1240×840 and
720×840 logical viewports are captured at the native test renderer's 2× scale.
Empty, working, question, Plan and completion scenes also have wide Graphite
1920×1080 captures named `{scene}-1920x1080.png`, showing the centered column.
Thinking-live, web-search-live, question-dock and Plan-overlay scenes also
have dark/light 720×520 minimum-window captures.
The model picker and conversion-warning scenes also have dark/light minimum-size
captures. To capture just model controls at 720×520, 1240×840 and 1920×1080 under
Graphite, Graphite Light and a generated configured theme, set
`ZEVRIA_DESKTOP_GALLERY_MODELS_ONLY=1` on the same gallery command.

Set `ZEVRIA_DESKTOP_GALLERY_COMPACTION_ONLY=1` to render the live strip,
collapsed boundary and expanded details at 720×520 and 1240×840 in both
Graphite palettes using scripted turn events.

Set `ZEVRIA_DESKTOP_GALLERY_SOURCES_ONLY=1` to click a real Markdown source
link in each conversation and capture the two reading layouts at 720×520,
1240×840 and 1920×1080 in both Graphite palettes.

Set `ZEVRIA_DESKTOP_GALLERY_PANELS_ONLY=1` to capture just the native
panel handoff comparison (`.stitch/desktop-panels.md` in the design workspace). Its `fieldnote-*`
images cover Build Running, Side Chat, Jobs and a selected read-only Build
subtask in both Graphite palettes at 1440×900, 1240×840 and 720×520, plus dark
shots on either side of the Side Chat and inspector docking thresholds. The
fixture uses events and native disclosure/focus actions; it does not run the
sample commands. To compare a 1440×900 logical image with the local handoff PNG,
resize the native 2880×1800 result to 1440×900 (`sips -Z 1440 … --out …` on
macOS). Review alignment, text truncation, focus and controls rather than
comparing image hashes. Use different absolute output directories to retain
before/after captures of the same fixture.

The gallery covers configuration errors, no workspace, starting, stopping,
failed/idle/empty sessions, working prose and tool loops with an expanded native
diff, Plan review, questions, quit confirmation and completions. Working
scenes, thinking-live, thinking-restored, thinking-interrupted, thinking-unsaved,
code-heavy answers, docked questions and Plan review also render under Graphite
Light. The `jobs` scene shows foreground and background commands, a finished
notice, and live stdout/stderr in the open panel. It renders docked at 1240 px
and as an overlay at 720 px, in both Graphite and Graphite Light. The
`web-search` and `web-search-live` scenes show grouped actions,
inline citations and Sources chips, and **Searching the web** in the live strip.
They render in Graphite at both widths and in Graphite Light at 1240×840.
The `math` scene restores
the shared Hölder proof fixture at 1240×3200 and 720×3200, plus a light-palette
1240×3200 capture. The `transcript-folds` scene restores three turns and
captures both turn folds and the default view in Graphite and Graphite Light
at 1240×1600 and 720×1600. Check the Chinese previews, Sources and Plan.
The math scene contains all 15 inline and 11 display formulas, including
large delimiters, boxes and an aligned derivation with a 2 mm row gap.

For an opt-in, **read-only** capture of an existing session:

```sh
rtk proxy env CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 \
  ZEVRIA_DESKTOP_GALLERY_SESSION=/absolute/path/to/session.jsonl \
  cargo test --release --locked -p zevria-desktop --features fixtures --test gallery
```

This adds `session-1240.png` and `session-720.png`. The gallery calls
`zevria_transcript::transcript::load` and projects validated items without
starting a host/provider, acquiring a lease, appending, repairing, or modifying
the file. No session is captured unless that environment variable is set. The
executable runs on the macOS main thread and requires a compatible Metal device. It is excluded from
ordinary `cargo test`; the `fixtures` feature exposes only dev fixture entry
points, not a production session mode.

Kit 0.9's syntect-only highlight-status type is an empty compatibility stub.
The adapter supplies the portable status document for Kit builds that support
it, but native diffs actually consume the mapped `success`/`danger` colors.
No tree-sitter dependency is enabled merely to fill that stub.

## Math

All desktop **Markdown** views share one stable math extension registration:
transcript prose, reasoning, Markdown tool details/notices, Plan documents and
the Plan review panel. HTML-backed tool output, errors, plain text and startup
screens retain their current behavior. The TUI is unchanged.

### Syntax and copying

- Inline `\(…\)` works in paragraphs, headings, link labels and table cells.
  Backslashes pair with the next byte: `\\)` does not close a formula, and
  `\\[2mm]` inside an aligned derivation stays raw TeX. Inline content can
  continue onto the next line in the same paragraph. An unmatched opener stays
  a Markdown character escape, rather than swallowing the rest of a message.
- A line containing only `\[` (after up to three spaces) opens display math.
  It can interrupt prose without a blank line and works inside lists/quotes.
  A line ending in an unpaired `\]` closes it; TeX may precede the closer on
  that line. An unclosed fence extends to the container/document end like an
  unclosed code fence, and falls back to the existing code-block presentation.
- Whole-line `\[…\]` and `$$…$$` are displays. Trailing non-whitespace declines
  the block, so `\[1\] Smith et al.` is still ordinary Markdown. Mid-line
  `\[…\]` remains escaped brackets, not math.
- Single-dollar math follows Pandoc's rule: an opener must precede
  non-whitespace; a closer must follow non-whitespace and must not precede a
  digit. `$5 and $10` and `costs $5-$10` remain currency; `$x$, $y$` and `$5$`
  are math. Unusual prose such as `$FOO$BAR` can still be ambiguous.
- Existing `$$`/`$$$` fences, inline multi-dollar math, indented code, code spans,
  and fenced code (including a `math` language label) retain their syntax.
  A continuation line that looks like a list item can end the inline paragraph.

The parser never rewrites message bytes. Every custom node's Plain and Source
copy representations contain its exact original source, **including delimiters**,
and its accessibility label contains the TeX. Inline math selects as one atomic
object; display math selects as one block. Copy buttons and whole-message/Plan
copy still use their unchanged raw payloads. Kit's ordinary clipboard Copy trims
outer whitespace; Source-format select-all otherwise uses the original document.
Invalid, unsupported, empty or oversized inline math shows atomic source text,
which Kit fits to the line. Failed/unclosed displays decline the plugin and use
Kit's existing code block. There is no implicit TeX repair.

### Native rendering and limits

RaTeX **0.1.15**, a pure-Rust KaTeX port, parses and lays out math in-process.
The parser plugin runs parse → layout → validation → display-list conversion
inside `catch_unwind`, after a TeX size check. Kit runs document parsing on its
background task, except small (≤4 KiB) full replacements that may parse
synchronously. A 1,024-entry typeset memo caches successes **and failures**,
including repeated inline probes and streaming tail reparses.

Math uses 1.21× the surrounding font size, an alphabetic inline baseline, and
the effective inherited text color (including links, headings and muted text).
RaTeX's default black means inherit; explicit TeX colors/backgrounds are honored.
A private alpha sentinel on the base ink distinguishes inheritance from explicit
opaque black, so `\color{black}` and `\colorbox{black}` stay black on dark themes.
Inline advances use layout metrics, not ink bounds; overhanging ink adds no
spacing. Inline math wider than 480 logical pixels scales down. Displays have
small vertical padding, center within the column, and scroll horizontally when
wider, without converting vertical wheel input into horizontal motion.

At paint time, tiny-skia rasterizes the embedded KaTeX TTF outlines, rules,
rectangles and paths directly into a device-resolution, transparent, straight
BGRA `RenderImage`. GPUI paints CJK, emoji and missing KaTeX glyphs at RaTeX's
positions through native text fallback; no system font files are copied into
memory. No webview, Node.js, worker process, network, TeX installation, SVG atlas
or PNG encoding/decoding is involved. Offscreen measurement creates no rasters.
The app-owned LRU keys formula/mode, em, device scale and color, verifies full
TeX on a hit, and calls `App::drop_image` when evicting an image.

Named, tested budgets:

| Resource | Limit |
| --- | --- |
| TeX source per formula | 16 KiB |
| Formula layout | 200 em wide, 100 em total height |
| One raster | 4,096 device pixels per side, 4,000,000 pixels total |
| Decoded raster LRU | 32 MiB or 1,024 entries, whichever comes first |
| Typeset memo | 1,024 entries |
| RaTeX built-in guards | 1,000 macro expansions, nesting 32, 65,536 output items |

Device scales or extreme overhangs that exceed the raster budget show source
rather than leaving a blank box. CPU pixels and GPUI atlas tiles are released
on eviction. Raster antialiasing is grayscale rather than subpixel; fallback
Unicode spacing uses RaTeX's approximate metrics. Very large working sets can
thrash the bounded cache. Initial typesetting/rasterization is synchronous but
bounded; the planning prototype measured about 1 ms warm to typeset the complete
26-formula proof, and about 7 ms to rasterize it at DPR 2 / 19.4 px em. Those are
prototype observations, not an end-to-end real-provider latency guarantee.
Formula contents are never logged by this module.

### Parser maintenance

Markdown-rs 1.0.0 comes from `liukaizheng/markdown-rs`, pinned to Git commit
`e629e7e4370cac5cc6dac39971c77feba3e3aaf9` by the root `[replace]` entry for
`markdown:1.0.0`.
There is no vendored source or local-path override. Two isolated constructs add
source-faithful TeX math, and the existing raw-text tokenizer handles dollar
policy and failed-scan memos. The original `math_text`/`math_flow` switches gate
the patch; no public options, serde or AST formats change. `to_mdast` and
`to_html` are unmodified, and math-disabled parsing retains upstream behavior.

See [the provenance and maintenance ledger](markdown-parser-patch.md) for the
exact source revision, syntax, license and update procedure. Application-specific
proof/parser tests live in `crates/desktop/tests/markdown_math.rs` and run in the
existing CI on all platforms without GPUI. The fork maintains its own generic
fixtures and locked workspace CI; its historic SWC/Serde test lock does not
constrain Zevria's Serde versions or add SWC to this workspace. Same-line display
candidates can retract during streaming; the ledger records that incremental
parser boundary separately from the fully covered proof fixture.

## Included controls

- Open a workspace, start a new session, or choose an earlier session without
  stopping work in other sessions. `/new` and `/resume` also work during a
  turn. Switching back to a live session restores its draft and transcript
  position. Working sessions stay live across workspaces; an idle session
  releases its runtime when you leave or dismiss it. An unused new session
  leaves no transcript. If `--continue` finds no earlier session, it starts
  a new one with a notice.
- Quit or close the window: when any session has active work, choose **Keep
  working** or **Stop and quit**. The confirmation includes sessions outside
  the current workspace.
- Live/restored transcripts, selectable user text, retained Markdown, collapsible
  reasoning, grouped web activity with Open and Copy, Sources tags and menus,
  native tool rows, structured task/reconciliation lists, command fences,
  file-change counts and expandable diffs, Plan artifacts
  and handoffs, validated prompt-image thumbnails, errors and compaction dividers.
- Multiline composer: **Enter** sends, **Shift-Enter** inserts a newline. Shared
  slash/skill completions support click, arrow selection, Tab and Enter. Built-in
  completion Enter executes the selected built-in outside transcript editing.
- Hover or tab to **Edit and resend** beside Copy on an earlier user message in
  the main transcript. The composer recalls the prompt and marks the message
  **Editing**. **Resend** replaces that message and all later turns when the
  engine accepts it; a rejection keeps the old history and your edited draft.
  **Cancel** or **Esc** restores your unsent draft and Orchestrate setting. While
  editing, mode and model changes and built-in commands are unavailable. In
  Build mode, use `/orchestrate <prompt>` in the recalled text to orchestrate.
  Any images on the recalled message stay attached unless you remove them.
- Build/Plan selection, an Orchestrate subtasks icon toggle for the next Build prompt, and Stop.
  Esc first belongs to an open model picker, question, review panel or completion. Cancellation
  targets the pending operation or the learned active turn, never a guessed ID.
- Plan review: Implement (new session), Revise / recovery Close,
  Copy plan as Markdown and reopen Review plan. Every decision includes the authoritative version.
  After Escape dismisses the sheet, Send submits ordinary feedback or `$skill` as
  a Plan revision of that reviewed version, never as approval or implementation.
  Rejection restores the draft and keeps review hidden. The decision shortcut
  can implement only while the review sheet is visible.
- Text, single-select, Other, multi-select and optional-skip questions. Text and
  single-select answers use strings; native and ACP multi-select answers use
  arrays. Dismiss is available only
  when the request permits it. Terminal/close correlation cannot dismiss a newer
  unrelated question.
- Read-only subtask inspection and a breadcrumb back to the root. Child activity
  never takes over root busy state or root question ownership.
- Session-only model/effort selection from the status control, the shortcut
  below or the Session menu. The model control stays visible and truncates long names in compact
  windows; its tooltip gives the full profile/effort, scope, shortcut and any blocker.
- Shared profile/reasoning/context/response/network status and persistence/Plan
  warnings. The 250 ms wall-clock tick tracks network stalls and retry countdowns,
  polls live jobs, and refreshes elapsed durations. The reconnect countdown
  updates the live strip; transcript rows tick only for running commands and
  live job details. Spinners use the scene clock.
- Exact primary/output copy values remain available even when display is bounded.

### Keyboard shortcuts

Open **Keyboard shortcuts** with `⌘/` on macOS or `Ctrl+/` on Windows, from
**Zevria → Keyboard shortcuts…**, with the keyboard button in the title bar, or
from **All shortcuts** on the empty-session welcome screen. Run `/shortcuts` in
the composer to open it even while a turn is active. The sheet covers global and
contextual shortcuts. Search by action, section, description, or key (for example,
`escape` or `cmd`), and switch between **macOS** and **Windows** to preview the
other platform without changing the active bindings. Close it with the same
shortcut, Esc, either close button, or a click outside the sheet.

Windows app and window shortcuts do not use the Fn row, dedicated paging keys,
the Windows key, or Ctrl+Alt. Most actions are also in the File, Session and View
menus. Quit is in the Zevria menu on both platforms.

| Action | macOS | Windows |
| --- | --- | --- |
| Keyboard shortcuts | ⌘/ | `Ctrl+/` |
| Open workspace / new session / quit | ⌘O / ⌘N / ⌘Q | `Ctrl+O` / `Ctrl+N` / `Ctrl+Q` |
| Sidebar / file explorer / switch mode / select model | ⌃⌘S / ⇧⌘E / ⇧⌘M / ⌃⌘M | `Ctrl+Shift+S` / `Ctrl+Shift+E` / `Ctrl+Shift+M` / `Ctrl+Shift+P` |
| Toggle Jobs / Subtasks panel | ⇧⌘J / ⇧⌘T | `Ctrl+Shift+Y` / `Ctrl+Shift+T` |
| Stop turn / confirm visible decision / copy focused disclosure | ⌘. / ⌘↩ / ⌘C | `Ctrl+.` / `Ctrl+Enter` / `Ctrl+C` |
| Previous / next turn | ⌥⌘↑ / ⌥⌘↓ | `Ctrl+K` / `Ctrl+J` |
| Jump to beginning / latest | ⌥⇧⌘↑ / ⌥⇧⌘↓ | `Ctrl+Shift+K` / `Ctrl+Shift+J` |
| Fold / unfold focused item | ⌥⌘← / ⌥⌘→ | `Ctrl+Shift+F` / `Ctrl+Shift+U` |
| Collapse / expand thinking | ⌥⇧⌘← / ⌥⇧⌘→ | `Ctrl+Shift+H` / `Ctrl+Shift+X` |
| Fold earlier content | ⇧⌘R | `Ctrl+Shift+R` |
| Fold older turns | ⌥⇧⌘R | `Alt+Shift+R` |
| Unfold all (restore defaults) | ⌥⌘R | `Ctrl+Shift+A` |

Enter sends a draft (or queues it when a turn is running or a follow-up queue is
active, or sends the next queued item when the composer is empty), Shift+Enter
adds a line, `↑` in an empty root or Side Chat composer restores the newest
queued follow-up for editing, and Shift+Tab remains reverse focus traversal. Confirm performs the current question action or implements the open Plan;
it does not send an ordinary composer draft. Standard text editing still works
in inputs. Esc dismisses the quit confirmation if open, then follows the usual
priority for the shortcuts sheet, model picker, dismissible question, completion,
Plan sheet or Subtasks panel. Otherwise Esc
cancels a recall or stops an edit that is waiting for acceptance. Stop still
cancels the active root turn, including while a non-dismissible question is open.

Supported shared grammar: ordinary text, `/orchestrate <prompt>`, `$skill [args]`,
`/prompt <server>:<name>`, `/compact`, `/implement`, `/review-implementation`,
`/fix-implementation`, `/plan`,
`/build`, `/new`, `/resume`, `/model`, `/model-session`, `/jobs`, `/mcp`,
`/subtasks`, and `/shortcuts`. Skill-management, worker-review, and `/ensemble-*` commands retain
the draft and show an explicit not-yet-available notice. While a turn is running
(or a deferred model change is waiting to settle), ordinary prompts,
`/orchestrate <prompt>`, and `$skill [args]` queue up to 20 follow-ups in FIFO
order and auto-dispatch after the engine reaches idle; frontend-local commands
(`/jobs`, `/mcp`, `/subtasks`, `/shortcuts`, `/new`, `/resume`, `/model`,
`/model-session`, `/side`, `/open`, `/diff`, `/graph`) continue to run
immediately without queueing. Stopping, failure, rejection, a Ready Plan, or a
mode mismatch pauses the queue until you click **Send next**, press `Enter` on
an empty composer, or send a fresh prompt directly. Sessions with queued root or
Side Chat follow-ups stay retained in **Active sessions** when you switch away
and prompt for confirmation before quitting.

Run `/review-implementation` without arguments from an idle linked Build session,
even if Build did not finish. The first review of the implementation sends
`Review the current implementation against your plan` to the source Plan
session, which inspects the workspace read-only. To act on the review, run
`/fix-implementation` without arguments in that Plan session. The linked Build
session gets the entire review reply verbatim as a normal Build prompt. The fix
is explicit and repeatable.

The destination shows the pending task while it starts. A startup rejection
appears there even if no review or fix prompt was accepted. A changed tool catalog
does not require a refresh turn: review uses the existing declarations and
checks current read-only permissions before running tools.

If a fix for the latest review completed, the next review forwards Build's
latest completed reply since that fix verbatim. The read-only `PostFixReply`
directive tells Plan to treat Build's claims as unverified notes and to
re-inspect the workspace directly. If no settled non-blank reply exists, Plan
gets a fixed post-fix re-review prompt. If the fix failed or was cancelled before
completion, Plan gets an incomplete-fix prompt to inspect for partial changes
without forwarding partial output. Reviews without a new fix for the latest
review get a neutral prompt to re-inspect against the plan and previous review.

Each prompt appears collapsed only in the session that receives it. Click to
expand the Markdown, or use **Copy** for the exact original text.

Submitting an authored prompt clears the composer immediately, including for
Plan feedback, skills, and MCP prompts. A rejection or failure before acceptance
restores the draft if the composer is still empty and untouched; otherwise the
original is available under **Recover draft**. Stopping a turn never restores its
submitted prompt, even before acceptance. Once the engine accepts a prompt, it
stays in the transcript and is never recovered into the composer after failure,
disconnection, or interruption.

Admitted slash controls clear immediately and are never recoverable. `/resume`
reveals the Sessions sidebar if it is hidden; `/subtasks` reports when the session
has no subtasks instead of opening an empty panel. **Edit and resend** keeps the
edited text locked in the composer until acceptance. A pre-acceptance error or
stop unlocks the edit with its text and caret intact. Acceptance clears the
composer and commits the replacement to the transcript.

### Model settings sheet

The status model button, `Ctrl+Cmd+M` on macOS, `Ctrl+Shift+P` on Windows and
Linux, and the Session menu open the same **session-only** native sheet.
`/model-session` has that scope too; `/model` instead saves the selected mode's
global default. The mode is captured on open: selecting while in
Plan changes Plan, not Build, Review or child assignments. Both session-owned
selections survive `/new`, fresh implementation and resume. Independent sessions
still start from configuration defaults.

The sheet uses the same search field, close affordance and keycaps as Keyboard
shortcuts. Its header states whether Apply also changes the default. The inset
model list scrolls separately and aligns token windows under **Context**. It
marks the staged model with a radio and labels the active model **Current**.
Segmented settings use a checkmark for the staged option and a dot for the
current setting when it differs from the staged option on the active model.
Shortcut hints are in the segment tooltips. Source and target are shown together
only when conversion needs confirmation. If the selected model supports tiers,
choose `unset (omit)` to leave the tier out of requests.

Search filters configured profiles without clearing the staged selection. The
clear button resets only the query and returns focus to search. `↑`/`↓` stage a
model from the results. Enter in search moves focus to the sheet without
applying. Outside search, `←`/`→` cycle effort and `Shift+←`/`Shift+→` cycle tier,
even when a button has focus. Enter applies from the sheet itself or the Apply
button; other buttons keep their normal Enter/Space behavior. Tab/Shift-Tab stay
within the sheet, including the pinned footer actions. Apply is highlighted when
settings differ; in `/model`, Apply can also save the unchanged session selection
as the global default. If the engine requires conversion, nothing switches until
you confirm with Convert. Loading, applying, cancelling, empty and error states
stay in the same sheet.

The status bar shows the active tier as a separate tag only when explicitly set.
Long model names shorten independently, so they cannot cut off the effort or
service tier.

An idle picker keeps its normal Apply/Cancel behavior. During an accepted
ordinary Build/Plan turn, **Apply next turn** hides the sheet immediately and
returns focus; the active stream, tools, timers and draft are unchanged. The
status area shows **Current** and **Next turn (pending)**. The current model
finishes the entire turn; only an acknowledged switch changes the current label.
Click the status control or use the shortcut again to review the choice. Escape
or the header close button hides it without cancelling; **Withdraw** explicitly
requests cancellation. A racing durable result is still applied or reported.

A conversion prompt or failed change returns the interaction to the sheet, even
if the original sheet was hidden or the session is now in the background.
Declining conversion or closing the sheet keeps subsequent work paused. Retry,
choose another model, or choose **Continue with current model** to release only
the model-change pause. Switching sessions while the sheet is hidden does not
move its pending state to the newly selected session.

Only live writable roots can open a new picker. Pending submission, recall/edit,
manual compaction, ensembles, other maintenance, Plan approval (including a
hidden Ready Plan), questions and capturing dialogs still block it. Questions
take precedence over the picker. A shortcut/click leaves the draft untouched;
an accepted slash open consumes only its command, while rejected opens retain
it. Model settings do not start a turn or add transcript entries.

Changing only thinking effort or service tier on the same profile and context
policy changes request settings, not conversation content. Thinking disclosures,
block IDs, projection epoch, scroll and context/response/cache telemetry remain
intact, as do native reasoning/signatures/encrypted payloads, tool records and
opaque checkpoints. There is no count, conversion, summary, compaction or socket
reset during this operation—even if history is already over limit. Ordinary
next-turn capacity admission remains unchanged. The first changed-effort request
may need full native replay instead of `previous_response_id`; later continuation
recovers normally, using the same instructions, tools and cache key.

## Architecture and ownership

```text
GPUI window + native components
  -> SessionController (Idle / Starting / Live / Stopping / Failed)
  -> zevria-host::RunningSession
       -> production engine, providers, tools, supervisors, persistence, lease
  -> desktop WorkspaceModel (root, read-only children, question, registry)
       -> zevria-presentation::SessionModel per pane
            -> shared reducer, admission, Plan workflow, semantic blocks, tail
```

| Owner | Responsibility |
| --- | --- |
| `zevria-host` (formerly `crates/app`) | Read-only configuration, production registries/provider/engine composition, skills, leases, supervisors, root-session discovery, transcript loading and ordered shutdown. Only this crate owns core. |
| `zevria-presentation` | Shared semantic blocks and native/ACP projection, lifecycle/telemetry, Plan workflow, command/skill/completion grammar, `SessionModel`, typed admission, restoration and live-tail derivation. No renderer, host, theme or engine dependency. |
| `zevria-theme` | Immutable semantic sRGB tokens and concrete user themes, unchanged OKLCH generation and contrast/CVD validation. Generic token groups map to renderer color types. |
| `zevria-tui-widgets::theme` | Thin, lazy Ratatui color adapter; preserves startup freeze and terminal call sites. |
| TUI `App` / `SessionViews` | Terminal editor/recall drafts, selection, viewport, folds, overlays and existing worker-review routing. `App` applies `Reduction` hooks instead of interpreting lifecycle events again. |
| Desktop `WorkspaceModel` | GPUI-free root/child/question routing, shared correlated model-picker lifecycle and command metadata; each pane is the shared `SessionModel`. |
| Desktop `SessionController` | Window-level selection and session catalog, per-slot runtime ownership and drafts, event pumps, idle retirement, and graceful quit. |
| Desktop `ui/math/` | Source-faithful math plugins, bounded in-process em layout, direct KaTeX rasterization and evictable images; no provider/persistence dependencies. |
| Desktop `ui/` | Native retained Markdown/plain text, threaded tool/diff/image rows, virtualized list invalidation, composer, sidebar, Plan/question surfaces and status. |

`zevria-host` was previously the workspace's `zevria-app` package; it is not the
renamed desktop. The desktop is a leaf workspace frontend: no package may depend
on it, it cannot reach any TUI crate, and it has no direct Ratatui/Crossterm
production dependency, including target-specific dependencies. The manifest-boundary
tests discover all `crates/*` automatically and enforce these rules. Neither the
host nor desktop has a Ratatui/Crossterm dependency path.

The CLI's normal dependency graph and the Linux desktop stub contain no GPUI or
RaTeX. Desktop's native GPUI Kit, math and logging dependencies are gated to
macOS and Windows. The desktop's test-only Markdown dependency allows portable
parser regressions without adding a renderer to other targets. Native
`--workspace` builds can unify additive features such as extra image codecs.
Cross-platform CI runs a desktop release-profile check and tests; CLI release
check/test jobs still exclude `zevria-desktop` to retain the shipping graph. Workspace CI disables incremental
compilation and dev/test debuginfo to absorb the native frontend's artifact growth.

There is no RPC or app-server layer. The unmerged out-of-process `zevria-app`
branch was not used or modified. No instruction text, tool registration order,
request construction, routing policy or transcript envelopes were changed;
cacheable prompt prefixes remain under the existing regression tests.

### Important invariants

- Host `take_restored()` is a one-time move. Heavy root/child/journal data does not
  have to be loaded again by a frontend; the runtime keeps its cleanup paths and
  ownership lease. The CLI consumes the same payload as the desktop. The terminal
  resume picker receives an injected host catalog callback, not a host dependency.
- `SessionModel::reduce` reports exactly the old acceptance/settlement/Plan/mode
  hook points. Error rows, Plan artifacts and edit-tail truncation are neutral;
  terminal drafts, selection and viewport actions remain terminal-local. Existing
  characterization assertions were preserved, not changed to accept new behavior.
- Pending cancellation uses `None`; promoted work uses the authoritative turn ID.
  Stale/foreign progress and terminal events cannot settle another operation.
- Stream fences belong to `SessionEventReceiver`. A stale **unread** preview is
  discarded by a lifecycle fence; a genuinely new post-Intermediate preview must
  still be accepted. A reducer-level blanket ban would break legitimate tool-loop
  continuations and hosted-part updates.
- Mode selection checks both request identity and requested mode; Ready always
  projects Plan approval independently of restored ordinary mode metadata.
- One process-wide multithread Tokio runtime owns the engine. GPUI foreground
  tasks await its handles and the existing receiver directly, at most 64 updates
  per wake, without a relay thread, forwarding queue or RPC. Initial restoration
  projection is `Send` and runs off-main-thread; session discovery and large diff
  parsing use GPUI's background executor.
- Transcript rows use stable projection epoch/block IDs, fingerprints, list
  splices and remeasurement. Markdown state is retained and updated cumulatively;
  asynchronous parser and diff-completion notifications remeasure the correct row.
  Ordinary transcript text is not truncated by the tool-preview display bounds.
  Thread style, node and boundaries participate in structural fingerprints; clock-only
  redraws do not scan history. Tail BlockData is cached per data update, plan
  Markdown clones only when its version changes, and removed block views are
  pruned. Tail keys include epoch, call header, kind and non-tool ordinal;
  compatible commits retain both disclosure choice and Markdown entity. Pane
  switches retain each pane's choices, parsing and scroll anchor; a projection
  replacement retires them. Ambiguous/mismatched boundaries fall back to policy,
  not another block's state.
  Switching width class remeasures rows so labels and virtualized heights agree.
- Inter-row spacing belongs to the projected row. Consecutive tool steps have
  zero gap; the rail extends into the spacing between other connected rows.
  Its absolute line and nodes do not contribute to row height. Navigation
  reads `logical_scroll_top()` and calls `scroll_to_item`, never reconciling
  stored turn targets or inventing within-row ACP stops.
- Desktop styling never enters request construction, tool registration, prompts
  or transcript envelopes. The provider's cacheable prompt prefix is unchanged.

### Shutdown

The caption close button, OS close request, Quit menu item and Quit shortcut
(Cmd+Q or Ctrl+Q) use the same quit path. With any active work, the controller
asks before stopping it. On confirmed quit, or immediately if all sessions are
idle, it drops the event receivers and command senders and cancels pending
startup installation. Live, starting, and already-retiring sessions shut down
concurrently. The controller waits until each host has completed its ordered
shutdown and lease release, flushes the named log guard, then quits. Ordinary
switching only shuts down the session left idle; reopening that transcript waits
for its lease to be released without blocking the window or other sessions.

OS-forced termination only gets GPUI's short best-effort quit fallback. It cannot
guarantee normal shutdown; durable append/recovery and stale-lease handling remain
host responsibilities. Do not rely on a `.app` run loop returning after quit.
Closing while startup is still constructing the host waits for that construction;
slow external credential commands can therefore delay close.

## Tests and validation

Run from the workspace root on native Windows and macOS:

```sh
cargo fmt --all -- --check
cargo check --locked --release -p zevria-desktop --all-targets --features fixtures
cargo test --locked --release -p zevria-desktop
cargo tree --locked -p zevria --edges normal --prefix none
cargo tree --locked -p zevria-desktop --target x86_64-unknown-linux-gnu --edges normal --prefix none
cargo tree --locked -p zevria-desktop -e features -i rustls
```

The CLI and Linux Desktop stub normal trees must have no `gpui*` or `ratex*`
packages. On Linux, the desktop binary tests also check that the stub recommends
the CLI. Native rustls must enable only `aws-lc-rs`, not `ring`; recheck
this after any GPUI Kit bump because enabling both providers can make the
WebSocket TLS builder panic. `ring` in the lockfile alone is not a violation:
the wasm-only `reqwest` dependency of `gpui-kit-assets` can use it.

For the same disk limits as CI, set `CARGO_INCREMENTAL=0`,
`CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0` before validation.
The six individually non-empty default-feature provider-prefix release gates
are listed in `.github/workflows/release.yml` and must still pass independently
of desktop feature unification.

Automated coverage includes renderer-free routing/question/grammar/fingerprint
checks, binary help/argument handling, headless **real native controls**, two
controller tests using a separate real Tokio runtime, and a local HTTP SSE
fixture exercising host start, submit, completion through `WorkspaceModel`,
ordered shutdown and resume. Real-I/O controller tests explicitly allow
nondeterministic external wakes in GPUI's test scheduler; ordinary UI tests use
synthetic events and a command channel. Windows and macOS run the ordinary GPUI
suites on GPUI's simulated platform. The opt-in [screenshot gallery](#screenshot-gallery)
is macOS-only because it needs the Metal headless renderer. Linux runs the
GPUI-free routing, parser, engine fixture and stub tests. Broad Cargo dependency
fetches can still download other targets' archives without compiling them.

### Focused regression coverage

Native control tests cover live/restored/interrupted thinking, retained row and
pane identity, nested explicit folds, keyboard controls and question ownership.
Layout/focus regressions check the centered column and composer axis, sidebar
and width changes, blank-click blur/refocus, and Plan Copy in overlay and docked
panels. Compact-window tests cover completion selection, radios/Other/skip,
Reduce Motion and row remeasurement.

Parser coverage includes disabled-mode goldens, the complete inline/display
math proof and incremental parsing boundaries. Native math tests cover source
copying, raster allocation, baseline rounding, Unicode fallback, resource limits,
LRU eviction and typeset memoization. The active parser pin, provenance and
maintenance obligations are recorded in [Desktop Markdown parser fork](markdown-parser-patch.md).

Headless controls, local-SSE fixtures and Metal gallery captures do not prove
native window launch, human visual acceptance or a configured GUI session.

## Interactive acceptance checklists

### Windows x64 development ZIP

- [ ] Extract the ZIP, then double-click the executable. Check that no console
  opens and that the extraction directory isn't selected as a workspace.
- [ ] With a disposable home, verify **Show config in File Explorer**, then
  **Try again**. Open a folder containing spaces and non-ASCII characters with
  the picker and from a terminal.
- [ ] At 1550×1050 and 720×520 in dark and light themes, confirm the Windows
  menus share one title bar with the sidebar toggle and caption controls, and
  its bottom rule continues under the controls. Open each menu, drag from
  empty bar space, double-click to maximize and restore, and try the caption
  buttons. Toggle the sidebar: the title shows the first prompt, prefixed by
  `workspace ›` only when hidden. Sidebar and title tooltips use native paths
  without `\\?\` and abbreviate home as `~`.
- [ ] Check mixed CJK/Latin text in prose, thoughts, code and tooltips. Check a
  short and long prompt, bordered Markdown tables, the `text` fallback
  code header, and the rail through thought, tool, answer and compaction rows.
  Click a disclosure, then Tab back to it: the focus ring appears only from
  the keyboard. The composer still shows focus on click.
- [ ] Check an empty session with and without history. Resume the latest entry
  and another recent entry. Check the standalone sidebar selection marker,
  first-prompt shortcuts, disabled empty Send, image-only Send, icon toggle
  and the status Context tooltip.
- [ ] On a real keyboard layout, try the shortcut table (including `Ctrl+.`),
  the focused question editor and ordinary copy/paste/undo/select all. Verify
  that turn navigation leaves the draft, caret and composer focus alone.
- [ ] On a disposable configured workspace, submit and restore a session via
  the sidebar and `--continue`. Close it with the caption button and with
  `Ctrl+Q` (no Fn), and check that both shut down cleanly. The credential-free
  `engine_e2e` test covers submit/resume independently of GUI acceptance.

### macOS

Check these on a scratch workspace:

- [ ] First-run config error, Show config in Finder and Try again.
- [ ] Drag the title strip; double-click to zoom; check traffic-light placement.
- [ ] Maximize and full screen keep one centered axis.
- [ ] Click a chevron: it changes state without a focus ring. Tab back to it:
  the ring appears. Click empty space to clear it; ⇧⌘M still works.
- [ ] Toggle the sidebar with ⌃⌘S; resize to 720×520; inspect Graphite Light and
  a generated named theme. Change macOS appearance while streaming; the default
  pair must switch live and a named theme must stay pinned.
- [ ] Keyboard-only pass: sidebar arrows/Enter; Tab and reverse Shift-Tab;
  Enter/Space on thinking and work disclosures; ⌥⌘→/←; ⇧⌘R; ⌥⌘R;
  ⌥⌘↑/↓ from the focused composer; ⌥⇧⌘↑/↓; ⇧⌘M; ⌘↩ decisions.
  Check every visible focus ring, including virtualized and narrow-window rows.
- [ ] Open model selection from the status control, ⌃⌘M with composer/search focus,
  and Session menu. At 720×520 and wide sizes inspect long model names, current
  effort, search/effort navigation, wrapped conversion warnings, partial-save
  errors, loading/cancelling states, Tab containment and Escape/focus restoration
  in light, dark and a configured theme. Compare nonempty thinking disclosures,
  scroll, draft and telemetry before/after effort-only Apply; verify no model turn.
- [ ] VoiceOver spot check: disclosures announce names and expanded state;
  **Thinking** becomes **Thought** when work finishes. The title button
  announces **Collapse details** or **Expand details** as appropriate.
- [ ] Test Reduce Motion on and off: running indicators rotate in sync when off
  and stay at their starting angle when on. Plan opening is instant when on.
- [ ] Open workspace (including ⌘O on the no-workspace screen), new session,
  streamed Markdown and native command/edit rows.
- [ ] Real Anthropic session: the render-only tail stays expanded through
  deltas and commit. Stop mid-thinking keeps the marked **unsaved** partial
  before a neutral Stopped node. Restore and confirm it is absent.
- [ ] Real Responses session: live summary thinking is visible, not Waiting.
  Fold a projected history thought, then verify it stays folded on revision.
  Stop mid-thinking and restore the saved interrupted output: expand it to
  inspect the supplied text.
  Test a model without readable thoughts; expect no empty Thinking header.
- [ ] During a multi-step turn, scroll up and verify the live strip stays above
  the composer as its label changes. Type `/` and verify completions float over
  the strip. Run a Side Chat turn and check its strip above the Side Chat composer.
- [ ] Real Responses session with web search enabled: watch the live strip as web
  work runs, fold a growing group and verify it stays folded. Expand it and open
  an address with both the text link and **Open page in browser**. Verify Sources
  tags open single pages and a multi-page dropdown opens the chosen citation.
  Escape closes the dropdown without stopping the turn. Check the strip spinner
  with Reduce Motion on and off, and verify keyboard focus and VoiceOver names
  for **Web activity details**, **Copy web activity**, Open and the source tags.
- [ ] Complete a turn while scrolled up. Nothing folds or jumps; Jump to latest
  and another turn preserve explicit disclosure choices. Check that bulk
  collapse leaves answers readable. Close a detail while its contents have
  focus; check focus, the scroll anchor, turn jumps and full copy payloads.
- [ ] Inspect a child, use Expand details, and return to a collapsed root.
  Replace or resume the root: default disclosure states return, and folding
  does not alter the draft.
- [ ] Plan → Ready → Implement (new session); reopen the source Plan, review, fix, and review again.
- [ ] Text/select/Other/multi-select/optional questions in the dock: transcript
  scroll stays available, ⌘↩ sends, Esc only dismisses when allowed, and the
  composer's draft returns unchanged. At 720×520 inspect the Plan overlay and
  question dock without obscured controls.
- [ ] Launch subtasks and check the live status-bar count. Open the panel via
  the chip, shortcut and `/subtasks`; switch panes with the arrows or a click,
  then return to **Conversation** while the child streams. Check that Escape
  closes the panel and that no child rows appear in the sidebar.
- [ ] Resume from the sidebar and `--continue` (including no prior root).
- [ ] Close/Cmd-Q while a turn is active, then resume cleanly.
- [ ] Scroll away during streaming, expand diffs/reasoning, copy input/output.
- [ ] Open the Hölder-proof session from the sidebar; scroll, select/Cmd-A/copy,
  drag across prose and atomic formulas, resize to compact, and check the Plan
  panel. Inspect math baselines, SF Pro/Charter sizing, display centering,
  aligned 2 mm row gaps, boxes, large delimiters and narrow horizontal scrolling.

No external provider credentials were exercised for this acceptance checklist.

## Troubleshooting

- **Config skeleton/error:** use Show config in File Explorer or Finder, then
  Try again; provider/model errors are not desktop-specific.
- **Engine stopped:** inspect `zevria-desktop.log`, then Start new session. Startup
  and runtime errors remain visible. A failed session does not block access to
  other live sessions.
- **Build/test-support resolution:** keep the root `Cargo.lock` and use `--locked`.
  When intentionally changing Kit features, resolve from the workspace root rather
  than hand-patching transitive versions. The validated graph retains taffy 0.15.0
  and unicode-properties 0.1.3 alongside Kit's test-support dependencies.
- **Disk pressure on native builds:** workspace builds add GPUI artifacts. Disable
  dev/test debuginfo and incremental compilation as above; use `-p zevria` when
  only working on the CLI. Rust-analyzer also indexes/builds the native dependency.
- **Key-command environment:** launch via the terminal and check the command's
  PATH; credentials are still resolved exclusively by the host/provider layers.
- **Unsupported platform:** Linux has only the GPUI-free desktop stub. Use
  `zevria`. Native Windows ARM64 and Linux GUI are outside this scope.

## Explicit limitations

- Markdown tables still fill the reading width; Kit does not expose an
  intrinsic table-width setting.
- Multiple ACP user groups in one entry share one navigation stop. Navigation
  aligns rows, not positions inside a row. The final screenful clamps rather
  than adding trailing blank extent and may resume tail following.
- Kit's ⌥⌘↑/↓ multi-cursor shortcuts are overridden in Desktop inputs. Real-provider,
  VoiceOver and native keyboard-only checks remain manual acceptance, not
  gallery claims.
- Math is KaTeX-compatible, not a TeX engine: unsupported commands show source,
  not an approximation. Only the screenshot gallery requires macOS and Metal. Raster
  overhang, device dimensions and caches have the budgets listed above; Unicode
  fallback metrics and grayscale antialiasing can differ from surrounding text.
- No live ensemble-worker panes or worker confirmation/review/abandon controls.
  `/ensemble-plan` and `/ensemble-review` are disabled. Restored unfinished Plan
  ensembles can be observed through root rows and cancelled, but confirmation
  still requires the TUI; see [ensemble workflows](ensemble.md).
- No model/reasoning picker or skill-management UI (identity/status and startup
  skill completions only). Unsupported built-ins are explicitly rejected locally.
- No new image attachment input or `@` file mentions. Restored prompt images
  display in the transcript and can be kept or removed when editing a message.
- One window and one live session; no tabs or concurrent-session UI.
- No `.app` packaging, signing or notarization. Windows distribution is an
  unsigned development ZIP only; neither a Desktop installer nor a release asset.
- No theme-file hot reload or completed human accessibility/keyboard audit.
  Default palettes follow macOS live; named palettes remain pinned. Compact
  layout, question docks and Plan overlays are covered at 720×520 by native
  tests; OS title-strip interactions and real-provider acceptance still need
  the manual checks above.
  Large-session projection is off-thread; no real-provider GUI latency benchmark
  or human visual acceptance is claimed.
- Tool input previews are capped at 24,000 characters; output initially shows
  16 lines and can be expanded in place. Parsed diffs are capped at 128 KiB,
  and add/delete diff previews at 1,000 source lines. Raw copy remains exact.
  Diff viewports follow the displayed line count, clamped to 120–420 px. Worker journals are host-loaded
  but individual worker panes are deliberately absent.
- Message-only stopped/failed partials are deliberately unsaved window state:
  restore cannot recover them. No supported Chat Completions `reasoning_content`
  adapter is added here. The display whitelist does not change the residual
  OpenAI canonical/replay `reasoning_texts` path, which is cache-prefix sensitive.
- Two known projection/transport limitations remain out of scope: Responses
  cancellation under channel backpressure can lose an already-read event, and
  ordinary ACP projection can place the answer before joined thoughts. This
  redesign does not change provider ordering or transport semantics.
- Kit's public test context does not expose its internal native
  `simulate_appearance_change` accessor. Automated tests exercise the exact
  appearance adapter; a real macOS preference change remains a manual check.
- Hosted macOS runner behavior and stable-toolchain GPUI builds remain subject
  to the shared CI run; record the toolchain and target for local validation.
