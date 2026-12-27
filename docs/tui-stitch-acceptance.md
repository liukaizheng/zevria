# Terminal workspace design acceptance

These checks exercise the native Rust/Ratatui renderer against the approved terminal designs. They require no design assets, credentials, or network access.

| Approved node | Offline fixture and emitted frame | Terminal adaptation |
| --- | --- | --- |
| Airy composer | `airy_composer_shares_the_canvas_and_keeps_live_actions_on_the_rule` → [Waiting and typing](#open-message-editor) | Replaces the boxed Message editor. Real action flags share its rule; pane shortcuts are space-separated with help pinned right when bound. |
| Message boundaries | `native_chat_rules_replace_gaps_without_decorating_role_titles` and the parser trace | Supersedes the inline role rules. One fixed rule below the workspace or pane header above 20 rows, one scrolling rule per adjacent message pair. No trailing rule before the Turn summary. |
| Normal | `normal_select_and_insert_share_the_same_transcript_at_four_sizes` → [Normal / parser trace](#workspace-and-message-parts) | Pane-local turn numbers, local start times, and elapsed durations. The role markers share the `zevria` column; the body starts two cells later. No persistent activity rail. |
| Continuous selection | [Select / parser trace](#workspace-and-message-parts) and [selected edit](#inline-edit) | Supersedes the old Select rail. One uninterrupted background fills the selected body including indentation, internal gaps, and trailing spaces, with no added glyphs. |
| Message parts | `message_parts_have_a_continuous_fill_and_preserve_every_semantic_cell` → [17 independent pairs](#workspace-and-message-parts) | The reference table and annotations are not product UI. Diff ink, syntax colors and modifiers survive selection. Local diff backgrounds return on deselection. |
| Model picker | `model_next_turn_rect_has_distinct_current_and_staged_rows` → [Model picker / next turn](#model-jobs-and-subtasks) | 92×16 when space allows. `*` means current model, `▸` is focus, and `Staged` is not an engine acknowledgement. Effort/tier come from the configured catalogue. |
| Jobs list | `jobs_list_and_manual_output_leave_the_root_transcript_in_place` → [Jobs / list](#model-jobs-and-subtasks) | Up to 76 columns. Terminate only appears for an eligible job, not a foreground turn. |
| Job output | Same fixture → [Jobs / output following and manual](#model-jobs-and-subtasks) | Up to 92 columns. The ID, follow mode, and byte counts belong to the inspected job. `b` returns to the list; `Esc` closes. |
| Subtasks list | `subtask_inspect_and_question_capture_do_not_share_the_root_editor` → [Subtasks / list](#model-jobs-and-subtasks) | Child IDs, not display labels, anchor navigation. No terminate action. |
| Inspect subtask | Same fixture → [Subtasks / inspect](#model-jobs-and-subtasks) | Real child transcript, read-only, no Message editor. `Ctrl+O` returns to the root and its draft. |
| Search · In conversation | `inline_search_replaces_stages_and_keeps_hosted_actions_separate` → [Search / finished expanded and selected](#inline-search-and-question) | `za` toggles disclosure. Sources and usage belong to the local result, not the root provider call. |
| Search · Inline states | Same fixture → [Search / executing, opening, finding, collapsed, hosted actions](#inline-search-and-question) | Stage changes replace the same local row. Provider-hosted actions are independent; a table of states is never replayed into the history. |
| Question · Awaiting answer | Subtask/Question fixture → [Question / awaiting answer](#inline-search-and-question) | 86 columns for ordinary prompts; real detail previews can use more. Focus `>` and selected radio/checkbox are distinct. Only Question owns the editor while awaiting input. |
| Question · Flow & history | [Question / review and restored answer selected](#inline-search-and-question), plus detail/editor/disposition fixtures | Persisted answers are flat transcript blocks, not an editable form. Question and Plan review retain separate key maps. |

Copper Signal supersedes the original nodes for the default palette only; their layout and interactions still apply. Both Normal and Select use the `#262930` canvas, azure for `● Build`, amber for work counts, `#E6EDF3` for the model and reasoning level, green for the explicit tier, and `#9CA3AF` for mode, Cache/Ctx, and hints. `footer_matches_copper_signal_in_normal_and_select` and the root frame fixture verify those rendered cells. The running summary uses an amber four-dot spinner, independent of the apricot Assistant marker. The deletion ink is raised to `#FF8388` for 5.13:1 against its `#3F3238` fill. Named themes supply their own corresponding colors.

## Reproduce the terminal cells

```sh
ZEVRIA_FRAME_CAPTURE=1 rtk proxy cargo test --locked --release -p zevria-tui --lib stitch_frames -- --nocapture --test-threads=1
ZEVRIA_FRAME_CAPTURE=1 rtk proxy cargo test --locked --release -p zevria-tui --lib question_history_renders_and_restores_compact_answer_summaries -- --nocapture
ZEVRIA_FRAME_CAPTURE=1 rtk proxy cargo test --locked --release -p zevria-tui --lib live_edit_result_matches_the_inline_diff_and_copy_is_metadata_free -- --nocapture
rtk proxy cargo test --locked --release -p zevria-tui --lib long_history_frame_cost -- --ignored --nocapture
```

The excerpts below omit unchanged padding and, where indicated, crop long rules. The commands emit the complete character grids. `TestBackend` prints a space for a wide glyph's continuation cell; this is not a separator in the user text. The terminal's configured font supplies the actual glyphs. The test checks colors/modifiers separately rather than inferring them from text. The root trace runs at **160×52, 120×36, 80×24, and 60×16**, then in tiny and zero-sized frames and back. Short frames drop decorative rows before editor space. Modal hints describe actual bindings and action eligibility, not buttons depicted in the mock. List metadata, Cache/Ctx, and the expanded native `edit` status are right-aligned. Other inline tool statuses may remain adjacent to their labels.

### Open Message editor

`Airy composer / waiting`, last eight rows of the 80×24 frame (the first is blank):

```text

  Message ─────────────────────────────────────────────────────────────── busy

   › Press i to start typing

  i input   v select   j scroll down   Alt+m model / effort             ? help

  ● Build · Waiting      provider-build/build-model
```

`Airy composer / typing`, 120×36 (rule shortened):

```text
  Message ─────────────────────────────────────────────────────────────── busy

   › Also check tabs.
     Keep the original fixture.

  Ctrl+Enter queue   Esc normal   Ctrl+Z undo   Ctrl+Y redo   Alt+m model / effort

  ● Build · Waiting      provider-build/build-model
```

The `busy` flag and queue action come from the active turn. Insert owns `?` as text. With no flags the rule reaches the right inset. The compact 60×16 frame omits hints and closes the gaps above and below the title. The model gap shrinks from six cells to two before any metadata is dropped. Popup instructions stay local to their own borders.

### Workspace and message parts

A numbered native title shows the local start minute (`HH:MM`, 24-hour, no rounding) after the number. For Assistant, the final field is the elapsed duration of that call, measured separately with a monotonic clock. The time stays fixed through retries, streaming, tools and completion. A narrow pane drops the whole start-time segment rather than wrapping it or displacing the duration. Only live titles get a time: reopening a transcript restores numbers, not clocks. These labels are decoration, not part of copied or recalled text.

`Normal / parser trace`, 160×52 (noncontiguous excerpt):

```text
  zevria  /zevria-tui-test-workspace
  ────────────────────────────────────────────────
  › You · #1 · 09:05
    Verify whitespace-only rows.

    ● Error
    Provider unavailable

  › You · #2 · 09:06
    Retry the fixture. 中 文  é 👩🏽‍💻

    [image 1 · png · 1×1]
  ────────────────────────────────────────────────
  ● Assistant · #(2 - 1) · 09:06 · 4s
    Reproduce the failure before editing the parser.

    ◆ task · 1/3 completed •
    ✓ Reproduce empty input
    / Fix whitespace handling
    ○ Rerun tests

   ◆ edit · src/parser.rs (+1 -1)                   ✓ done
      @@ -7 +7 @@
      7 - if line.is_empty() {
      7 + if line.trim().is_empty() {
```

`Select / parser trace`, same 160×52 frame, tail (rule cropped):

```text
  ────────────────────────────────────────────────
  ● Assistant · #(2 - 4) · 09:06 · 2s
    The whitespace-only case now passes. Both regression tests are green.
```

`Insert / multiline draft` shows the end of the eight-line draft in the same open `Message` editor; the composer scrolls internally. The per-part fixture emits each of plain text, Markdown, code, reasoning, image, media, hosted web group, read image, command, edit/diff, ACP diagnostic, subtask, checklist, plan, info, warning, and error as `unselected` / `selected`. It asserts identical content cells and unchanged rebuild counts, cell-by-cell semantic foreground/modifier preservation, and the exact visible fill boundaries. Since the plain-text capture contains no colors, the test inspects every cell of the completed frame, including wide-glyph continuation cells.

`Role alignment / committed summary`, 120×36 (rules cropped):

```text
  zevria  /zevria-tui-test-workspace
  ────────────────────────────────────
  › You · #1 · 09:05
    Find why whitespace-only rows fail.
  ────────────────────────────────────
  ● Assistant · #(1 - 1) · 09:06 · 2s
    • Tracing the whitespace-only failure
    • Checking where the parser trims input
    • Locating the early return
    • Compare empty rows against the 中 文  fixture, combining é, and emoji 👩🏽‍💻 .

    Trim rows before parsing.
```

`role_heads_and_reasoning_items_keep_their_columns_and_copy` verifies the same columns before the body arrives, while streaming, and after commit. Contiguous summary items have no spacer rows or separate label; at narrow widths their continuation rows align under the item text. Entering text selection and resizing does not add synthetic bullets or line wraps to the copied text.

`Running / Turn summary`, one cycle at 250 ms per frame (one row replaces the last):

```text
  ⠏ Turn #10 · 9m 45s elapsed
  ⠹ Turn #10 · 9m 45s elapsed
  ⠼ Turn #10 · 9m 45s elapsed
  ⠧ Turn #10 · 9m 45s elapsed
```

`live_tail_markers_and_text_keep_distinct_semantic_inks` checks the marker column and caption colors at frame boundaries in waiting, streaming, compaction and retry. The marker occupies one terminal cell. Cached tool rows keep the first frame, so only the live summary moves.

### Inline edit

`Edit / inline diff`, 120×24 (alignment padding shortened):

```text
  ● Assistant
   ◆ edit · src/parser.rs (+1 -1)                             ✓ done
      @@ -42,4 +42,4 @@ fn parse(input: &str)
      42       let mut rows = Vec::new();
      43 -     if input.is_empty() {
      43 +     if input.trim().is_empty() { // Ignore whitespace
      44           return Ok(rows);
      45       }
```

The `edit` marker starts one cell after the role column. The hunk and line numbers start four cells after it, preserving the patch's source indentation. Typed results supply the counts and diff; a successful result with a diff no longer repeats the model-facing receipt or a file-summary row.

In both changed rows, `43` and the sign keep the deletion or addition color, `if` uses the keyword color and `input` uses the primary foreground. The new comment is muted and italic. `inline_edit_highlights_cpp_context_and_both_sides_of_a_change` also checks C++ types, functions, strings and numbers. Selecting the block preserves the title/status columns and every foreground and modifier. From `◆ edit` through the closing brace, the entire inset width uses `#32363F` in Copper Signal. The selection covers existing blank rows; it does not insert extra ones. The role heading and neighboring tools are outside this block. The fixture also checks narrow widths, raw argument/result copying, and the absence of paint-only alignment spaces in transcript selections. Failed edits keep their diagnostic; partial edits keep captured changes. The 1,000 wrapped-row limit remains in place.

### Model, Jobs and Subtasks

Noncontiguous excerpts from 120×36 frames (long rules cropped):

```text
              ┌─ /model-session — Build ─────────────────────────┐
              │ Current  openai/gpt-current · medium
              │ Staged   openai/gpt-candidate · high · unset (omit)
              │   * openai/gpt-current
              │ ▸   openai/gpt-candidate
              │ Effort (h/l)  medium  [high]
              └Enter next turn · l effort · j model · Esc close · ? help

                      ┌─ Jobs · 1 running · 0 finished ──────────┐
                      │ ▸ cargo test --release -p parser                    bg  8.0s  running  ⠏ │
                      └Enter inspect · x terminate · j next · Esc close · ? help

              ┌─ Job output · ⠏ cargo test --release -p parser · bg · running · 8.0s
              │ parser-check · following · stdout 405 B · stderr 0 B
              │ test whitespace_only_rows ... ok
              └b list · x terminate · j next · Esc close · ? help

              ┌─ Subtasks · 0 running · 1 total ─────────────────┐
              │ ▸ ✓ Explore Review parser cases                                completed · crates/parser │
              └Enter inspect · j next · Esc close · Ctrl+C cancel · ? help

  ◂ Explore · Review parser cases                                                crates/parser · ✓ completed · inspect
  ────────────────────────────────────────────────
  › You · #1 · 13:07
    Check the existing empty-row regression tests.
  ────────────────────────────────────────────────
  ● Assistant
    Existing tests cover ASCII spaces but not Unicode.
  Ctrl+O root   v select   j scroll down                                            ? help
```

### Inline search and Question

`Search / finished expanded and selected`, 120×36, with the hosted activity in a different frame:

```text
    ◆ Search · Rust str::trim Unicode whitespace · 1 search · 1 page · 1 find ✓
    str::trim() removes leading and trailing Unicode whitespace.
    Sources
      https://doc.rust-lang.org/std/primitive.str.html#method.trim
    quick · openai/fixture-search · 6.2k search tok
```

```text
    ◆ Web search: Rust str::trim ⠏
    ◆ Open page: https://doc.rust-lang.org/std/primitive.str.html#method.trim ⠏
    ◆ Find in page: https://doc.rust-lang.org/std/primitive.str.html#method.trim · Unicode ⠏
```

`Question / awaiting answer` and `Question / review`, 120×36 (noncontiguous, rules cropped):

```text
                 ┌─ Question · 1/2 · 0 answered ─────────────────┐
                 │ Scope
                 │ How broad should this change be?
                 │ Required · Select one
                 │ > ( ) Focused
                 │       Change only the requested workflow.
  Message ────────────────────────────────────────────────── busy

     Waiting for your answer.

                 ┌─ Review · 2 answered ─────────────────────────┐
                 │ > 1. Scope
                 │     Focused
                 │   2. Tests
                 │     Focused
                 │   Send all
```

`Question / restored answer selected`, 80×32 (excerpt):

```text
    ◆ question · 2 prompts · Answered ✓
    1. Scope
    Which scope?
      · Focused
      · Broad
      Answer: Focused
```

The related release regressions cover other shared-chrome consumers: startup and resume (including CLI theme isolation), session replacement, Plan review and draft recovery, read-only ACP and editable worker/Side Chat panes, skills, MCP list/detail/form, Help and nested popup ownership, and file/command completion. The tests for these workflows exercise the existing capabilities as well as blocked or read-only paths rather than adding a duplicate visual controller.

## Performance and platform checks

Same Darwin arm64 machine, release profile, a fixture of 2,000 entries and 100 redraws. The old executable's baseline is one recorded run; the final column reports the median of five runs of the new executable.

| Operation | Baseline | Final median | Entry rebuilds, before / after |
| --- | ---: | ---: | ---: |
| Initial layout and frame | 39.90 ms | 32.31 ms | 2,000 / 2,000 |
| Steady frame | 115.70 µs | 123.11 µs | 0 / 0 |
| Scroll frame | 127.84 µs | 137.08 µs | 0 / 0 |
| Width change | 37.01 ms | 29.27 ms | 2,000 / 2,000 |

Initial and resize costs fell in this comparison. Steady and scroll frames in the final five runs were about 7–9 µs higher than the old single sample; an earlier post-change run measured 113.82 and 127.43 µs respectively. Neither steady rendering nor scrolling rebuilt a history entry. These tests measure layout, painting, and `TestBackend` cell diffing together, not terminal transport. Header clock, selection, and partial block rebuild behavior also have focused assertions.

Darwin release validation passed: non-Desktop workspace check and tests (3,195 passed, 7 ignored, including CLI startup/theme/boundary tests), Desktop `fixtures` check and tests (386 passed), the five focused library suites (1,250 passed, 1 ignored), and the provider/host `cache-diagnostics` gate (491 passed, 3 ignored). The six frame fixtures and the restored Question capture also passed independently. The CLI normal dependency tree has neither GPUI nor RaTeX.

An offline smoke test of the release executable through a Darwin PTY exercised the workspace/branch header, legacy and CSI-u key bytes, bracketed paste, SIGWINCH resizing, Help, clean exit, alternate-screen teardown, and restored termios settings. It did **not** exercise a terminal application's font rendering or key generation. Terminal-application verification on macOS, Linux, and Windows Terminal remains manual; neither the macOS PTY nor `TestBackend` is a substitute.
